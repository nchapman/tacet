use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use tauri::{AppHandle, Emitter, Manager, Url, WebviewWindow};

const DEFAULT_SEEK_STEP_SECS: f64 = 10.0;
const MEDIA_EVENT_NAME: &str = "media-control";

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MediaPlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaStateUpdate {
    pub status: MediaPlaybackStatus,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub duration_sec: Option<f64>,
    pub position_sec: Option<f64>,
    pub shuffle: Option<bool>,
    pub volume: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    #[serde(rename_all = "camelCase")]
    Seek {
        position_sec: f64,
    },
    #[serde(rename_all = "camelCase")]
    SeekBy {
        delta_sec: f64,
    },
    #[serde(rename_all = "camelCase")]
    SetVolume {
        volume: f64,
    },
    #[serde(rename_all = "camelCase")]
    SetShuffle {
        enabled: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CachedMetadata {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover_url: Option<String>,
    duration: Option<Duration>,
}

#[derive(Default)]
struct WorkerSlot {
    pending: Option<MediaStateUpdate>,
    shutdown: bool,
}

struct WorkerState {
    slot: Mutex<WorkerSlot>,
    wake: Condvar,
}

/// Owns OS media controls via a single coalescing worker thread so IPC updates
/// never block callers and bursts of state changes collapse to the latest snapshot.
pub struct MediaController {
    worker: Mutex<Option<Arc<WorkerState>>>,
}

impl Default for MediaController {
    fn default() -> Self {
        Self {
            worker: Mutex::new(None),
        }
    }
}

impl MediaController {
    pub fn init(&self, app: &AppHandle, window: &WebviewWindow) {
        #[cfg(target_os = "windows")]
        let hwnd = extract_hwnd(window);
        #[cfg(not(target_os = "windows"))]
        let hwnd = {
            let _ = window;
            None
        };

        let config = PlatformConfig {
            dbus_name: "com.nchapman.tacet.desktop",
            display_name: "Tacet",
            hwnd,
        };

        let mut controls = match MediaControls::new(config) {
            Ok(controls) => controls,
            Err(err) => {
                eprintln!("tacet-desktop: OS media controls unavailable: {err}");
                return;
            }
        };

        let app_handle = app.clone();
        if let Err(err) = controls.attach(move |event| {
            handle_os_event(&app_handle, event);
        }) {
            eprintln!("tacet-desktop: failed to attach OS media control handler: {err}");
            return;
        }

        let state = Arc::new(WorkerState {
            slot: Mutex::new(WorkerSlot::default()),
            wake: Condvar::new(),
        });
        let worker_state = Arc::clone(&state);

        if let Err(err) = thread::Builder::new()
            .name("tacet-media-controls".into())
            .spawn(move || run_worker(controls, worker_state))
        {
            eprintln!("tacet-desktop: failed to start OS media worker: {err}");
            return;
        }

        let mut guard = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(state);
    }

    pub fn update(&self, update: MediaStateUpdate) {
        let worker = {
            let guard = self
                .worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.clone()
        };
        if let Some(worker) = worker {
            let mut slot = worker
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !slot.shutdown {
                slot.pending = Some(update);
                worker.wake.notify_one();
            }
        }
    }

    pub fn shutdown(&self) {
        let worker = {
            let mut guard = self
                .worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        if let Some(worker) = worker {
            let mut slot = worker
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.shutdown = true;
            slot.pending = None;
            worker.wake.notify_one();
        }
    }
}

fn run_worker(mut controls: MediaControls, worker: Arc<WorkerState>) {
    let mut last_metadata: Option<CachedMetadata> = None;
    #[cfg(target_os = "macos")]
    let mut last_shuffle: Option<bool> = None;
    #[cfg(target_os = "linux")]
    let mut last_volume: Option<f64> = None;

    loop {
        let next = {
            let mut slot = worker
                .slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while slot.pending.is_none() && !slot.shutdown {
                slot = worker
                    .wake
                    .wait(slot)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            if slot.shutdown {
                break;
            }
            slot.pending.take()
        };

        let Some(state) = next else {
            continue;
        };

        let duration = state.duration_sec.and_then(sanitize_duration);
        let progress = state
            .position_sec
            .and_then(sanitize_duration)
            .map(MediaPosition);

        let next_metadata = CachedMetadata {
            title: clean_text(state.title),
            artist: clean_text(state.artist),
            album: clean_text(state.album),
            cover_url: state.cover_url.as_deref().and_then(sanitize_cover_url),
            duration,
        };

        if last_metadata.as_ref() != Some(&next_metadata) {
            let meta = MediaMetadata {
                title: next_metadata.title.as_deref(),
                artist: next_metadata.artist.as_deref(),
                album: next_metadata.album.as_deref(),
                cover_url: next_metadata.cover_url.as_deref(),
                duration: next_metadata.duration,
            };
            if let Err(err) = controls.set_metadata(meta) {
                eprintln!("tacet-desktop: failed to update OS media metadata: {err}");
            } else {
                last_metadata = Some(next_metadata);
            }
        }

        let playback = match state.status {
            MediaPlaybackStatus::Playing => MediaPlayback::Playing { progress },
            MediaPlaybackStatus::Paused => MediaPlayback::Paused { progress },
            MediaPlaybackStatus::Stopped => MediaPlayback::Stopped,
        };
        if let Err(err) = controls.set_playback(playback) {
            eprintln!("tacet-desktop: failed to update OS playback state: {err}");
        }

        #[cfg(target_os = "macos")]
        if let Some(shuffle) = state.shuffle {
            if last_shuffle != Some(shuffle) && controls.set_shuffle(Some(shuffle)).is_ok() {
                last_shuffle = Some(shuffle);
            }
        }

        #[cfg(target_os = "linux")]
        if let Some(volume) = state.volume.filter(|v| v.is_finite()) {
            let clamped = volume.clamp(0.0, 1.0);
            let changed = last_volume
                .map(|prev| (prev - clamped).abs() > 1e-4)
                .unwrap_or(true);
            if changed && controls.set_volume(clamped).is_ok() {
                last_volume = Some(clamped);
            }
        }
    }

    let _ = controls.set_playback(MediaPlayback::Stopped);
}

#[cfg(target_os = "windows")]
fn extract_hwnd(window: &WebviewWindow) -> Option<*mut std::ffi::c_void> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut std::ffi::c_void),
        _ => None,
    }
}

fn handle_os_event(app: &AppHandle, event: MediaControlEvent) {
    match event {
        MediaControlEvent::Raise => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
        MediaControlEvent::Quit => {
            app.exit(0);
        }
        other => {
            if let Some(cmd) = map_event(other) {
                let _ = app.emit_to("main", MEDIA_EVENT_NAME, cmd);
            }
        }
    }
}

fn map_event(event: MediaControlEvent) -> Option<MediaCommand> {
    match event {
        MediaControlEvent::Play => Some(MediaCommand::Play),
        MediaControlEvent::Pause => Some(MediaCommand::Pause),
        MediaControlEvent::Toggle => Some(MediaCommand::Toggle),
        MediaControlEvent::Next => Some(MediaCommand::Next),
        MediaControlEvent::Previous => Some(MediaCommand::Prev),
        MediaControlEvent::Stop => Some(MediaCommand::Stop),
        MediaControlEvent::SetPosition(MediaPosition(dur)) => Some(MediaCommand::Seek {
            position_sec: dur.as_secs_f64(),
        }),
        MediaControlEvent::SeekBy(dir, dur) => {
            let delta = dur.as_secs_f64();
            let signed = match dir {
                SeekDirection::Forward => delta,
                SeekDirection::Backward => -delta,
            };
            Some(MediaCommand::SeekBy { delta_sec: signed })
        }
        MediaControlEvent::Seek(dir) => {
            let signed = match dir {
                SeekDirection::Forward => DEFAULT_SEEK_STEP_SECS,
                SeekDirection::Backward => -DEFAULT_SEEK_STEP_SECS,
            };
            Some(MediaCommand::SeekBy { delta_sec: signed })
        }
        MediaControlEvent::SetVolume(vol) if vol.is_finite() => Some(MediaCommand::SetVolume {
            volume: vol.clamp(0.0, 1.0),
        }),
        MediaControlEvent::SetShuffle(enabled) => Some(MediaCommand::SetShuffle { enabled }),
        _ => None,
    }
}

fn clean_text(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn sanitize_duration(seconds: f64) -> Option<Duration> {
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(seconds).ok()
}

fn sanitize_cover_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    match parsed.scheme() {
        "http" | "https" => Some(parsed.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_transport_and_seek_events() {
        assert_eq!(map_event(MediaControlEvent::Play), Some(MediaCommand::Play));
        assert_eq!(
            map_event(MediaControlEvent::Pause),
            Some(MediaCommand::Pause)
        );
        assert_eq!(
            map_event(MediaControlEvent::Toggle),
            Some(MediaCommand::Toggle)
        );
        assert_eq!(map_event(MediaControlEvent::Next), Some(MediaCommand::Next));
        assert_eq!(
            map_event(MediaControlEvent::Previous),
            Some(MediaCommand::Prev)
        );
        assert_eq!(map_event(MediaControlEvent::Stop), Some(MediaCommand::Stop));
        assert_eq!(
            map_event(MediaControlEvent::SetPosition(MediaPosition(
                Duration::from_secs(42)
            ))),
            Some(MediaCommand::Seek { position_sec: 42.0 })
        );
        assert_eq!(
            map_event(MediaControlEvent::SeekBy(
                SeekDirection::Backward,
                Duration::from_secs(15)
            )),
            Some(MediaCommand::SeekBy { delta_sec: -15.0 })
        );
        assert_eq!(
            map_event(MediaControlEvent::Seek(SeekDirection::Forward)),
            Some(MediaCommand::SeekBy {
                delta_sec: DEFAULT_SEEK_STEP_SECS
            })
        );
        assert_eq!(
            map_event(MediaControlEvent::SetVolume(1.5)),
            Some(MediaCommand::SetVolume { volume: 1.0 })
        );
        assert_eq!(map_event(MediaControlEvent::SetVolume(f64::NAN)), None);
        assert_eq!(
            map_event(MediaControlEvent::SetShuffle(true)),
            Some(MediaCommand::SetShuffle { enabled: true })
        );
    }

    #[test]
    fn sanitizes_cover_urls_and_durations() {
        assert_eq!(
            sanitize_cover_url("http://192.168.1.10:4320/media/art/abc.jpg"),
            Some("http://192.168.1.10:4320/media/art/abc.jpg".to_owned())
        );
        assert_eq!(
            sanitize_cover_url("https://music.example.com/art.png"),
            Some("https://music.example.com/art.png".to_owned())
        );
        assert_eq!(sanitize_cover_url("file:///etc/passwd"), None);
        assert_eq!(sanitize_cover_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_cover_url("   "), None);

        assert_eq!(
            sanitize_duration(123.5),
            Some(Duration::from_secs_f64(123.5))
        );
        assert_eq!(sanitize_duration(0.0), Some(Duration::ZERO));
        assert_eq!(sanitize_duration(-1.0), None);
        assert_eq!(sanitize_duration(f64::NAN), None);
        assert_eq!(sanitize_duration(f64::INFINITY), None);
    }
}
