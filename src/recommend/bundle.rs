//! Bundle management for embedded `tacet-rec` model artifacts hosted on Hugging Face.
//!
//! Bundles are opt-in downloads stored under `<TACET_DATA_DIR>/models/recommender/<variant>`.
//! Files are verified by size and written atomically via `.part` temp files so interrupted
//! downloads resume cleanly.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tacet_rec::OnnxLifecycle;
use tokio_util::sync::CancellationToken;

const HF_REPO: &str = "nchapman/tacet-recommender-v8.2";
const HF_TREE_BASE: &str = "https://huggingface.co/api/models";
const HF_RESOLVE_BASE: &str = "https://huggingface.co";
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK_READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Available pre-packaged `tacet-rec` bundle sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BundleVariant {
    #[default]
    Mini,
    Lite,
    Full,
}

impl BundleVariant {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mini" | "v8.2-mini" => Some(Self::Mini),
            "lite" | "v8.2-lite" => Some(Self::Lite),
            "full" | "v8.2-full" => Some(Self::Full),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mini => "mini",
            Self::Lite => "lite",
            Self::Full => "full",
        }
    }

    pub const fn hf_subdir(self) -> &'static str {
        match self {
            Self::Mini => "v8.2-mini",
            Self::Lite => "v8.2-lite",
            Self::Full => "v8.2-full",
        }
    }

    pub const fn approx_size_mb(self) -> u64 {
        match self {
            Self::Mini => 474,
            Self::Lite => 860,
            Self::Full => 3300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub current_file: String,
    pub completed_files: usize,
    pub total_files: usize,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Deserialize)]
struct HfTreeEntry {
    #[serde(rename = "type")]
    entry_type: String,
    path: String,
    #[serde(default)]
    size: u64,
}

/// Resolves the directory containing a specific bundle variant.
pub fn variant_dir(base_dir: &Path, variant: BundleVariant) -> PathBuf {
    base_dir.join(variant.hf_subdir())
}

/// Resolves the `model/` directory inside a bundle root (supports both flat and nested `model/`).
pub fn resolve_model_dir(dir: &Path) -> Option<PathBuf> {
    if dir.join("metadata.sqlite").is_file() {
        Some(dir.to_path_buf())
    } else if dir.join("model").join("metadata.sqlite").is_file() {
        Some(dir.join("model"))
    } else {
        None
    }
}

/// Returns `true` when all core bundle artifacts required by `RecommenderEngine::load` are on disk.
pub fn bundle_ready(dir: &Path) -> bool {
    let Some(model_dir) = resolve_model_dir(dir) else {
        return false;
    };
    const REQUIRED_FILES: &[&str] = &[
        "metadata.sqlite",
        "model_meta.json",
        "track_ids.json",
        "album_ids.json",
        "album_lp_ids.json",
        "artist_ids.json",
        "genre_ids.json",
        "rht_signs.npy",
        "tracks_b1.usearch",
        "albums_lp_b1.usearch",
        "artists_b1.usearch",
        "genre_embeddings.npy",
    ];
    if !REQUIRED_FILES.iter().all(|f| model_dir.join(f).is_file()) {
        return false;
    }
    let has_emb = |prefix: &str| {
        model_dir
            .join(format!("{prefix}_embeddings_nf4.npy"))
            .is_file()
            || model_dir
                .join(format!("{prefix}_embeddings_int8.npy"))
                .is_file()
            || model_dir.join(format!("{prefix}_embeddings.npy")).is_file()
    };
    has_emb("track") && has_emb("album") && has_emb("artist")
}

/// Chooses an appropriate ONNX lifecycle based on host RAM (env override `TACET_REC_ONNX_MODE`).
/// Hosts with `< 2 GiB` total RAM use `Ephemeral` so Vibe/ACARec sessions never linger.
pub fn default_onnx_lifecycle() -> OnnxLifecycle {
    if let Ok(raw) = std::env::var("TACET_REC_ONNX_MODE") {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ephemeral" => return OnnxLifecycle::Ephemeral,
            "warm" | "keep" | "keep_loaded" => return OnnxLifecycle::Warm,
            _ => {}
        }
    }
    if let Some(bytes) = detect_total_memory_bytes()
        && bytes < 2 * 1024 * 1024 * 1024
    {
        return OnnxLifecycle::Ephemeral;
    }
    OnnxLifecycle::IdleUnload(Duration::from_secs(10 * 60))
}

