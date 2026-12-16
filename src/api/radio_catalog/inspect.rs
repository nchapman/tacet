use std::io;
use std::time::Duration;

use axum::http::StatusCode;
use tokio::time::timeout;

use super::browser::Entry;
use super::stations::{Candidate, public_http_url};
use super::streams::OpenedFacts;
use super::{
    ApiError, ApiResult, AudioQuality, RadioCatalog, RendererInfo, directory, radio_start_timeout,
};
use crate::library::{SOURCE_RADIO, SOURCE_TYPE_REMOTE, Track};
use crate::media::{RadioInspection, RadioRelayKind};

impl RadioCatalog {
    async fn inspect_url(&self, url: &str) -> io::Result<RadioInspection> {
        #[cfg(test)]
        if let Some(inspect) = self.test_inspect {
            return inspect(url);
        }
        crate::media::inspect_radio(url).await
    }

    pub(super) async fn queue_directory(
        &self,
        id: &str,
        uuid: &str,
        renderer: &RendererInfo,
        quality: AudioQuality,
    ) -> ApiResult<Track> {
        let entry = self.directory_entry(uuid).await?;
        let track = directory_track(id, &entry)?;
        let mut failure = None;
        // Radio Browser's resolved address may be stale or signed. The original
        // station link is an independent fallback, not an instruction to redirect.
        for url in entry
            .urls
            .iter()
            .filter_map(|raw| public_http_url(raw))
            .take(2)
        {
            let probe = timeout(Duration::from_secs(5), self.inspect_url(url.as_str())).await;
            let source = match probe {
                Ok(Ok(source)) => source,
                Ok(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "RADIO_RELAY_BUSY",
                        "radio inspection is busy; try again shortly",
                        true,
                    ));
                }
                Ok(Err(e)) => {
                    tracing::debug!(station_id=id, kind=?e.kind(), "radio inspection failed");
                    if e.kind() == io::ErrorKind::TimedOut {
                        failure = Some(radio_start_timeout());
                    }
                    continue;
                }
                Err(_) => {
                    failure = Some(radio_start_timeout());
                    continue;
                }
            };
            let candidate = Candidate {
                url,
                kind: source.kind,
                mime: source.mime,
                facts: inspected_facts(source),
            };
            // Keep verified ICY evidence even at Original quality: a later
            // transfer can require encoding on a different renderer.
            let mut inspected = track.clone();
            inspected.radio_bitrate_kbps = candidate.facts.bitrate_kbps;
            match self
                .select_track(
                    inspected,
                    std::slice::from_ref(&candidate),
                    renderer,
                    quality,
                )
                .await
            {
                Ok(track) => {
                    self.directory.bind(id, candidate).await;
                    return Ok(track);
                }
                Err(error) => failure = Some(error),
            }
        }
        Err(failure.unwrap_or_else(|| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "RADIO_STREAM_UNAVAILABLE",
                "could not verify a playable stream for this station",
                true,
            )
        }))
    }
}

fn directory_track(id: &str, entry: &Entry) -> ApiResult<Track> {
    Ok(Track {
        id: format!("radio:{id}"),
        source: SOURCE_RADIO.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_RADIO.into(),
        external_id: id.into(),
        radio_station_uuid: Some(entry.uuid.clone()),
        radio_directory_entry: Some(directory::encode(entry)?),
        title: entry.name.clone(),
        album: "Internet Radio".into(),
        genre: entry.tags.first().cloned().unwrap_or_default(),
        available: true,
        ..Default::default()
    })
}

fn inspected_facts(source: RadioInspection) -> OpenedFacts {
    let delivery = match source.kind {
        RadioRelayKind::Audio => "direct",
        RadioRelayKind::Hls => "hls",
        RadioRelayKind::Playlist => "playlist",
    };
    // Container types like Ogg and MP4 don't tell us which codec is inside.
    let codec = match source.mime {
        "audio/aac" => Some("aac".to_owned()),
        "audio/flac" => Some("flac".to_owned()),
        _ => None,
    };
    let bitrate_kbps = source
        .bitrate_kbps
        .filter(|_| source.kind == RadioRelayKind::Audio);
    OpenedFacts {
        delivery,
        codec,
        profile: None,
        bitrate_kbps,
        bitrate_source: bitrate_kbps.map(|_| "icy-br"),
        sample_rate: None,
        channels: None,
    }
}
