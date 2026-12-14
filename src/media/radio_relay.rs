use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::Body;
use bytes::Bytes;
use futures_util::{StreamExt, future, stream};
use tokio::io::AsyncWriteExt;
use tokio::process::{ChildStdin, Command};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::io::ReaderStream;

use crate::queue::AudioQuality;

use super::radio_input::{self, HLS_SEGMENT_TIMEOUT, RadioInput, RadioInputKind};
use super::transcode::{
    TranscodeSpec, build_lossy_spec, detect_transcoder, ffmpeg_command, map_ffmpeg_audio,
    stop_ffmpeg, which_ffmpeg,
};

// Live connections can hold a slot for hours. Never borrow song transcode permits.
static RADIO_LISTENERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));
static RADIO_FFMPEG: LazyLock<Option<PathBuf>> = LazyLock::new(which_ffmpeg);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
// Don't abort the response at the same instant a stalled station read
// triggers a guarded reconnect.
const PASSTHROUGH_IDLE_TIMEOUT: Duration =
    Duration::from_secs(radio_input::READ_TIMEOUT.as_secs() + 10);
// Let the HLS input deadline fire first, with headroom for FFmpeg to produce output.
const HLS_IDLE_TIMEOUT: Duration = Duration::from_secs(HLS_SEGMENT_TIMEOUT.as_secs() + 5);
const OUTPUT_CHUNK: usize = 4096;
// Per listener, after passthrough/remux/encoding. No fill delay and no
// overwriting unread bytes: arbitrary drops can break codec framing.
const BUFFER_BYTES: usize = 128 * 1024;
const BUFFER_SLOTS: usize = BUFFER_BYTES / OUTPUT_CHUNK;
// One episode of HLS reconnects shares a bounded wall-time budget. A healthy
// run at least this long starts a fresh budget; at most this many guarded
// reopens are attempted per budget. Each reopened attempt's wait for first
// audio is reserved against the budget, so the episode total never exceeds it.
const HLS_RECONNECT_BUDGET: Duration = Duration::from_secs(60);
const HLS_GOOD_AUDIO_RESET: Duration = Duration::from_secs(30);
const HLS_MAX_RECONNECTS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioRelayKind {
    Audio,
    Hls,
    Playlist,
}

/// HLS passthrough needs FFmpeg for remuxing but does not need an encoder.
pub fn radio_hls_available() -> bool {
    RADIO_FFMPEG.is_some()
}

/// Delivers live radio without seeking or caching. Direct and playlist-resolved
/// audio pass through unchanged; HLS AAC is remuxed into a continuous ADTS stream.
/// Opening the body waits for audio so startup failures can be reported as HTTP
/// errors. HLS streams that fail mid-stream reopen a whole fresh input within a
/// bounded budget while the client's response body stays open.
pub async fn relay_radio(url: &str, kind: RadioRelayKind, mime: &str) -> io::Result<Body> {
    let (kind, cmd, idle_timeout, reopen) = match kind {
        RadioRelayKind::Audio => (RadioInputKind::Audio, None, PASSTHROUGH_IDLE_TIMEOUT, None),
        RadioRelayKind::Playlist => (
            RadioInputKind::Playlist,
            None,
            PASSTHROUGH_IDLE_TIMEOUT,
            None,
        ),
        RadioRelayKind::Hls => (
            RadioInputKind::Hls,
            Some(radio_command(radio_ffmpeg()?)),
            HLS_IDLE_TIMEOUT,
            Some(hls_reopen(url, mime)),
        ),
    };
    let permit = listener_permit()?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let input = timeout_at(deadline, radio_input::open(url, kind, mime))
        .await
        .map_err(|_| timed_out("radio input timed out opening the station"))??;
    start_relay(cmd, input, permit, deadline, idle_timeout, reopen).await
}

