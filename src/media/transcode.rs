use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::library::Track;
use crate::queue::AudioQuality;

use super::transcode_cache::CacheWriter;

#[derive(Debug, Clone, Default)]
pub struct TranscoderInfo {
    pub ffmpeg_path: Option<PathBuf>,
    pub has_libopus: bool,
    pub has_libfdk_aac: bool,
    pub has_libsoxr: bool,
}

impl TranscoderInfo {
    pub fn available(&self) -> bool {
        self.ffmpeg_path.is_some() && self.has_libopus
    }
}

static TRANSCODER: OnceLock<TranscoderInfo> = OnceLock::new();
static TRANSCODE_SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();

pub fn transcode_semaphore() -> Arc<Semaphore> {
    Arc::clone(TRANSCODE_SEM.get_or_init(|| {
        let slots = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 6);
        Arc::new(Semaphore::new(slots))
    }))
}

pub fn detect_transcoder() -> &'static TranscoderInfo {
    TRANSCODER.get_or_init(probe_transcoder)
}

fn probe_transcoder() -> TranscoderInfo {
    let Some(path) = which_ffmpeg() else {
        return TranscoderInfo::default();
    };
    let Ok(out) = std::process::Command::new(&path)
        .args(["-hide_banner", "-encoders"])
        .output()
    else {
        return TranscoderInfo {
            ffmpeg_path: Some(path),
            ..Default::default()
        };
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut has_libopus = false;
    let mut has_libfdk_aac = false;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if let (Some(flags), Some(enc)) = (fields.next(), fields.next())
            && flags.starts_with('A')
        {
            match enc {
                "libopus" => has_libopus = true,
                "libfdk_aac" => has_libfdk_aac = true,
                _ => {}
            }
        }
    }
    let has_libsoxr = std::process::Command::new(&path)
        .args(["-hide_banner", "-buildconf"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("--enable-libsoxr"));

    TranscoderInfo {
        ffmpeg_path: Some(path),
        has_libopus,
        has_libfdk_aac,
        has_libsoxr,
    }
}

pub(super) fn which_ffmpeg() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join("ffmpeg");
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct TranscodeSpec {
    pub quality: String,
    pub mime: &'static str,
    pub filter_args: Vec<String>,
    pub codec_args: Vec<String>,
    pub fmt_args: Vec<String>,
    pub wav_header: Option<Vec<u8>>,
    pub exact_length: Option<u64>,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

pub fn parse_transcode_spec(
    quality: &str,
    container: &str,
    track: &Track,
    total_samples: u64,
    info: &TranscoderInfo,
) -> Option<TranscodeSpec> {
    let quality = AudioQuality::parse(quality)?;
    if quality == AudioQuality::Wav {
        return Some(build_wav_spec(track, total_samples, info.has_libsoxr));
    }

    let bitrate = quality.lossy_bitrate_kbps()?;
    let container = container.trim().to_ascii_lowercase();
    Some(build_lossy_spec(
        quality.as_str(),
        bitrate,
        &container,
        track.channels > 2,
        info,
    ))
}

pub(super) fn build_lossy_spec(
    quality: &str,
    bitrate_kbps: u32,
    container: &str,
    downmix: bool,
    info: &TranscoderInfo,
) -> TranscodeSpec {
    let bitrate = format!("{bitrate_kbps}k");
    if matches!(container, "adts" | "aac") {
        return build_aac_spec(quality, &bitrate, info.has_libsoxr, info.has_libfdk_aac);
    }

    let af = if info.has_libsoxr {
        "aresample=48000:resampler=soxr:precision=28:osf=flt:rematrix_maxval=1.0,aformat=channel_layouts=mono|stereo"
    } else {
        "aresample=48000:resampler=swr:filter_size=128:phase_shift=10:kaiser_beta=12:cutoff=0.96:tsf=fltp:osf=flt:rematrix_maxval=1.0,aformat=channel_layouts=mono|stereo"
    };

    let (mime, fmt_args) = if container == "webm" {
        (
            "audio/webm; codecs=\"opus\"",
            vec!["-f".into(), "webm".into()],
        )
    } else if container == "mp4" {
        (
            "audio/mp4; codecs=\"opus\"",
            vec![
                "-f".into(),
                "mp4".into(),
                "-movflags".into(),
                "frag_keyframe+empty_moov+default_base_moof".into(),
            ],
        )
    } else {
        (
            "audio/ogg; codecs=\"opus\"",
            vec!["-f".into(), "ogg".into()],
        )
    };

    let mut codec_args = vec![
        "-c:a".into(),
        "libopus".into(),
        "-b:a".into(),
        bitrate,
        "-vbr".into(),
        "on".into(),
        "-compression_level".into(),
        "10".into(),
        "-frame_duration".into(),
        "20".into(),
        "-application".into(),
        "audio".into(),
    ];
    if downmix {
        codec_args.push("-ac".into());
        codec_args.push("2".into());
    }

    TranscodeSpec {
        quality: quality.into(),
        mime,
        filter_args: vec!["-af".into(), af.into()],
        codec_args,
        fmt_args,
        wav_header: None,
        exact_length: None,
        sample_rate: 48000,
        channels: 2,
        bits_per_sample: 16,
    }
}

fn build_aac_spec(quality: &str, bitrate: &str, has_soxr: bool, has_fdk: bool) -> TranscodeSpec {
    let af = if has_soxr {
        "aresample=48000:resampler=soxr:precision=28:osf=flt:rematrix_maxval=1.0,aformat=channel_layouts=mono|stereo"
    } else {
        "aresample=48000:resampler=swr:osf=flt:rematrix_maxval=1.0,aformat=channel_layouts=mono|stereo"
    };
    let codec = if has_fdk { "libfdk_aac" } else { "aac" };
    TranscodeSpec {
        quality: quality.into(),
        mime: "audio/aac",
        filter_args: vec!["-af".into(), af.into()],
        codec_args: vec!["-c:a".into(), codec.into(), "-b:a".into(), bitrate.into()],
        fmt_args: vec!["-f".into(), "adts".into()],
        wav_header: None,
        exact_length: None,
        sample_rate: 48000,
        channels: 2,
        bits_per_sample: 16,
    }
}

fn build_wav_spec(track: &Track, total_samples: u64, has_soxr: bool) -> TranscodeSpec {
    let is_dsd = track.bit_depth == 1
        || track.ext.eq_ignore_ascii_case(".dsf")
        || track.mime.contains("dsf");
    let sr: u32 = if is_dsd {
        88_200
    } else if track.sample_rate > 0 {
        (track.sample_rate as u32).clamp(8000, 192_000)
    } else {
        44_100
    };
    let ch: u16 = if track.channels > 0 {
        (track.channels as u16).clamp(1, 2)
    } else {
        2
    };
    // Only use 16-bit PCM when source is confirmed <=16-bit (and not 1-bit DSD).
    // Unknown bit depth (e.g. 24-bit ALAC .m4a or lossy) defaults to 24-bit PCM.
    let bps: u16 = if !is_dsd && track.bit_depth > 1 && track.bit_depth <= 16 {
        16
    } else {
        24
    };
    let (pcm_codec, pcm_fmt) = if bps == 24 {
        ("pcm_s24le", "s24le")
    } else {
        ("pcm_s16le", "s16le")
    };

    let mut filter_args = Vec::new();
    if is_dsd {
        let af = if has_soxr {
            format!(
                "aresample={sr}:resampler=soxr:precision=28:dither_method=triangular,lowpass=f=28000:poles=2"
            )
        } else {
            format!(
                "aresample={sr}:resampler=swr:filter_size=128:phase_shift=10:kaiser_beta=12:cutoff=0.68:tsf=fltp:dither_method=triangular"
            )
        };
        filter_args = vec!["-af".into(), af];
    } else if track.bit_depth > 24 {
        filter_args = vec!["-af".into(), "aresample=dither_method=triangular".into()];
    }

    let mut data_size: u32 = 0xFFFF_FFFF;
    let mut exact_length: Option<u64> = None;
    if !is_dsd && total_samples > 0 && sr > 0 {
        let bytes_per_frame = u64::from(ch) * u64::from(bps / 8);
        let total_bytes = total_samples.saturating_mul(bytes_per_frame);
        if total_bytes > 0 && total_bytes <= 0xFFFF_FF00 {
            data_size = total_bytes as u32;
            exact_length = Some(44 + total_bytes);
        }
    }

    let wav_header = build_wav_header(sr, ch, bps, data_size);

    TranscodeSpec {
        quality: "wav".into(),
        mime: "audio/wav",
        filter_args,
        codec_args: vec![
            "-c:a".into(),
            pcm_codec.into(),
            "-ar".into(),
            sr.to_string(),
            "-ac".into(),
            ch.to_string(),
        ],
        fmt_args: vec!["-f".into(), pcm_fmt.into()],
        wav_header: Some(wav_header),
        exact_length,
        sample_rate: sr,
        channels: ch,
        bits_per_sample: bps,
    }
}

pub fn build_wav_header(
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    data_size: u32,
) -> Vec<u8> {
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * block_align as u32;
    let riff_size = data_size.saturating_add(36);

    let mut hdr = Vec::with_capacity(44);
    hdr.extend_from_slice(b"RIFF");
    hdr.extend_from_slice(&riff_size.to_le_bytes());
    hdr.extend_from_slice(b"WAVE");
    hdr.extend_from_slice(b"fmt ");
    hdr.extend_from_slice(&16u32.to_le_bytes());
    hdr.extend_from_slice(&1u16.to_le_bytes()); // PCM
    hdr.extend_from_slice(&channels.to_le_bytes());
    hdr.extend_from_slice(&sample_rate.to_le_bytes());
    hdr.extend_from_slice(&byte_rate.to_le_bytes());
    hdr.extend_from_slice(&block_align.to_le_bytes());
    hdr.extend_from_slice(&bits_per_sample.to_le_bytes());
    hdr.extend_from_slice(b"data");
    hdr.extend_from_slice(&data_size.to_le_bytes());
    hdr
}

/// Byte-range and seek parameters for a transcoded stream.
#[derive(Debug, Default)]
pub struct StreamRange {
    pub header_slice: Vec<u8>,
    pub pcm_want: Option<u64>,
    pub skip_bytes: u64,
    pub seek_sec: Option<f64>,
    /// Maximum tail silence padding (bytes) when ffmpeg ends slightly short of `pcm_want`.
    pub max_pad_bytes: u64,
}

/// Where a transcode's output can be cached: the LRU cache plus a stable identity
/// for the source (local file path+stamp, or Qobuz track id + source format).
pub struct CacheTarget<'a> {
    pub cache: Arc<super::transcode_cache::TranscodeCache>,
    pub identity: &'a str,
}

/// Spawns `ffmpeg` to transcode `input` (file path or HTTPS URL) according to `spec`
/// and streams stdout chunks into an `axum::body::Body`.
///
/// Pre-reads the first chunk before returning `Ok(Body)` so immediate ffmpeg errors
/// surface as HTTP 502 instead of an empty 200/206 response. Kills/reaps `ffmpeg`
/// immediately if the HTTP client disconnects (`tx.closed()`).
///
/// When `tee` is provided, output bytes are also written to its temp file; the file
/// is committed only if the stream runs to clean EOF, otherwise discarded.
pub async fn spawn_ffmpeg_stream(
    ffmpeg_path: &Path,
    input: &str,
    spec: &TranscodeSpec,
    range: StreamRange,
    tee: Option<CacheWriter>,
) -> std::io::Result<axum::body::Body> {
    let permit = tokio::time::timeout(
        Duration::from_secs(15),
        transcode_semaphore().acquire_owned(),
    )
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "transcode capacity saturated",
        )
    })?
    .map_err(|_| std::io::Error::other("transcode semaphore closed"))?;

    let mut cmd = ffmpeg_command(ffmpeg_path);
    if input.starts_with("http://") || input.starts_with("https://") {
        cmd.args([
            "-protocol_whitelist",
            "http,https,tls,tcp",
            "-rw_timeout",
            "15000000",
        ]);
    }
    if let Some(ss) = range.seek_sec
        && ss.is_finite()
        && ss > 0.0
        && ss < 86_400.0
    {
        cmd.args(["-ss", &format!("{ss:.9}")]);
    }
    cmd.args(["-i", input]);
    map_ffmpeg_audio(&mut cmd, "2");
    cmd.args(&spec.filter_args);
    cmd.args(&spec.codec_args);
    cmd.args(&spec.fmt_args);
    cmd.arg("pipe:1");

    let mut child = cmd.spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("ffmpeg stdout unavailable"))?;

    // Discard sub-frame bytes and pre-read the first chunk under a 15s timeout so a
    // wedged ffmpeg or slow upstream never hangs the HTTP request indefinitely.
    let first_cap = range.pcm_want.map_or(4096, |w| (w as usize).min(4096));
    let first = match tokio::time::timeout(
        Duration::from_secs(15),
        read_initial_chunk(&mut stdout, range.skip_bytes, first_cap),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(e)) => {
            stop_ffmpeg(&mut child).await;
            return Err(e);
        }
        Err(_) => {
            stop_ffmpeg(&mut child).await;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "ffmpeg timed out before producing audio output",
            ));
        }
    };

    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<bytes::Bytes>>(16);
    tokio::spawn(async move {
        let _permit = permit;
        pump_ffmpeg_stdout(child, stdout, first, range, tx, tee).await;
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Ok(axum::body::Body::from_stream(stream))
}

pub(super) fn ffmpeg_command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}

