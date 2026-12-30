pub mod art;
mod qobuz_art;
mod radio_input;
mod radio_relay;
pub mod server;
pub mod transcode;
pub mod transcode_cache;

pub use art::{
    ArtCache, ArtEncoders, accepts_webp, detect_art_encoders, is_art_hash, parse_art_bucket,
};
pub(crate) use radio_input::{RadioInspection, inspect_radio, probe_radio_bitrate};
pub use radio_relay::{RadioRelayKind, radio_hls_available, relay_radio};
pub(crate) use radio_relay::{radio_transcode_available, relay_radio_transcoded};
pub use server::{MediaHandler, is_allowed_remote_art_host, parse_byte_range};
pub use transcode::{
    TranscodeSpec, TranscoderInfo, build_wav_header, detect_transcoder, parse_transcode_spec,
};
pub use transcode_cache::TranscodeCache;

#[cfg(test)]
mod tests;