/// A fresh guarded HLS input open, boxed so the relay worker can own it.
type HlsOpenFuture = Pin<Box<dyn Future<Output = io::Result<RadioInput>> + Send>>;
type HlsOpen = Box<dyn Fn() -> HlsOpenFuture + Send>;

/// Rebuilds the FFmpeg command and reopens a whole fresh HLS input (a new
/// playlist from the original station URL at the live edge) for each attempt.
/// Every reopen runs the same guarded validation as the initial open.
struct HlsReopen {
    command: Box<dyn Fn() -> io::Result<Command> + Send>,
    open: HlsOpen,
    // A healthy run of at least this long in the attempt that just failed
    // earns a fresh reconnect budget. Injectable so tests need not wait 30s.
    good_audio_reset: Duration,
}

fn hls_reopen(url: &str, mime: &str) -> HlsReopen {
    let (open_url, open_mime) = (url.to_owned(), mime.to_owned());
    HlsReopen {
        command: Box::new(|| -> io::Result<Command> { Ok(radio_command(radio_ffmpeg()?)) }),
        open: Box::new(move || -> HlsOpenFuture {
            let (url, mime) = (open_url.clone(), open_mime.clone());
            Box::pin(async move { radio_input::open(&url, RadioInputKind::Hls, &mime).await })
        }),
        good_audio_reset: HLS_GOOD_AUDIO_RESET,
    }
}

/// Records when a relay attempt first delivers audio to the client, so the HLS
/// reopen loop can tell startup failures (no audio yet) from mid-stream ones
/// and measure how long a reconnect took to resume audio. Fields are atomics
/// only so the struct is `Sync` across the relay's `tokio::spawn`; access is
/// still single-task, so no cross-thread contention exists.
struct AudioStart {
    /// True once any attempt has delivered audio; never cleared.
    started: AtomicBool,
    /// Nanos since `epoch` of the current attempt's first audio; 0 before it.
    first_at: AtomicU64,
    epoch: Instant,
}

impl AudioStart {
    fn new() -> Self {
        Self {
            started: AtomicBool::new(false),
            first_at: AtomicU64::new(0),
            epoch: Instant::now(),
        }
    }

    fn begin_attempt(&self) {
        self.first_at.store(0, Ordering::Release);
    }

    fn mark(&self) {
        self.started.store(true, Ordering::Release);
        self.first_at
            .store(self.epoch.elapsed().as_nanos() as u64, Ordering::Release);
    }

    fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    /// When the current attempt first delivered audio, if it did.
    fn first_audio(&self) -> Option<Instant> {
        let nanos = self.first_at.load(Ordering::Acquire);
        (nanos != 0).then(|| self.epoch + Duration::from_nanos(nanos))
    }
}

fn radio_transcode_container(container: &str) -> bool {
    matches!(container, "ogg" | "webm" | "mp4" | "adts")
}

pub(crate) fn radio_transcode_available(container: &str) -> bool {
    radio_transcode_container(container) && detect_transcoder().available()
}

/// Starts a pipe-only transcode of direct radio audio. A prior probe does not
/// authorize encoding: this connection must independently confirm the rate.
pub(crate) async fn relay_radio_transcoded(
    url: &str,
    mime: &str,
    quality: AudioQuality,
    container: &str,
) -> io::Result<Body> {
    let target = quality.lossy_bitrate_kbps().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "radio transcode requires a lossy quality",
        )
    })?;
    if !radio_transcode_container(container) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsupported radio transcode container",
        ));
    }
    let permit = listener_permit()?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let (input, demuxer) = timeout_at(deadline, radio_input::open_above_bitrate(url, mime, target))
        .await
        .map_err(|_| timed_out("radio input timed out opening the station"))??;
    let info = detect_transcoder();
    let path = info
        .ffmpeg_path
        .as_deref()
        .filter(|_| info.available())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::Unsupported, "radio transcoder unavailable")
        })?;
    let spec = build_lossy_spec(quality.as_str(), target, container, false, info);
    let cmd = radio_transcode_command(path, demuxer, container, &spec);
    start_relay(Some(cmd), input, permit, deadline, IDLE_TIMEOUT, None).await
}