fn detect_total_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb.saturating_mul(1024));
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let s = String::from_utf8(out.stdout).ok()?;
        s.trim().parse::<u64>().ok()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Downloads all files for `variant` from Hugging Face into `variant_dir(base_dir, variant)`.
/// Skips files already present with matching byte size.
pub async fn download_bundle<F>(
    base_dir: &Path,
    variant: BundleVariant,
    cancel: &CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(DownloadProgress),
{
    let target_dir = variant_dir(base_dir, variant);
    tokio::fs::create_dir_all(&target_dir)
        .await
        .map_err(|e| format!("create bundle dir: {e}"))?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("build download client: {e}"))?;

    let prefix = format!("{}/", variant.hf_subdir());
    let files = fetch_hf_file_list(&client, variant.hf_subdir()).await?;
    if files.is_empty() {
        return Err(format!(
            "no files found in {HF_REPO}/{}",
            variant.hf_subdir()
        ));
    }

    let total_files = files.len();
    let total_bytes: u64 = files.iter().map(|f| f.size).sum();
    let mut completed_bytes: u64 = 0;
    let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;

    for (idx, entry) in files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err("download cancelled".into());
        }
        let rel = entry.path.strip_prefix(&prefix).unwrap_or(&entry.path);
        validate_rel_path(rel)?;
        let dst = target_dir.join(rel);

        if is_file_complete(&dst, entry.size).await {
            completed_bytes = completed_bytes.saturating_add(entry.size);
            on_progress(DownloadProgress {
                current_file: rel.to_string(),
                completed_files: idx + 1,
                total_files,
                downloaded_bytes: completed_bytes,
                total_bytes,
            });
            continue;
        }

        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("create parent dir for {rel}: {e}"))?;
        }

        let url = format!("{HF_RESOLVE_BASE}/{HF_REPO}/resolve/main/{}", entry.path);
        download_single_file(&client, &url, &dst, entry.size, cancel, |file_bytes| {
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                last_emit = Instant::now();
                on_progress(DownloadProgress {
                    current_file: rel.to_string(),
                    completed_files: idx,
                    total_files,
                    downloaded_bytes: completed_bytes.saturating_add(file_bytes),
                    total_bytes,
                });
            }
        })
        .await?;

        completed_bytes = completed_bytes.saturating_add(entry.size);
        on_progress(DownloadProgress {
            current_file: rel.to_string(),
            completed_files: idx + 1,
            total_files,
            downloaded_bytes: completed_bytes,
            total_bytes,
        });
    }

    if !bundle_ready(&target_dir) {
        return Err("downloaded bundle is missing required index or metadata files".into());
    }
    Ok(target_dir)
}

async fn fetch_hf_file_list(
    client: &reqwest::Client,
    subdir: &str,
) -> Result<Vec<HfTreeEntry>, String> {
    let url = format!("{HF_TREE_BASE}/{HF_REPO}/tree/main/{subdir}?recursive=true");
    let resp = tokio::time::timeout(MANIFEST_TIMEOUT, client.get(&url).send())
        .await
        .map_err(|_| "fetch bundle manifest timed out".to_string())?
        .map_err(|e| format!("fetch bundle manifest: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Hugging Face tree API returned HTTP {}",
            resp.status()
        ));
    }
    let entries: Vec<HfTreeEntry> = tokio::time::timeout(MANIFEST_TIMEOUT, resp.json())
        .await
        .map_err(|_| "decode bundle manifest timed out".to_string())?
        .map_err(|e| format!("decode bundle manifest: {e}"))?;
    Ok(entries
        .into_iter()
        .filter(|e| e.entry_type == "file" && e.size > 0)
        .collect())
}

fn validate_rel_path(rel: &str) -> Result<(), String> {
    let p = Path::new(rel);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!("refusing unsafe bundle path: {rel}"));
    }
    Ok(())
}

async fn is_file_complete(path: &Path, expected_size: u64) -> bool {
    tokio::fs::metadata(path)
        .await
        .map(|m| m.is_file() && m.len() == expected_size && expected_size > 0)
        .unwrap_or(false)
}

