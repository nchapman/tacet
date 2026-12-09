//! LRU disk cache for completed lossy transcodes.
//!
//! Renderers routinely replay tracks (skipping back and forth, repeating albums), and
//! every replay otherwise re-downloads from the Qobuz CDN and re-encodes with ffmpeg.
//! When a transcode runs to completion, its output bytes are teed to a temp file and
//! committed atomically; later requests for the same `(track, spec)` are served
//! straight from disk with Range support.
//!
//! WAV outputs are never cached (they are huge and already seekable), partial
//! streams are never committed, and the directory is pruned LRU-style whenever it
//! exceeds its byte budget.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::transcode::TranscodeSpec;

/// Temp files older than this are considered orphans from crashed runs and pruned
/// regardless of the byte budget.
const ORPHAN_MAX_AGE: Duration = Duration::from_secs(6 * 3600);

/// Run a prune pass after every N commits so runtime growth stays near the budget
/// without scanning the directory on every single commit.
const PRUNE_EVERY_COMMITS: u64 = 8;

pub struct TranscodeCache {
    dir: PathBuf,
    max_bytes: u64,
    commits_since_prune: std::sync::atomic::AtomicU64,
}

impl TranscodeCache {
    /// Opens (creating) the cache directory. Returns `None` when `max_bytes == 0`
    /// (cache disabled) or the directory cannot be created.
    pub fn new(dir: PathBuf, max_bytes: u64) -> Option<Arc<Self>> {
        if max_bytes == 0 {
            return None;
        }
        std::fs::create_dir_all(&dir).ok()?;
        Some(Arc::new(Self {
            dir,
            max_bytes,
            commits_since_prune: std::sync::atomic::AtomicU64::new(0),
        }))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Cache key fingerprinting the source identity and every parameter that affects
    /// the output bytes (codec, bitrate, container, resampling filters, PCM shape).
    pub fn key(identity: &str, spec: &TranscodeSpec) -> String {
        let mut h = Sha256::new();
        h.update(identity.as_bytes());
        h.update(b"\0");
        h.update(spec.quality.as_bytes());
        h.update(b"\0");
        h.update(spec.mime.as_bytes());
        for part in spec
            .filter_args
            .iter()
            .chain(spec.codec_args.iter())
            .chain(spec.fmt_args.iter())
        {
            h.update(part.as_bytes());
            h.update(b"\0");
        }
        h.update(spec.sample_rate.to_le_bytes());
        h.update(spec.channels.to_le_bytes());
        h.update(spec.bits_per_sample.to_le_bytes());
        hex(&h.finalize())
    }

    fn path_for(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.bin"))
    }

    /// Returns the committed file for `key`, refreshing its mtime so LRU eviction
    /// treats it as recently used.
    pub async fn lookup(&self, key: &str) -> Option<PathBuf> {
        let path = self.path_for(key);
        let meta = tokio::fs::metadata(&path).await.ok()?;
        if meta.len() == 0 {
            let _ = tokio::fs::remove_file(&path).await;
            return None;
        }
        // Refresh access time for LRU bookkeeping; a failed touch is harmless.
        if let Ok(f) = tokio::fs::File::options().write(true).open(&path).await {
            let _ = f.set_modified(SystemTime::now()).await;
        }
        Some(path)
    }

    /// Starts a temp file for a new transcode of `key`. The writer must be `finish`ed
    /// once the stream completes; dropping it without finishing discards the temp.
    ///
    /// Each writer gets its own uniquely named temp file so concurrent transcodes of
    /// the same key can never interleave writes into one inode.
    pub async fn begin_write(self: &Arc<Self>, key: &str) -> std::io::Result<CacheWriter> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let final_path = self.path_for(key);
        let tmp = self
            .dir
            .join(format!("{key}.part-{}-{seq}", std::process::id()));
        let file = tokio::fs::File::create(&tmp).await?;
        Ok(CacheWriter {
            file: Some(file),
            tmp,
            final_path,
            poisoned: false,
            done: false,
            owner: Arc::clone(self),
        })
    }

    /// Records a committed entry; every [`PRUNE_EVERY_COMMITS`] commits triggers an
    /// LRU prune pass on a blocking thread so runtime growth stays near the budget.
    fn note_commit(self: &Arc<Self>) {
        let n = self
            .commits_since_prune
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if !n.is_multiple_of(PRUNE_EVERY_COMMITS) {
            return;
        }
        let cache = Arc::clone(self);
        tokio::spawn(async move {
            tokio::task::spawn_blocking(move || cache.prune())
                .await
                .ok();
        });
    }

