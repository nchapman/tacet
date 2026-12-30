use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::library::{PlayContext, Track};
use crate::qobuz::types::FORMAT_FLAC_16_44;
use crate::upnp::RendererInfo;

#[derive(Debug, Error)]
pub enum QueueError {
    #[error("zone not found: {0}")]
    ZoneNotFound(String),
    #[error("invalid index")]
    InvalidIndex,
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("empty queue")]
    EmptyQueue,
    #[error("end of queue")]
    EndOfQueue,
    #[error("capability unsupported: {0}")]
    CapabilityUnsupported(String),
    #[error("playback blocked")]
    PlaybackBlocked,
    #[error("queue applied, but playback failed: {0}")]
    QueueAppliedPlaybackFailed(#[source] Box<QueueError>),
    #[error("renderer error: {0}")]
    Renderer(String),
    #[error("storage error: {0}")]
    Store(String),
}

impl QueueError {
    pub(super) fn playback(error: crate::upnp::UpnpError) -> Self {
        // RemotePlayer normalizes both browser autoplay denial codes to this
        // exact message at the controller boundary.
        if matches!(&error, crate::upnp::UpnpError::Other(msg) if *msg == crate::player::PlayerError::PlaybackBlocked.to_string())
        {
            Self::PlaybackBlocked
        } else {
            Self::Renderer(error.to_string())
        }
    }

    pub(super) fn after_queue_commit(self) -> Self {
        match self {
            Self::PlaybackBlocked => self,
            _ => Self::QueueAppliedPlaybackFailed(Box::new(self)),
        }
    }
}

pub type Result<T> = std::result::Result<T, QueueError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StreamMode {
    #[default]
    Direct,
    Relay,
}

impl StreamMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "direct" => Some(Self::Direct),
            "relay" => Some(Self::Relay),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Relay => "relay",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackState {
    #[default]
    Idle,
    Playing,
    Paused,
    Buffering,
    Stopped,
}

impl PlaybackState {
    pub fn normalize(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "PLAYING" => Self::Playing,
            "PAUSED_PLAYBACK" | "PAUSED_RECORDING" | "PAUSED" => Self::Paused,
            "TRANSITIONING" | "BUFFERING" => Self::Buffering,
            "STOPPED" => Self::Stopped,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "off" => Some(Self::Off),
            "all" => Some(Self::All),
            "one" => Some(Self::One),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::All => "all",
            Self::One => "one",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AudioQuality {
    #[default]
    #[serde(rename = "original")]
    Original,
    #[serde(rename = "opus_96")]
    Opus96,
    #[serde(rename = "opus_128")]
    Opus128,
    #[serde(rename = "opus_160")]
    Opus160,
    #[serde(rename = "opus_256")]
    Opus256,
    #[serde(rename = "wav")]
    Wav,
}

impl AudioQuality {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "original" => Some(Self::Original),
            "opus_96" => Some(Self::Opus96),
            "opus_128" => Some(Self::Opus128),
            "opus_160" => Some(Self::Opus160),
            "opus_256" => Some(Self::Opus256),
            "wav" => Some(Self::Wav),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Opus96 => "opus_96",
            Self::Opus128 => "opus_128",
            Self::Opus160 => "opus_160",
            Self::Opus256 => "opus_256",
            Self::Wav => "wav",
        }
    }

    pub fn lossy_bitrate_kbps(self) -> Option<u32> {
        match self {
            Self::Opus96 => Some(96),
            Self::Opus128 => Some(128),
            Self::Opus160 => Some(160),
            Self::Opus256 => Some(256),
            Self::Original | Self::Wav => None,
        }
    }

    pub fn is_opus(&self) -> bool {
        matches!(
            self,
            Self::Opus96 | Self::Opus128 | Self::Opus160 | Self::Opus256
        )
    }

    pub fn needs_transcode(&self) -> bool {
        self.is_opus() || *self == Self::Wav
    }
}

pub fn renderer_supports_opus(info: &RendererInfo) -> bool {
    if info.sink_protocols.is_empty() {
        return true;
    }
    info.sink_protocols
        .iter()
        .any(|p| p.to_ascii_lowercase().contains("opus"))
}

pub fn renderer_supports_aac(info: &RendererInfo) -> bool {
    if info.sink_protocols.is_empty() {
        return true;
    }
    info.sink_protocols.iter().any(|p| {
        let low = p.to_ascii_lowercase();
        low.contains("audio/aac") || low.contains("audio/mp4")
    })
}

pub fn renderer_supports_dsd(info: &RendererInfo) -> bool {
    if info.kind == "player" {
        return false;
    }
    if info.sink_protocols.is_empty() {
        return true;
    }
    info.sink_protocols.iter().any(|p| {
        let low = p.to_ascii_lowercase();
        low.contains("dsd") || low.contains("dsf")
    })
}

