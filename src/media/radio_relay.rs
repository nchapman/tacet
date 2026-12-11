use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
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

use super::radio_input::{self, HLS_SEGMENT_TIMEOUT, RadioInput, RadioInputKind};
use super::transcode::{ffmpeg_command, map_ffmpeg_audio, stop_ffmpeg, which_ffmpeg};

// Live connections can hold a slot for hours. Never borrow song transcode permits.
static RADIO_LISTENERS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(4)));
static RADIO_FFMPEG: LazyLock<Option<PathBuf>> = LazyLock::new(which_ffmpeg);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
// Let the HLS input deadline fire first, with headroom for FFmpeg to produce output.
const HLS_IDLE_TIMEOUT: Duration = Duration::from_secs(HLS_SEGMENT_TIMEOUT.as_secs() + 5);
const OUTPUT_CHUNK: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioRelayKind {
    Audio,
    Hls,
    Playlist,
}

/// Only HLS requires FFmpeg; no encoder is needed for radio.
pub fn radio_hls_available() -> bool {
    RADIO_FFMPEG.is_some()
}

/// Delivers live radio without seeking or caching. Direct and playlist-resolved
/// audio pass through unchanged; HLS AAC is remuxed into a continuous ADTS stream.
/// Opening the body waits for audio so startup failures can be reported as HTTP errors.
pub async fn relay_radio(url: &str, kind: RadioRelayKind, mime: &str) -> io::Result<Body> {
    let (kind, cmd, idle_timeout) = match kind {
        RadioRelayKind::Audio => (RadioInputKind::Audio, None, IDLE_TIMEOUT),
        RadioRelayKind::Playlist => (RadioInputKind::Playlist, None, IDLE_TIMEOUT),
        RadioRelayKind::Hls => (
            RadioInputKind::Hls,
            Some(radio_command(radio_ffmpeg()?)),
            HLS_IDLE_TIMEOUT,
        ),
    };
    let permit = Arc::clone(&RADIO_LISTENERS)
        .try_acquire_owned()
        .map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "radio relay capacity saturated"))?;
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    let input = timeout_at(deadline, radio_input::open(url, kind, mime))
        .await
        .map_err(|_| timed_out("radio input timed out opening the station"))??;
    start_relay(cmd, input, permit, deadline, idle_timeout).await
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
    let mut cmd = ffmpeg_command(ffmpeg);
    // Rust handles every network request and validates segments before they reach FFmpeg.
    cmd.stdin(Stdio::piped()).args([
        "-protocol_whitelist",
        "pipe",
        "-format_whitelist",
        "aac,mpegts",
        "-probesize",
        "32768",
        "-analyzeduration",
        "500000",
        "-i",
        "pipe:0",
    ]);
    // The MPEG-TS input may carry timed ID3; map only its AAC audio.
    map_ffmpeg_audio(&mut cmd, "1");
    cmd.args(["-c:a", "copy", "-f", "adts", "pipe:1"]);
    cmd
}

async fn start_relay(
    cmd: Option<Command>,
    input: RadioInput,
    permit: OwnedSemaphorePermit,
    deadline: Instant,
    idle_timeout: Duration,
) -> io::Result<Body> {
    let (tx, mut rx) = mpsc::channel(1);
    let (finished, result) = oneshot::channel();
    tokio::spawn(async move {
        let end = match cmd {
            Some(cmd) => relay_hls(cmd, input, &tx, deadline, idle_timeout).await,
            None => tokio::select! {
                biased;
                _ = tx.closed() => Ok(()),
                end = relay_output(input, &tx, deadline, idle_timeout) => end,
            },
        };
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

async fn relay_hls(
    mut cmd: Command,
    input: RadioInput,
    tx: &mpsc::Sender<Bytes>,
    deadline: Instant,
    idle_timeout: Duration,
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
            relay_output(output, tx, deadline, idle_timeout).await?;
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
            // Let the output pump drain buffered AAC and report FFmpeg's exit status.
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
) -> io::Result<()> {
    let mut input = input.filter(|chunk| future::ready(!matches!(chunk, Ok(b) if b.is_empty())));
    let first = timeout_at(deadline, input.next())
        .await
        .map_err(|_| timed_out("radio relay timed out before producing audio"))?
        .ok_or_else(|| io::Error::other("radio relay ended before producing audio"))??;
    if tx.send(first).await.is_err() {
        return Ok(());
    }

    loop {
        // Don't read until there is room for a chunk. A stalled client and a
        // stalled station are separate deadlines, neither grows a queue.
        let Ok(slot) = timeout(IDLE_TIMEOUT, tx.reserve())
            .await
            .map_err(|_| timed_out("radio relay client stopped reading audio"))?
        else {
            return Ok(());
        };
        let Some(chunk) = timeout(idle_timeout, input.next())
            .await
            .map_err(|_| timed_out("radio relay stopped producing audio"))?
        else {
            return Ok(());
        };
        slot.send(chunk?);
    }
}

fn timed_out(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, message)
}

#[cfg(test)]
mod tests;