fn listener_permit() -> io::Result<OwnedSemaphorePermit> {
    Arc::clone(&RADIO_LISTENERS)
        .try_acquire_owned()
        .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "radio relay capacity saturated"))
}

fn radio_ffmpeg() -> io::Result<&'static Path> {
    RADIO_FFMPEG.as_deref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "HLS radio relay requires FFmpeg",
        )
    })
}

fn radio_command(ffmpeg: &Path) -> Command {
    let mut cmd = radio_pipe_command(ffmpeg, "aac,mpegts", Some("aac"));
    // Select one required audio stream, never timed ID3. The probe whitelist
    // restricts decoders, not stream copy: also require the AAC-only bitstream
    // filter before the ADTS muxer. Neither stage re-encodes AAC payloads.
    map_ffmpeg_audio(&mut cmd, "1");
    cmd.args([
        "-xerror",
        "-abort_on",
        "empty_output",
        "-bsf:a",
        "aac_adtstoasc",
        "-c:a",
        "copy",
        "-f",
        "adts",
        "pipe:1",
    ]);
    cmd
}

fn radio_transcode_command(
    ffmpeg: &Path,
    demuxer: &str,
    container: &str,
    spec: &TranscodeSpec,
) -> Command {
    let mut cmd = radio_pipe_command(ffmpeg, demuxer, None);
    map_ffmpeg_audio(&mut cmd, "1");
    cmd.args(&spec.filter_args)
        .args(&spec.codec_args)
        .args(&spec.fmt_args);
    // Bound muxer buffering for live input that may never reach EOF.
    match container {
        "mp4" => cmd.args(["-frag_duration", "1000000"]),
        "webm" => cmd.args(["-live", "1", "-cluster_time_limit", "1000"]),
        _ => &mut cmd,
    };
    cmd.arg("pipe:1");
    cmd
}

fn radio_pipe_command(ffmpeg: &Path, demuxers: &str, codec_whitelist: Option<&str>) -> Command {
    let mut cmd = ffmpeg_command(ffmpeg);
    if let Some(codecs) = codec_whitelist {
        cmd.args(["-codec_whitelist", codecs]);
    }
    // Rust handles all network requests and validates the audio input.
    cmd.stdin(Stdio::piped()).args([
        "-protocol_whitelist",
        "pipe",
        "-format_whitelist",
        demuxers,
        "-probesize",
        "32768",
        "-analyzeduration",
        "500000",
        "-i",
        "pipe:0",
    ]);
    cmd
}

async fn start_relay(
    cmd: Option<Command>,
    input: RadioInput,
    permit: OwnedSemaphorePermit,
    deadline: Instant,
    idle_timeout: Duration,
    reopen: Option<HlsReopen>,
) -> io::Result<Body> {
    let (tx, mut rx) = mpsc::channel(BUFFER_SLOTS);
    let (finished, result) = oneshot::channel();
    tokio::spawn(async move {
        let audio_start = AudioStart::new();
        let end = match reopen {
            Some(reopen) => {
                let cmd = cmd.expect("HLS relay always carries a command");
                hls_session(
                    reopen,
                    cmd,
                    input,
                    &tx,
                    deadline,
                    idle_timeout,
                    &audio_start,
                )
                .await
            }
            None => match cmd {
                Some(cmd) => {
                    relay_ffmpeg(cmd, input, &tx, deadline, idle_timeout, &audio_start).await
                }
                None => tokio::select! {
                    biased;
                    _ = tx.closed() => Ok(()),
                    end = relay_output(input, &tx, deadline, idle_timeout, &audio_start) => end,
                },
            },
        };
        // One listener slot spans the whole session, including every restart.
        drop(permit);
        let _ = finished.send(end);
    });

    let Some(first) = rx.recv().await else {
        relay_result(result).await?;
        return Err(io::Error::other("radio relay ended before producing audio"));
    };
    let output = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| (Ok(chunk), rx))
    });
    let tail =
        stream::once(async { relay_result(result).await.err().map(Err) }).filter_map(future::ready);
    Ok(Body::from_stream(
        stream::once(future::ready(Ok(first)))
            .chain(output)
            .chain(tail),
    ))
}