async fn download_single_file<F>(
    client: &reqwest::Client,
    url: &str,
    dst: &Path,
    expected_size: u64,
    cancel: &CancellationToken,
    mut on_bytes: F,
) -> Result<(), String>
where
    F: FnMut(u64),
{
    let resp = tokio::time::timeout(MANIFEST_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| format!("request {url} timed out"))?
        .map_err(|e| format!("download {url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download {url} failed: HTTP {}", resp.status()));
    }

    let tmp = dst.with_extension("part");
    let mut file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| format!("create temp file {}: {e}", tmp.display()))?;

    let mut stream = resp.bytes_stream();
    let mut written = 0u64;
    loop {
        if cancel.is_cancelled() {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err("download cancelled".into());
        }
        let next = match tokio::time::timeout(CHUNK_READ_TIMEOUT, stream.next()).await {
            Ok(item) => item,
            Err(_) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(format!("download {url} stalled (read timeout)"));
            }
        };
        let Some(chunk) = next else {
            break;
        };
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(format!("read stream {url}: {e}"));
            }
        };
        if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut file, &bytes).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(format!("write {}: {e}", tmp.display()));
        }
        written = written.saturating_add(bytes.len() as u64);
        on_bytes(written);
    }

    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|e| format!("flush {}: {e}", tmp.display()))?;
    drop(file);

    if expected_size > 0 && written != expected_size {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(format!(
            "size mismatch for {url}: got {written} bytes, expected {expected_size}"
        ));
    }

    tokio::fs::rename(&tmp, dst)
        .await
        .map_err(|e| format!("rename {} -> {}: {e}", tmp.display(), dst.display()))?;
    Ok(())
}

/// Removes inactive recommendation bundle directories (other variants or older model versions)
/// under `base_dir`, keeping `keep_variant` and ignoring unrelated files/directories and symlinks.
/// Returns the names of directories that were removed.
pub fn cleanup_other_bundles(base_dir: &Path, keep_variant: BundleVariant) -> Vec<String> {
    let keep_name = keep_variant.hf_subdir();
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == keep_name || !is_managed_bundle_dir_name(name_str) {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => {
                tracing::info!(bundle = name_str, "removed inactive recommendation bundle");
                removed.push(name_str.to_string());
            }
            Err(e) => {
                tracing::warn!(
                    bundle = name_str,
                    error = %e,
                    "failed to remove inactive recommendation bundle"
                );
            }
        }
    }
    removed
}

fn is_managed_bundle_dir_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('v') else {
        return false;
    };
    let Some((ver, suffix)) = rest.rsplit_once('-') else {
        return false;
    };
    matches!(suffix, "mini" | "lite" | "full")
        && !ver.is_empty()
        && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && ver.bytes().any(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch_bundle_files(model_dir: &Path, emb_suffix: &str) {
        std::fs::create_dir_all(model_dir).unwrap();
        for name in [
            "metadata.sqlite",
            "model_meta.json",
            "track_ids.json",
            "album_ids.json",
            "album_lp_ids.json",
            "artist_ids.json",
            "genre_ids.json",
            "rht_signs.npy",
            "tracks_b1.usearch",
            "albums_lp_b1.usearch",
            "artists_b1.usearch",
            "genre_embeddings.npy",
        ] {
            std::fs::write(model_dir.join(name), b"x").unwrap();
        }
        for prefix in ["track", "album", "artist"] {
            std::fs::write(
                model_dir.join(format!("{prefix}_embeddings{emb_suffix}.npy")),
                b"x",
            )
            .unwrap();
        }
    }

    #[test]
    fn bundle_ready_accepts_nested_model_dir_and_flat_dir() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!bundle_ready(tmp.path()));

        let nested = tmp.path().join("v8.2-mini");
        touch_bundle_files(&nested.join("model"), "_nf4");
        assert!(bundle_ready(&nested));

        std::fs::remove_file(nested.join("model").join("tracks_b1.usearch")).unwrap();
        assert!(!bundle_ready(&nested));

        let flat = tmp.path().join("flat");
        touch_bundle_files(&flat, "_int8");
        assert!(bundle_ready(&flat));
    }

    #[test]
    fn cleanup_other_bundles_removes_inactive_variants_and_old_versions_only() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("v8.2-lite");
        let old_variant = tmp.path().join("v8.2-mini");
        let old_version = tmp.path().join("v8.1-full");
        let unrelated_dir = tmp.path().join("custom-notes");
        let unrelated_file = tmp.path().join("README.txt");

        for dir in [&keep, &old_variant, &old_version, &unrelated_dir] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("marker"), b"ok").unwrap();
        }
        std::fs::write(&unrelated_file, b"keep me").unwrap();

        let mut removed = cleanup_other_bundles(tmp.path(), BundleVariant::Lite);
        removed.sort();
        assert_eq!(removed, vec!["v8.1-full", "v8.2-mini"]);
        assert!(keep.is_dir());
        assert!(!old_variant.exists());
        assert!(!old_version.exists());
        assert!(unrelated_dir.is_dir());
        assert!(unrelated_file.is_file());
    }
}