pub(super) fn map_ffmpeg_audio(cmd: &mut Command, threads: &str) {
    cmd.args([
        "-threads",
        threads,
        "-map",
        "0:a:0",
        "-vn",
        "-sn",
        "-dn",
        "-map_metadata",
        "-1",
        "-flush_packets",
        "1",
    ]);
}

pub(super) async fn stop_ffmpeg(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

async fn read_initial_chunk(
    stdout: &mut tokio::process::ChildStdout,
    mut to_skip: u64,
    first_cap: usize,
) -> std::io::Result<Vec<u8>> {
    let mut discard = [0u8; 4096];
    while to_skip > 0 {
        let want = (to_skip as usize).min(discard.len());
        match stdout.read(&mut discard[..want]).await? {
            0 => break,
            n => to_skip -= n as u64,
        }
    }

    let mut first = vec![0u8; first_cap.max(1)];
    let first_n = stdout.read(&mut first[..first_cap]).await?;
    if first_n == 0 && first_cap > 0 {
        return Err(std::io::Error::other("ffmpeg produced no audio output"));
    }
    first.truncate(first_n);
    Ok(first)
}

async fn pump_ffmpeg_stdout(
    mut child: tokio::process::Child,
    mut stdout: tokio::process::ChildStdout,
    first: Vec<u8>,
    range: StreamRange,
    tx: tokio::sync::mpsc::Sender<std::io::Result<bytes::Bytes>>,
    mut tee: Option<CacheWriter>,
) {
    let mut pcm_written = first.len() as u64;
    let mut ok = send_prelude(&range, &first, &tx, &mut tee).await;
    if ok {
        let (loop_bytes, clean) =
            stream_pcm_loop(&mut stdout, &tx, pcm_written, range.pcm_want, &mut tee).await;
        pcm_written += loop_bytes;
        ok = clean;
        pad_trailing_silence(&tx, range.pcm_want, pcm_written, range.max_pad_bytes).await;
    }
    commit_transcode_cache(tee, ok).await;

    stop_ffmpeg(&mut child).await;
}

/// Sends the WAV header (if any) and the pre-read first chunk, teeing the chunk to
/// the cache writer. Returns false once the client is gone or a send fails.
async fn send_prelude(
    range: &StreamRange,
    first: &[u8],
    tx: &tokio::sync::mpsc::Sender<std::io::Result<bytes::Bytes>>,
    tee: &mut Option<CacheWriter>,
) -> bool {
    if !range.header_slice.is_empty()
        && tx
            .send(Ok(bytes::Bytes::from(range.header_slice.clone())))
            .await
            .is_err()
    {
        return false;
    }
    if first.is_empty() {
        return true;
    }
    if tx
        .send(Ok(bytes::Bytes::copy_from_slice(first)))
        .await
        .is_err()
    {
        return false;
    }
    if let Some(t) = tee.as_mut() {
        t.write_chunk(first).await;
    }
    true
}

/// Pads up to `max_pad_bytes` of silence when ffmpeg ends slightly short of an
/// exact-length WAV request.
async fn pad_trailing_silence(
    tx: &tokio::sync::mpsc::Sender<std::io::Result<bytes::Bytes>>,
    pcm_want: Option<u64>,
    pcm_written: u64,
    max_pad_bytes: u64,
) {
    if let Some(want) = pcm_want
        && pcm_written < want
        && want - pcm_written <= max_pad_bytes
    {
        pad_silence(tx, want - pcm_written).await;
    }
}

/// Commits the cached copy only when the whole stream reached clean EOF; a client
/// disconnect, read error, or poisoned writer discards the temp file instead.
async fn commit_transcode_cache(tee: Option<CacheWriter>, clean: bool) {
    if let Some(t) = tee.filter(|_| clean) {
        match t.finish().await {
            Ok(path) => tracing::debug!(?path, "transcode cache: committed entry"),
            Err(e) => tracing::warn!(error = %e, "transcode cache: commit failed"),
        }
    }
}

async fn stream_pcm_loop(
    stdout: &mut tokio::process::ChildStdout,
    tx: &tokio::sync::mpsc::Sender<std::io::Result<bytes::Bytes>>,
    mut pcm_written: u64,
    pcm_want: Option<u64>,
    tee: &mut Option<CacheWriter>,
) -> (u64, bool) {
    // Returns `(bytes streamed this loop, clean)`. `clean` is true when ffmpeg's
    // stdout ended at a natural boundary (EOF or the requested length); false on
    // client disconnect or read error, which disqualifies the output for caching.
    let start = pcm_written;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let cap = match pcm_want {
            Some(want) if pcm_written >= want => return (pcm_written - start, true),
            Some(want) => ((want - pcm_written) as usize).min(buf.len()),
            None => buf.len(),
        };
        let read_res = tokio::select! {
            biased;
            _ = tx.closed() => return (pcm_written - start, false),
            res = stdout.read(&mut buf[..cap]) => res,
        };
        match read_res {
            Ok(0) => return (pcm_written - start, true),
            Ok(n) => {
                pcm_written += n as u64;
                if tx
                    .send(Ok(bytes::Bytes::copy_from_slice(&buf[..n])))
                    .await
                    .is_err()
                {
                    return (pcm_written - start, false);
                }
                if let Some(t) = tee.as_mut() {
                    t.write_chunk(&buf[..n]).await;
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e)).await;
                return (pcm_written - start, false);
            }
        }
    }
}

async fn pad_silence(tx: &tokio::sync::mpsc::Sender<std::io::Result<bytes::Bytes>>, mut rem: u64) {
    while rem > 0 {
        let chunk = (rem as usize).min(16 * 1024);
        if tx
            .send(Ok(bytes::Bytes::from(vec![0u8; chunk])))
            .await
            .is_err()
        {
            break;
        }
        rem -= chunk as u64;
    }
}