/// Streams one HLS relay session. Only the input and FFmpeg child are replaced
/// on restart; the client's response body stays the same. Restarts happen only
/// after audio started, never on client disconnect or permanent validation
/// failures, and stop once the episode's reconnect budget is exhausted.
async fn hls_session(
    reopen: HlsReopen,
    cmd: Command,
    mut input: RadioInput,
    tx: &mpsc::Sender<Bytes>,
    startup: Instant,
    idle_timeout: Duration,
    audio_start: &AudioStart,
) -> io::Result<()> {
    let mut cmd = Some(cmd);
    let mut deadline = startup;
    // One episode's reconnect accounting: wall time spent reopening and the
    // guarded opens attempted since the last healthy reset.
    let mut spent = Duration::ZERO;
    let mut attempts = 0usize;
    // Start of the guarded open that began the current attempt; its
    // first-audio reservation stays charged until the attempt settles.
    let mut reopen_start: Option<Instant> = None;
    loop {
        audio_start.begin_attempt();
        let end = relay_ffmpeg(
            cmd.take().expect("HLS relay command"),
            input,
            tx,
            deadline,
            idle_timeout,
            audio_start,
        )
        .await;
        let now = Instant::now();
        let audio = audio_start.first_audio();
        if let Some(start) = reopen_start.take() {
            // A reconnect ends when audio resumes (or the attempt fails);
            // refund the reservation for the time actually used.
            let used = audio
                .map_or(now, |at| at.max(start))
                .saturating_duration_since(start)
                .min(STARTUP_TIMEOUT);
            spent = spent.saturating_sub(STARTUP_TIMEOUT - used);
        }
        match end {
            // Client disconnect or a clean end of stream: the body simply ends.
            Ok(()) => return Ok(()),
            Err(err) => {
                if !audio_start.started() {
                    // Nothing was ever delivered: a startup failure for HTTP.
                    return Err(err);
                }
                if matches!(
                    err.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::BrokenPipe
                ) {
                    // Neither invalid input nor a stalled listener improves by reopening.
                    return Err(err);
                }
                // Only the attempt that just failed can earn a reset, and only
                // if it delivered audio for a sustained healthy run. A reopen
                // that dies without audio must not reuse an older run's reset.
                if audio.is_some_and(|at| now.duration_since(at) >= reopen.good_audio_reset) {
                    spent = Duration::ZERO;
                    attempts = 0;
                }
                let fresh = loop {
                    let remaining = HLS_RECONNECT_BUDGET.saturating_sub(spent);
                    if attempts >= HLS_MAX_RECONNECTS || remaining <= STARTUP_TIMEOUT {
                        return Err(err);
                    }
                    attempts += 1;
                    let open_start = Instant::now();
                    let opened = tokio::select! {
                        biased;
                        _ = tx.closed() => return Ok(()),
                        result = timeout(remaining - STARTUP_TIMEOUT, (reopen.open)()) => result,
                    };
                    spent += open_start.elapsed();
                    match opened {
                        Err(_) => {
                            return Err(timed_out("radio relay timed out reopening the station"));
                        }
                        Ok(Err(open_err)) if open_err.kind() == io::ErrorKind::InvalidData => {
                            return Err(open_err);
                        }
                        // Transient open failures retry within the budget.
                        Ok(Err(_)) => continue,
                        Ok(Ok(fresh)) => break fresh,
                    }
                };
                if tx.is_closed() {
                    // The client left while we were reopening.
                    return Ok(());
                }
                input = fresh;
                cmd = Some((reopen.command)()?);
                let start = Instant::now();
                reopen_start = Some(start);
                // Reserve the worst-case wait for the reopened attempt's first
                // audio so the episode total stays within the budget.
                spent += STARTUP_TIMEOUT;
                deadline = start + STARTUP_TIMEOUT;
            }
        }
    }
}