    /// Evicts oldest (by mtime) entries until the directory fits the byte budget.
    /// Also removes orphaned `.part` files older than [`ORPHAN_MAX_AGE`].
    pub fn prune(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let now = SystemTime::now();
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        let mut total: u64 = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(".part"))
            {
                if now.duration_since(mtime).unwrap_or(ORPHAN_MAX_AGE) > ORPHAN_MAX_AGE {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            total += meta.len();
            files.push((mtime, meta.len(), path));
        }
        if total <= self.max_bytes {
            return;
        }
        files.sort_by_key(|a| a.0);
        for (mtime, size, path) in files {
            if total <= self.max_bytes {
                break;
            }
            // Never evict a file being written right now (its mtime keeps moving).
            if mtime
                .elapsed()
                .map(|age| age < Duration::from_secs(60))
                .unwrap_or(false)
            {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }
}

/// Streams transcode output into a temp file, committing it atomically on `finish`.
pub struct CacheWriter {
    file: Option<tokio::fs::File>,
    tmp: PathBuf,
    final_path: PathBuf,
    poisoned: bool,
    done: bool,
    owner: Arc<TranscodeCache>,
}

impl CacheWriter {
    /// Writes one output chunk. After the first error the writer is poisoned: later
    /// writes are no-ops and [`finish`](Self::finish) fails instead of committing
    /// truncated audio.
    pub async fn write_chunk(&mut self, bytes: &[u8]) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if self.poisoned {
            return;
        }
        if let Err(e) = file.write_all(bytes).await {
            tracing::warn!(error = %e, "transcode cache: write failed, discarding entry");
            self.poisoned = true;
        }
    }

    /// Flushes and atomically commits the temp file. Returns the final path.
    pub async fn finish(mut self) -> std::io::Result<PathBuf> {
        if self.poisoned {
            self.discard();
            return Err(std::io::Error::other(
                "transcode cache: write failed earlier",
            ));
        }
        // Close the handle before renaming so the commit works on Windows too.
        if let Some(mut file) = self.file.take() {
            file.shutdown().await?;
        }
        tokio::fs::rename(&self.tmp, &self.final_path).await?;
        self.done = true;
        self.owner.note_commit();
        Ok(self.final_path.clone())
    }

    fn discard(&mut self) {
        let _ = std::fs::remove_file(&self.tmp);
        self.done = true;
    }
}

impl Drop for CacheWriter {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> TranscodeSpec {
        TranscodeSpec {
            quality: "opus_256".into(),
            mime: "audio/ogg; codecs=\"opus\"",
            filter_args: vec!["-af".into(), "aresample=48000".into()],
            codec_args: vec![
                "-c:a".into(),
                "libopus".into(),
                "-b:a".into(),
                "256k".into(),
            ],
            fmt_args: vec!["-f".into(), "ogg".into()],
            wav_header: None,
            exact_length: None,
            sample_rate: 48000,
            channels: 2,
            bits_per_sample: 16,
        }
    }

    #[test]
    fn key_distinguishes_source_and_spec() {
        let base = TranscodeCache::key("qobuz:42", &spec());
        assert_eq!(base, TranscodeCache::key("qobuz:42", &spec()));
        assert_ne!(base, TranscodeCache::key("qobuz:43", &spec()));

        let mut other = spec();
        other.codec_args.push("-b:a".into());
        other.codec_args.push("128k".into());
        assert_ne!(base, TranscodeCache::key("qobuz:42", &other));
    }

    #[tokio::test]
    async fn finished_write_is_visible_and_partial_writes_are_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let cache = TranscodeCache::new(dir.path().to_path_buf(), 1 << 20).unwrap();
        let key = TranscodeCache::key("local:t1", &spec());
        assert!(cache.lookup(&key).await.is_none());

        // Abandoned temp file must not be visible and must be cleaned up.
        {
            let mut w = cache.begin_write(&key).await.unwrap();
            w.write_chunk(b"partial").await;
        }
        assert!(cache.lookup(&key).await.is_none());
        let leftovers: Vec<String> = std::fs::read_dir(cache.dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".part"))
            .collect();
        assert!(leftovers.is_empty(), "abandoned temp leaked: {leftovers:?}");

        // A committed write is visible.
        let mut w = cache.begin_write(&key).await.unwrap();
        w.write_chunk(b"complete").await;
        let final_path = w.finish().await.unwrap();
        assert!(final_path.exists());
        assert_eq!(std::fs::read(&final_path).unwrap(), b"complete");
        let hit = cache.lookup(&key).await.expect("cache hit");
        assert_eq!(std::fs::read(&hit).unwrap(), b"complete");
    }

    #[test]
    fn prune_evicts_oldest_until_under_budget() {
        let dir = tempfile::tempdir().unwrap();
        let cache = TranscodeCache::new(dir.path().to_path_buf(), 300).unwrap();

        let put = |name: &str, size: usize, age: Duration| {
            let path = cache.dir().join(name);
            std::fs::write(&path, vec![0u8; size]).unwrap();
            let modified = SystemTime::now() - age;
            std::fs::File::open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        };
        put("old_1.bin", 200, Duration::from_secs(3600));
        put("old_2.bin", 200, Duration::from_secs(1800));
        // Recent file is protected from eviction.
        put("recent.bin", 100, Duration::from_secs(5));
        // Orphan part from long ago is removed outright.
        put("ghost.part", 50, Duration::from_secs(24 * 3600));

        cache.prune();
        assert!(!cache.dir().join("old_1.bin").exists());
        assert!(cache.dir().join("old_2.bin").exists());
        assert!(cache.dir().join("recent.bin").exists());
        assert!(!cache.dir().join("ghost.part").exists());
    }

    #[test]
    fn disabled_when_zero_budget() {
        let dir = tempfile::tempdir().unwrap();
        assert!(TranscodeCache::new(dir.path().to_path_buf(), 0).is_none());
    }
}