pub fn transcoded_mime(quality: AudioQuality, container: &str) -> &'static str {
    if quality == AudioQuality::Wav {
        return "audio/wav";
    }
    match container {
        "webm" => "audio/webm",
        "mp4" => "audio/mp4",
        "adts" | "aac" => "audio/aac",
        _ => "audio/ogg",
    }
}

/// Pick the Qobuz delivery format for a stream whose effective quality is known, so we
/// never pull hi-res masters we are going to throw away. Returns `None` when the
/// configured max quality should be used (bit-perfect passthrough / WAV transcodes /
/// direct handoff).
///
/// - Lossy transcodes (Opus/AAC) only need CD-quality FLAC: the output is resampled
///   to 48 kHz lossy regardless of the source resolution.
/// - Everything else asks for the best available: Qobuz serves the highest master
///   up to the requested format and gracefully falls back when a track lacks it,
///   which is exactly the recorded resolution (verified live against the API).
pub fn desired_qobuz_format(requested: AudioQuality) -> Option<i32> {
    if requested.is_opus() {
        return Some(FORMAT_FLAC_16_44);
    }
    None
}

fn sink_has_exact_codec(protocols: &[String], container_mime: &str, codec: &str) -> bool {
    let cm = container_mime.trim().to_ascii_lowercase();
    let cd = codec.trim().to_ascii_lowercase();
    let prefix = format!("{cm};");
    protocols.iter().any(|proto| {
        let p = proto.trim().to_ascii_lowercase();
        p.starts_with(&prefix) && p.contains(&cd)
    })
}

pub(crate) const HLS_MIME: &str = "application/vnd.apple.mpegurl";

pub(crate) fn normalize_mime(mime: &str) -> String {
    let mime = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "audio/aacp" | "audio/aac+" | "audio/x-aac" | "audio/x-aacp" | "audio/adts"
        | "audio/x-adts" => "audio/aac".into(),
        "application/ogg" | "audio/x-ogg" => "audio/ogg".into(),
        "audio/mp3" | "audio/x-mp3" | "audio/mpeg3" | "audio/x-mpeg" | "audio/x-mpeg3" => {
            "audio/mpeg".into()
        }
        "audio/x-flac" => "audio/flac".into(),
        "audio/x-m4a" | "audio/m4a" => "audio/mp4".into(),
        "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => "audio/wav".into(),
        "application/mpegurl"
        | "application/x-mpegurl"
        | "audio/mpegurl"
        | "audio/x-mpegurl"
        | "audio/vnd.apple.mpegurl" => HLS_MIME.into(),
        _ => mime,
    }
}

fn protocol_mime(protocol: &str) -> &str {
    // Player protocolInfo can carry MIME parameters (e.g. codecs=opus).
    let mut fields = protocol.splitn(4, ':').skip(2);
    match (fields.next(), fields.next()) {
        (Some(media), Some(_)) => media,
        _ => protocol,
    }
}

pub fn sink_supports_mime(protocols: &[String], mime: &str) -> bool {
    let m = normalize_mime(mime);
    protocols.iter().any(|proto| {
        let p = normalize_mime(protocol_mime(proto));
        p == m || (m == "audio/mp4" && p == "audio/aac")
    })
}

pub(crate) fn check_radio_mime(info: &RendererInfo, mime: &str) -> Result<()> {
    let mime = normalize_mime(mime);
    if mime.starts_with("audio/")
        && (info.sink_protocols.is_empty()
            || info.sink_protocols.iter().any(|protocol| {
                let advertised = normalize_mime(protocol_mime(protocol));
                advertised == mime || matches!(advertised.as_str(), "*" | "*/*" | "audio/*")
            }))
    {
        return Ok(());
    }
    Err(QueueError::CapabilityUnsupported(format!(
        "radio MIME {mime:?} is not supported by zone {:?}",
        info.name
    )))
}

pub(crate) fn radio_lossy_container(
    info: &RendererInfo,
    quality: AudioQuality,
) -> Option<&'static str> {
    quality.lossy_bitrate_kbps()?;
    let container = lossy_container(info)?;
    if check_radio_mime(info, transcoded_mime(quality, container)).is_ok() {
        return Some(container);
    }
    // Song negotiation treats an AAC-only player as MP4-capable. Radio
    // requires an exact output match; offer raw ADTS instead when advertised.
    sink_supports_mime(&info.sink_protocols, "audio/aac").then_some("adts")
}

