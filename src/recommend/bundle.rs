//! Bundle management for embedded `tacet-rec` model artifacts hosted on Hugging Face.
//!
//! The default Mini bundle is baked into the Docker image (loaded read-only via
//! `TACET_REC_BAKED_DIR`); downloaded bundles live under `<TACET_DATA_DIR>/models/recommender/<variant>`.
//! Downloads are pinned to an immutable commit revision and verified file-by-file via SHA-256
//! before atomic rename from `.part` temp files so interrupted or tampered downloads fail closed.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tacet_rec::OnnxLifecycle;
use tokio_util::sync::CancellationToken;

use super::bundle_manifest::{
    BundleFileSpec, FULL_FILES, HF_REPO, HF_REVISION, LITE_FILES, MINI_FILES,
};

const HF_RESOLVE_BASE: &str = "https://huggingface.co";
const VERIFIED_STAMP_FILE: &str = ".verified-rev";
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(250);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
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
            "mini" | "0.8.4-mini" | "v8.3-mini" | "v8.2-mini" => Some(Self::Mini),
            "lite" | "0.8.4-lite" | "v8.3-lite" | "v8.2-lite" => Some(Self::Lite),
            "full" | "0.8.4-full" | "v8.3-full" | "v8.2-full" => Some(Self::Full),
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
            Self::Mini => "0.8.4-mini",
            Self::Lite => "0.8.4-lite",
            Self::Full => "0.8.4-full",
        }
    }

    pub fn approx_size_mb(self) -> u64 {
        let total_bytes: u64 = self.manifest().iter().map(|f| f.size).sum();
        total_bytes.div_ceil(1024 * 1024)
    }

    pub const fn manifest(self) -> &'static [BundleFileSpec] {
        match self {
            Self::Mini => MINI_FILES,
            Self::Lite => LITE_FILES,
            Self::Full => FULL_FILES,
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
                .join(format!("{prefix}_embeddings_i8.npy"))
                .is_file()
            || model_dir
                .join(format!("{prefix}_embeddings_int8.npy"))
                .is_file()
            || model_dir.join(format!("{prefix}_embeddings.npy")).is_file()
    };
    has_emb("track") && has_emb("album") && has_emb("artist")
}

/// Returns `true` when `dir` has a verified revision stamp matching `HF_REVISION` and every
/// file in `variant`'s pinned manifest is present on disk with its expected byte size.
pub fn bundle_verified(dir: &Path, variant: BundleVariant) -> bool {
    let stamp = match std::fs::read_to_string(dir.join(VERIFIED_STAMP_FILE)) {
        Ok(s) => s,
        Err(_) => return false,
    };
    if stamp.trim() != HF_REVISION || !bundle_ready(dir) {
        return false;
    }
    variant.manifest().iter().all(|spec| {
        std::fs::metadata(dir.join(spec.rel_path))
            .map(|m| m.is_file() && m.len() == spec.size)
            .unwrap_or(false)
    })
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

/// Downloads all files for `variant` from the pinned Hugging Face revision into
/// `variant_dir(base_dir, variant)`. Existing files are skipped only when both byte size and
/// SHA-256 digest match the pinned manifest.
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

    // Clear any stale verification stamp until every manifest file is verified.
    let _ = tokio::fs::remove_file(target_dir.join(VERIFIED_STAMP_FILE)).await;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("build download client: {e}"))?;

    let files = variant.manifest();
    let total_files = files.len();
    let total_bytes: u64 = files.iter().map(|f| f.size).sum();
    let mut completed_bytes: u64 = 0;
    let mut last_emit = Instant::now() - PROGRESS_EMIT_INTERVAL;

    for (idx, spec) in files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err("download cancelled".into());
        }
        validate_rel_path(spec.rel_path)?;
        let dst = target_dir.join(spec.rel_path);

        if is_file_verified(&dst, spec.size, spec.sha256, cancel).await {
            completed_bytes = completed_bytes.saturating_add(spec.size);
            on_progress(DownloadProgress {
                current_file: spec.rel_path.to_string(),
                completed_files: idx + 1,
                total_files,
                downloaded_bytes: completed_bytes,
                total_bytes,
            });
            continue;
        }
        if cancel.is_cancelled() {
            return Err("download cancelled".into());
        }

        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("create parent dir for {}: {e}", spec.rel_path))?;
        }

        let url = format!(
            "{HF_RESOLVE_BASE}/{HF_REPO}/resolve/{HF_REVISION}/{}/{}",
            variant.hf_subdir(),
            spec.rel_path
        );
        download_single_file(
            &client,
            &url,
            &dst,
            spec.size,
            spec.sha256,
            cancel,
            |file_bytes| {
                if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                    last_emit = Instant::now();
                    on_progress(DownloadProgress {
                        current_file: spec.rel_path.to_string(),
                        completed_files: idx,
                        total_files,
                        downloaded_bytes: completed_bytes.saturating_add(file_bytes),
                        total_bytes,
                    });
                }
            },
        )
        .await?;

        completed_bytes = completed_bytes.saturating_add(spec.size);
        on_progress(DownloadProgress {
            current_file: spec.rel_path.to_string(),
            completed_files: idx + 1,
            total_files,
            downloaded_bytes: completed_bytes,
            total_bytes,
        });
    }

    if !bundle_ready(&target_dir) {
        return Err("downloaded bundle is missing required index or metadata files".into());
    }
    tokio::fs::write(target_dir.join(VERIFIED_STAMP_FILE), HF_REVISION)
        .await
        .map_err(|e| format!("write verification stamp: {e}"))?;
    Ok(target_dir)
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