async fn relay_ffmpeg(
    mut cmd: Command,
    input: RadioInput,
    tx: &mpsc::Sender<Bytes>,
    deadline: Instant,
    idle_timeout: Duration,
    audio_start: &AudioStart,
) -> io::Result<()> {
    let mut child = cmd.spawn()?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        stop_ffmpeg(&mut child).await;
        return Err(io::Error::other("radio relay FFmpeg pipes unavailable"));
    };
    let output = Box::pin(ReaderStream::with_capacity(stdout, OUTPUT_CHUNK));
    // Leaving the select drops the upstream and both pipes before we reap the child.
    let end = tokio::select! {
        biased;
        _ = tx.closed() => Ok(()),
        end = async {
            relay_output(output, tx, deadline, idle_timeout, audio_start).await?;
            let status = timeout(IDLE_TIMEOUT, child.wait())
                .await
                .map_err(|_| timed_out("radio relay FFmpeg did not exit after closing its output"))??;
            if !status.success() {
                return Err(io::Error::other(format!("radio relay FFmpeg exited with {status}")));
            }
            Ok(())
        } => end,
        end = feed_input(stdin, input) => end,
    };
    stop_ffmpeg(&mut child).await;
    end
}

async fn relay_result(result: oneshot::Receiver<io::Result<()>>) -> io::Result<()> {
    result
        .await
        .map_err(|_| io::Error::other("radio relay worker stopped unexpectedly"))?
}

async fn feed_input(mut stdin: ChildStdin, mut input: RadioInput) -> io::Result<()> {
    while let Some(chunk) = input.next().await {
        match stdin.write_all(&chunk?).await {
            // Let the output pump drain buffered audio and report FFmpeg's exit status.
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => break,
            result => result?,
        }
    }
    // Close stdin at a clean upstream EOF so FFmpeg can flush its remaining audio.
    drop(stdin);
    drop(input);
    future::pending().await
}

async fn relay_output(
    input: RadioInput,
    tx: &mpsc::Sender<Bytes>,
    deadline: Instant,
    idle_timeout: Duration,
    audio_start: &AudioStart,
) -> io::Result<()> {
    let mut input = input.filter(|chunk| future::ready(!matches!(chunk, Ok(b) if b.is_empty())));
    let mut pending = timeout_at(deadline, input.next())
        .await
        .map_err(|_| timed_out("radio relay timed out before producing audio"))?
        .ok_or_else(|| io::Error::other("radio relay ended before producing audio"))??;
    let mut first = true;
    loop {
        // Reserve before reading more. Backpressure is a listener stall,
        // not a station failure, including across an HLS restart.
        let Ok(slot) = timeout(IDLE_TIMEOUT, tx.reserve()).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                "radio relay client stopped reading audio",
            )
        })?
        else {
            return Ok(());
        };
        if pending.is_empty() {
            let Some(chunk) = timeout(idle_timeout, input.next())
                .await
                .map_err(|_| timed_out("radio relay stopped producing audio"))?
            else {
                return Ok(());
            };
            pending = chunk?;
        }
        // A Bytes slice can retain a much larger network allocation. Own
        // only the bytes charged to this slot, even for large HTTP chunks.
        let part = pending.split_to(pending.len().min(OUTPUT_CHUNK));
        slot.send(Bytes::copy_from_slice(&part));
        if first {
            audio_start.mark();
            first = false;
        }
    }
}

fn timed_out(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, message)
}

#[cfg(test)]
mod tests;