pub(crate) fn resolve_radio_quality(
    track: &Track,
    info: &RendererInfo,
    requested: AudioQuality,
    available: impl FnOnce(&str) -> bool,
) -> Result<(AudioQuality, &'static str)> {
    if let Some(target) = requested.lossy_bitrate_kbps()
        && normalize_mime(&track.mime) != "audio/wav"
        && track
            .radio_bitrate_kbps
            .is_some_and(|source| source > target)
        && let Some(container) = radio_lossy_container(info, requested)
        && available(container)
    {
        return Ok((requested, container));
    }
    check_radio_mime(info, &track.mime)?;
    Ok((AudioQuality::Original, ""))
}

pub fn check_endpoint_mime(info: &RendererInfo, mime: &str) -> Result<()> {
    if info.kind != "player" || info.sink_protocols.is_empty() {
        return Ok(());
    }
    let m = normalize_mime(mime);
    if m.is_empty() || sink_supports_mime(&info.sink_protocols, &m) {
        return Ok(());
    }
    Err(QueueError::CapabilityUnsupported(format!(
        "player endpoint {:?} does not support {m}",
        info.name
    )))
}

pub fn negotiate_opus_container(info: &RendererInfo) -> &'static str {
    if info.kind == "player" && !info.sink_protocols.is_empty() {
        if sink_has_exact_codec(&info.sink_protocols, "audio/ogg", "opus") {
            return "ogg";
        }
        if sink_has_exact_codec(&info.sink_protocols, "audio/webm", "opus") {
            return "webm";
        }
        if sink_has_exact_codec(&info.sink_protocols, "audio/mp4", "opus") {
            return "mp4";
        }
        if !sink_supports_mime(&info.sink_protocols, "audio/ogg") {
            if sink_supports_mime(&info.sink_protocols, "audio/webm") {
                return "webm";
            }
            if sink_supports_mime(&info.sink_protocols, "audio/mp4") {
                return "mp4";
            }
        }
    }
    if !renderer_supports_opus(info) {
        return "adts";
    }
    "ogg"
}

fn lossy_container(info: &RendererInfo) -> Option<&'static str> {
    let container = negotiate_opus_container(info);
    (container != "adts" || renderer_supports_aac(info)).then_some(container)
}

pub fn is_dsd_track(track: &Track) -> bool {
    let low_mime = track.mime.to_ascii_lowercase();
    (track.bit_depth == 1 && track.sample_rate >= 2_000_000)
        || track.ext.eq_ignore_ascii_case(".dsf")
        || track.ext.eq_ignore_ascii_case(".dff")
        || low_mime.contains("dsf")
        || low_mime.contains("dsd")
}