async fn is_file_verified(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cancel: &CancellationToken,
) -> bool {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    if !meta.is_file() || expected_size == 0 || meta.len() != expected_size {
        return false;
    }
    let path = path.to_path_buf();
    let expected = expected_sha256.to_string();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        verify_file_sha256_sync(&path, expected_size, &expected, &cancel)
    })
    .await
    .unwrap_or(false)
}

fn verify_file_sha256_sync(
    path: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cancel: &CancellationToken,
) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return false;
        }
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n as u64);
                if total > expected_size {
                    return false;
                }
                hasher.update(&buf[..n]);
            }
            Err(_) => return false,
        }
    }
    if total != expected_size {
        return false;
    }
    hex::encode(hasher.finalize()).eq_ignore_ascii_case(expected_sha256)
}

async fn download_single_file<F>(
    client: &reqwest::Client,
    url: &str,
    dst: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cancel: &CancellationToken,
    mut on_bytes: F,
) -> Result<(), String>
where
    F: FnMut(u64),
{
    let resp = tokio::time::timeout(REQUEST_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| format!("request {url} timed out"))?
        .map_err(|e| format!("download {url}: {e}"))?;
    if expected_size == 0 {
        return Err(format!("invalid expected_size 0 for {url}"));
    }
    if !resp.status().is_success() {
        return Err(format!("download {url} failed: HTTP {}", resp.status()));
    }
    if let Some(cl) = resp.content_length()
        && cl > expected_size
    {
        return Err(format!(
            "size mismatch for {url}: server advertised {cl} bytes, expected {expected_size}"
        ));
    }

    let tmp = dst.with_extension("part");
    let mut file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| format!("create temp file {}: {e}", tmp.display()))?;

    let mut stream = resp.bytes_stream();
    let mut hasher = Sha256::new();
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
        let next_written = written.saturating_add(bytes.len() as u64);
        if next_written > expected_size {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(format!(
                "size limit exceeded for {url}: received more than {expected_size} bytes"
            ));
        }
        if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut file, &bytes).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(format!("write {}: {e}", tmp.display()));
        }
        hasher.update(&bytes);
        written = next_written;
        on_bytes(written);
    }

    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|e| format!("flush {}: {e}", tmp.display()))?;
    drop(file);

    if expected_size == 0 || written != expected_size {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(format!(
            "size mismatch for {url}: got {written} bytes, expected {expected_size}"
        ));
    }

    let actual_sha256 = hex::encode(hasher.finalize());
    if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(format!(
            "sha256 mismatch for {url}: got {actual_sha256}, expected {expected_sha256}"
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
        // Only delete directories that look app-downloaded (verification stamp or bundle
        // layout), so a pattern-matching user directory in an operator-chosen base dir is safe.
        let path = entry.path();
        if !path.join(VERIFIED_STAMP_FILE).is_file() && !path.join("model").is_dir() {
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
    // Accept both the current `0.8.4-mini` scheme and legacy `v8.3-mini` directories so
    // upgrades clean up bundles downloaded under either naming.
    let rest = name.strip_prefix('v').unwrap_or(name);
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

        let nested = tmp.path().join("0.8.4-mini");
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
        let keep = tmp.path().join(BundleVariant::Lite.hf_subdir());
        let old_variant = tmp.path().join("0.8.4-mini");
        let old_version = tmp.path().join("v8.3-full");
        let legacy_version = tmp.path().join("v8.1-full");
        let unrelated_dir = tmp.path().join("custom-notes");
        let unrelated_file = tmp.path().join("README.txt");
        let lookalike_user_dir = tmp.path().join("2024-mini");

        for dir in [
            &keep,
            &old_variant,
            &old_version,
            &legacy_version,
            &unrelated_dir,
            &lookalike_user_dir,
        ] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("marker"), b"ok").unwrap();
        }
        // Managed dirs carry bundle evidence; the lookalike user dir does not.
        for dir in [&keep, &old_variant, &old_version, &legacy_version] {
            std::fs::create_dir_all(dir.join("model")).unwrap();
        }
        std::fs::write(&unrelated_file, b"keep me").unwrap();

        let mut removed = cleanup_other_bundles(tmp.path(), BundleVariant::Lite);
        removed.sort();
        assert_eq!(removed, vec!["0.8.4-mini", "v8.1-full", "v8.3-full"]);
        assert!(keep.is_dir());
        assert!(!old_variant.exists());
        assert!(!old_version.exists());
        assert!(!legacy_version.exists());
        assert!(lookalike_user_dir.is_dir());
        assert!(unrelated_dir.is_dir());
        assert!(unrelated_file.is_file());
    }

    #[test]
    fn verify_file_sha256_accepts_valid_and_rejects_same_size_tampering() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("artifact.bin");
        let payload = b"authentic model bytes";
        let expected = hex::encode(Sha256::digest(payload));
        std::fs::write(&file, payload).unwrap();

        let cancel = CancellationToken::new();
        assert!(verify_file_sha256_sync(
            &file,
            payload.len() as u64,
            &expected,
            &cancel
        ));

        // Same byte length, tampered content — must fail closed.
        let tampered = b"tampered! model bytes";
        assert_eq!(tampered.len(), payload.len());
        std::fs::write(&file, tampered).unwrap();
        assert!(!verify_file_sha256_sync(
            &file,
            payload.len() as u64,
            &expected,
            &cancel
        ));

        // Cancelled verification aborts promptly even on a valid file.
        std::fs::write(&file, payload).unwrap();
        cancel.cancel();
        assert!(!verify_file_sha256_sync(
            &file,
            payload.len() as u64,
            &expected,
            &cancel
        ));
    }

    #[test]
    fn pinned_manifests_are_well_formed_and_pass_bundle_ready() {
        assert_eq!(HF_REVISION.len(), 40);
        assert!(HF_REVISION.bytes().all(|b| b.is_ascii_hexdigit()));
        for variant in [
            BundleVariant::Mini,
            BundleVariant::Lite,
            BundleVariant::Full,
        ] {
            let files = variant.manifest();
            assert!(!files.is_empty());
            let tmp = tempfile::tempdir().unwrap();
            for spec in files {
                assert!(validate_rel_path(spec.rel_path).is_ok());
                assert!(spec.size > 0);
                assert_eq!(spec.sha256.len(), 64, "bad sha256 for {}", spec.rel_path);
                assert!(spec.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
                let dst = tmp.path().join(spec.rel_path);
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p).unwrap();
                }
                std::fs::write(&dst, b"ok").unwrap();
            }
            assert!(
                bundle_ready(tmp.path()),
                "manifest for {:?} failed bundle_ready",
                variant
            );
            assert!(variant.approx_size_mb() > 0);
        }
        assert!(BundleVariant::Lite.approx_size_mb() > 1000);
    }

    #[test]
    fn docker_bake_manifest_matches_runtime_manifest() {
        // The Docker bake (docker/model-bake.py) and the runtime downloader must agree, or a
        // version bump silently bakes a bundle the binary never looks for. `hf_subdir()` and the
        // stamp filename are hardcoded here rather than produced by the generator, so assert them
        // against the checked-in bake manifest too.
        let raw = include_str!("../../docker/model-manifest.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        assert_eq!(v["repo"].as_str().unwrap(), HF_REPO);
        assert_eq!(v["revision"].as_str().unwrap(), HF_REVISION);
        assert_eq!(
            v["subdir"].as_str().unwrap(),
            BundleVariant::Mini.hf_subdir()
        );
        assert_eq!(v["stamp_file"].as_str().unwrap(), VERIFIED_STAMP_FILE);
        let files = v["files"].as_array().unwrap();
        assert_eq!(files.len(), MINI_FILES.len());
        for (f, spec) in files.iter().zip(MINI_FILES) {
            assert_eq!(f["rel_path"].as_str().unwrap(), spec.rel_path);
            assert_eq!(f["size"].as_u64().unwrap(), spec.size);
            assert_eq!(f["sha256"].as_str().unwrap(), spec.sha256);
        }
    }
}