pub fn resolve_track_quality(
    requested: AudioQuality,
    track: &Track,
    info: &RendererInfo,
    transcoder_available: bool,
) -> (AudioQuality, &'static str) {
    if is_dsd_track(track) && !renderer_supports_dsd(info) && transcoder_available {
        return (AudioQuality::Wav, "wav");
    }
    if requested.is_opus()
        && transcoder_available
        && let Some(container) = lossy_container(info)
    {
        return (requested, container);
    }
    if requested == AudioQuality::Wav && transcoder_available {
        return (AudioQuality::Wav, "wav");
    }
    (AudioQuality::Original, "")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub item_id: String,
    pub track: Track,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_context: Option<PlayContext>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneSnapshot {
    pub zone_id: String,
    pub renderer: RendererInfo,
    pub revision: u64,
    pub state: PlaybackState,
    pub position_sec: i32,
    pub position_updated_at: DateTime<Utc>,
    pub duration_sec: i32,
    pub volume: i32,
    pub muted: bool,
    pub queue: Vec<Item>,
    pub current_index: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub current_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_track: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_stream_trace: Option<String>,
    pub audio_quality: AudioQuality,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_quality: Option<AudioQuality>,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub gapless_armed: bool,
    pub events_active: bool,
    /// Stable device identity — the key for `PATCH /api/v2/devices/{id}`. Survives
    /// zone-projection swaps so per-device settings stay attached to the device.
    pub device_identity: String,
    /// Effective icon key (fixed picker set): override or kind/vendor-derived.
    pub icon: String,
    /// Raw user-set name override (None = none). The effective/re-derived name lives
    /// on `renderer.name`; exposing the raw override lets a management UI distinguish
    /// "no override" from an override equal to the derived name, and avoid pinning a
    /// derived value as a permanent override on an unrelated save.
    pub name_override: Option<String>,
    /// Raw user-set icon override (None = none); effective icon is `icon`.
    pub icon_override: Option<String>,
    /// Whether control of this device is restricted to its host machine.
    pub private: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackEvent {
    pub zone_id: String,
    pub revision: u64,
    pub state: PlaybackState,
    pub position_sec: i32,
    pub position_updated_at: DateTime<Utc>,
    pub server_time: DateTime<Utc>,
    pub duration_sec: i32,
    pub current_index: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub current_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_track: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_stream_trace: Option<String>,
    pub audio_quality: AudioQuality,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_quality: Option<AudioQuality>,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub gapless_armed: bool,
    pub events_active: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeEvent {
    pub zone_id: String,
    pub revision: u64,
    pub volume: i32,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemsEvent {
    pub zone_id: String,
    pub revision: u64,
    pub current_index: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub current_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_track: Option<Track>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneErrorPayload {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneErrorEvent {
    pub id: String,
    pub zone_id: String,
    pub error: ZoneErrorPayload,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: u64,
    pub event_type: String,
    pub zone_id: String,
    pub data: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_quality_normalizes_input_aliases_before_passthrough_or_encoding() {
        let zone = RendererInfo {
            sink_protocols: vec!["audio/mpeg".into(), "audio/aac".into(), "audio/wav".into()],
            ..Default::default()
        };
        assert!(check_radio_mime(&zone, "Audio/MP3; charset=UTF-8").is_ok());
        let track = Track {
            mime: "audio/x-wav; rate=44100".into(),
            radio_bitrate_kbps: Some(320),
            ..Default::default()
        };
        assert_eq!(
            resolve_radio_quality(&track, &zone, AudioQuality::Opus96, |_| true).unwrap(),
            (AudioQuality::Original, "")
        );
    }

    #[test]
    fn radio_quality_requires_strict_bitrate_and_exact_output_mime() {
        use AudioQuality::{Opus128, Original, Wav};

        let aac_zone = RendererInfo {
            kind: "upnp".into(),
            sink_protocols: vec![
                "http-get:*:audio/mpeg:*".into(),
                "http-get:*:audio/aac:*".into(),
            ],
            ..Default::default()
        };
        for (bitrate, requested, available, expected) in [
            (None, Opus128, true, (Original, "")),
            (Some(96), Opus128, true, (Original, "")),
            (Some(128), Opus128, true, (Original, "")),
            (Some(129), Opus128, true, (Opus128, "adts")),
            (Some(129), Opus128, false, (Original, "")),
            (Some(129), Original, true, (Original, "")),
            (Some(129), Wav, true, (Original, "")),
        ] {
            let track = Track {
                mime: "audio/mpeg".into(),
                radio_bitrate_kbps: bitrate,
                ..Default::default()
            };
            assert_eq!(
                resolve_radio_quality(&track, &aac_zone, requested, |_| available).unwrap(),
                expected
            );
        }

        let source = Track {
            mime: "audio/mpeg".into(),
            radio_bitrate_kbps: Some(320),
            ..Default::default()
        };
        let mp4_only = RendererInfo {
            sink_protocols: vec!["http-get:*:audio/mp4:*".into()],
            ..aac_zone.clone()
        };
        // Song negotiation picks ADTS for this renderer, but MP4 support is not ADTS support.
        assert_eq!(negotiate_opus_container(&mp4_only), "adts");
        assert!(resolve_radio_quality(&source, &mp4_only, Opus128, |_| true).is_err());
        let webm_player = RendererInfo {
            kind: "player".into(),
            sink_protocols: vec!["audio/webm; codecs=opus".into()],
            ..Default::default()
        };
        assert_eq!(
            resolve_radio_quality(&source, &webm_player, Opus128, |_| true).unwrap(),
            (Opus128, "webm")
        );
        assert_eq!(
            resolve_radio_quality(
                &Track {
                    mime: "audio/wav".into(),
                    ..source
                },
                &RendererInfo::default(),
                Opus128,
                |_| true
            )
            .unwrap(),
            (Original, "")
        );
    }

    #[test]
    fn lossy_transcodes_request_cd_quality_qobuz_format() {
        // Opus output is resampled to 48 kHz lossy regardless of source resolution,
        // so hi-res Qobuz masters are wasted bandwidth.
        assert_eq!(
            desired_qobuz_format(AudioQuality::Opus256),
            Some(FORMAT_FLAC_16_44)
        );
        assert_eq!(
            desired_qobuz_format(AudioQuality::Opus96),
            Some(FORMAT_FLAC_16_44)
        );
    }

    #[test]
    fn wav_transcode_requests_best_available() {
        // Qobuz serves the highest master a track has (gracefully falling back
        // when a format is unavailable), so WAV transcodes just ask for best.
        assert_eq!(desired_qobuz_format(AudioQuality::Wav), None);
    }

    #[test]
    fn passthrough_uses_configured_max_quality() {
        assert_eq!(desired_qobuz_format(AudioQuality::Original), None);
    }
}
