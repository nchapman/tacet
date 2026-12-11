use axum::http::StatusCode;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use url::{Host, Url};

use crate::library::{SOURCE_RADIO, SOURCE_TYPE_REMOTE, Track};
use crate::media::RadioRelayKind;
use crate::queue::normalize_mime;

use super::{ApiError, ApiResult, RadioCatalog, catalog_error};

pub(super) const MAX_CANDIDATES: usize = 3;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) url: Url,
    pub(super) kind: RadioRelayKind,
    pub(super) mime: &'static str,
}

impl Candidate {
    pub(super) fn can_encode(&self) -> bool {
        self.kind == RadioRelayKind::Audio && self.mime != "audio/wav"
    }
}

#[derive(Debug)]
pub(super) struct Station {
    pub(super) track: Track,
    pub(super) candidates: Vec<Candidate>,
}

impl RadioCatalog {
    pub(super) async fn resolve_station(&self, station_id: &str) -> ApiResult<Station> {
        let station_id = station_id.trim();
        if station_id.is_empty() {
            return Err(ApiError::bad_request("source.stationId is required"));
        }
        let not_found =
            || ApiError::not_found("RADIO_STATION_NOT_FOUND", "radio station not found");
        // Only catalog IDs are accepted, not URLs or paths (including encoded path separators).
        if matches!(station_id, "." | "..") || station_id.contains(['/', '\\']) {
            return Err(not_found());
        }
        let body = self.load().await.map_err(catalog_error)?;
        let catalog: Value =
            serde_json::from_slice(&body).map_err(|_| catalog_error(StatusCode::BAD_GATEWAY))?;
        let station = catalog["stations"]
            .as_array()
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|s| s["id"].as_str() == Some(station_id))
            })
            .ok_or_else(not_found)?;
        let use_stream_metadata = catalog["schema_version"].as_u64() == Some(2);
        parse_station(station, station_id, use_stream_metadata)
    }
}

fn parse_station(station: &Value, id: &str, use_stream_metadata: bool) -> ApiResult<Station> {
    let entries = if use_stream_metadata {
        &station["streams"]
    } else {
        &station["urls"]
    };
    let codec = station["radiobrowser"]["codec"]
        .as_str()
        .unwrap_or_default();
    let mut has_url = false;
    let mut ranked: Vec<(_, Candidate)> = Vec::new();
    for entry in entries.as_array().into_iter().flatten() {
        let raw = if use_stream_metadata {
            entry["url"].as_str()
        } else {
            entry.as_str()
        };
        let Some(raw) = raw else { continue };
        has_url |= !raw.trim().is_empty();
        let Some(url) = public_http_url(raw) else {
            continue;
        };
        let format = if use_stream_metadata {
            catalog_stream_format(entry, codec)
        } else {
            legacy_stream_format(&url, codec)
        };
        let Some((kind, mime)) = format else { continue };
        // Prefer direct audio, then wrappers, then HLS; otherwise TLS, common
        // codecs, and catalog order. Do not cap the list before MIME selection.
        let kind_rank = match kind {
            RadioRelayKind::Audio => 0,
            RadioRelayKind::Playlist => 1,
            RadioRelayKind::Hls => 2,
        };
        let score = (kind_rank, url.scheme() != "https", mime_rank(mime));
        ranked.push((score, Candidate { url, kind, mime }));
    }
    if ranked.is_empty() {
        let (code, message) = if has_url {
            (
                "RADIO_STATION_UNSUPPORTED_STREAM",
                "radio station has no supported public HTTP(S) stream",
            )
        } else {
            ("RADIO_STATION_NO_STREAM", "radio station has no stream URL")
        };
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
            message,
            false,
        ));
    }

    let artwork_url = station["artwork"]
        .as_str()
        .and_then(public_http_url)
        .map(String::from)
        .unwrap_or_default();
    let track = Track {
        id: format!("radio:{id}"),
        source: SOURCE_RADIO.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_RADIO.into(),
        external_id: id.into(),
        title: station["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id)
            .into(),
        album: "Internet Radio".into(),
        genre: station["genre"].as_str().unwrap_or_default().into(),
        artwork_url,
        available: true,
        ..Default::default()
    };
    ranked.sort_by_key(|(score, _)| *score);
    let mut seen = std::collections::HashSet::new();
    let candidates = ranked
        .into_iter()
        .map(|(_, candidate)| candidate)
        .filter(|candidate| seen.insert((candidate.url.clone(), candidate.mime)))
        .collect();
    Ok(Station { track, candidates })
}

pub(super) fn allowed_mime(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "audio/mpeg" => "audio/mpeg",
        "audio/aac" => "audio/aac",
        "audio/mp4" => "audio/mp4",
        "audio/flac" => "audio/flac",
        "audio/ogg" => "audio/ogg",
        "audio/wav" => "audio/wav",
        _ => return None,
    })
}

fn mime_rank(mime: &str) -> u8 {
    match mime {
        "audio/mpeg" => 0,
        "audio/aac" | "audio/mp4" => 1,
        "audio/flac" => 2,
        _ => 3,
    }
}

// V2 direct audio is specific to this URL. Use station-wide hints only for wrappers.
fn catalog_stream_format(stream: &Value, codec: &str) -> Option<(RadioRelayKind, &'static str)> {
    Some(match stream["format"].as_str()? {
        "audio" => (
            RadioRelayKind::Audio,
            allowed_mime(&normalize_mime(stream["content_type"].as_str()?))?,
        ),
        "hls" => (RadioRelayKind::Hls, "audio/aac"),
        "playlist" => (RadioRelayKind::Playlist, codec_mime(codec)?),
        _ => return None,
    })
}

fn codec_mime(codec: &str) -> Option<&'static str> {
    Some(match codec.trim().to_ascii_uppercase().as_str() {
        "MP3" | "MPEG" => "audio/mpeg",
        "AAC" | "AAC+" | "AACP" => "audio/aac",
        "M4A" | "MP4" | "ALAC" => "audio/mp4",
        "FLAC" => "audio/flac",
        "OGG" | "VORBIS" | "OPUS" => "audio/ogg",
        "WAV" => "audio/wav",
        _ => return None,
    })
}

fn legacy_stream_format(url: &Url, codec: &str) -> Option<(RadioRelayKind, &'static str)> {
    let path = percent_decode_str(url.path())
        .decode_utf8_lossy()
        .to_ascii_lowercase();
    let filename = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let filename = filename.split(';').next().unwrap_or_default();
    let suffix = filename.rsplit(['.', '-']).next().unwrap_or_default();
    let mime = match suffix {
        "pls" | "m3u" => return Some((RadioRelayKind::Playlist, codec_mime(codec)?)),
        "m3u8" => return Some((RadioRelayKind::Hls, "audio/aac")),
        "asx" | "xspf" | "mpd" | "wma" | "wmv" => return None,
        "mp3" | "mpeg" => "audio/mpeg",
        "aac" | "aacp" => "audio/aac",
        "m4a" | "mp4" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        _ if codec.trim().eq_ignore_ascii_case("HLS") => {
            return Some((RadioRelayKind::Hls, "audio/aac"));
        }
        _ => {
            let codec = codec.trim();
            if !filename.contains('.')
                && (codec.is_empty() || codec.eq_ignore_ascii_case("UNKNOWN"))
            {
                // Legacy mounts may lack both hints; the relay still checks MIME and bytes.
                "audio/mpeg"
            } else {
                codec_mime(codec)?
            }
        }
    };
    Some((RadioRelayKind::Audio, mime))
}

/// Preliminary URL filter. The relay independently checks DNS, connection targets,
/// redirects, and resources referenced by HLS manifests.
fn public_http_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    let (_, rest) = raw.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || authority.contains('@')
        || raw.contains('\\')
        || raw.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.port() == Some(0) {
        return None;
    }
    match url.host()? {
        Host::Domain(host) => {
            let host = host.trim_end_matches('.');
            if !host.contains('.')
                || [
                    ".localhost",
                    ".local",
                    ".localdomain",
                    ".lan",
                    ".internal",
                    ".home",
                    ".home.arpa",
                ]
                .iter()
                .any(|suffix| host.ends_with(suffix))
                || host == "home.arpa"
            {
                return None;
            }
        }
        Host::Ipv4(ip) => match ip.octets() {
            [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _] => return None,
            _ => {}
        },
        Host::Ipv6(ip) => match ip.segments() {
            // Only global unicast, excluding special-purpose, transition and documentation ranges.
            [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002 | 0x3fff, ..] => return None,
            [0x2000..=0x3fff, ..] => {}
            _ => return None,
        },
    }
    url.set_fragment(None);
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ranks_unique_candidates_without_exposing_upstream_in_track() {
        let station = json!({
            "name": "Test FM", "genre": "Jazz", "artwork": "https://cdn.example.org/logo.png",
            "urls": [
                "https://cdn.example.org/live.m3u8",
                "https://cdn.example.org/listen.%70LS?token=1",
                "https://cdn.example.org/listen.m3u",
                "http://cdn.example.org/live.mp3",
                "https://cdn.example.org/live.aac",
                "https://cdn.example.org/live.mp3?token=2",
                "https://cdn.example.org/live.mp3?token=2#ignored",
                "https://cdn.example.org/backup.mp3"
            ],
            "radiobrowser": { "codec": "AAC" }
        });
        let Station { track, candidates } = parse_station(&station, "test-fm", false).unwrap();
        let urls: Vec<_> = candidates.iter().map(|c| c.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://cdn.example.org/live.mp3?token=2",
                "https://cdn.example.org/backup.mp3",
                "https://cdn.example.org/live.aac",
                "http://cdn.example.org/live.mp3",
                "https://cdn.example.org/listen.%70LS?token=1",
                "https://cdn.example.org/listen.m3u",
                "https://cdn.example.org/live.m3u8",
            ]
        );
        assert_eq!(candidates[4].kind, RadioRelayKind::Playlist);
        assert_eq!(candidates[4].mime, "audio/aac");
        assert_eq!(track.id, "radio:test-fm");
        assert_eq!(track.external_id, "test-fm");
        assert_eq!(track.title, "Test FM");
        assert_eq!(track.genre, "Jazz");
        assert_eq!(track.artwork_url, "https://cdn.example.org/logo.png");
        assert!(track.mime.is_empty());
        assert_eq!(track.sample_rate, 0);
        assert_eq!(track.bit_depth, 0);
        assert_eq!(track.channels, 0);
        assert!(track.is_live());
        assert_eq!(track.duration_sec, 0);
        assert!(!serde_json::to_string(&track).unwrap().contains("live.mp3"));
    }

    #[test]
    fn v1_infers_direct_mount_and_hls() {
        let station = json!({
            "urls": ["https://radio.example.org/index.m3u8", "http://radio.example.org/mount"],
            "radiobrowser": { "codec": "AAC+" }
        });
        let station = parse_station(&station, "fm", false).unwrap();
        assert_eq!(
            station.candidates[0].url.as_str(),
            "http://radio.example.org/mount"
        );
        assert_eq!(station.candidates[0].kind, RadioRelayKind::Audio);
        assert_eq!(station.candidates[1].kind, RadioRelayKind::Hls);
        assert!(station.candidates.iter().all(|c| c.mime == "audio/aac"));
    }

    #[test]
    fn v1_defaults_extensionless_mounts_with_no_codec_hint_to_mp3() {
        let mut station = json!({"urls": ["http://radio.example.org:8000/live-stream?token=1"]});
        for metadata in [
            None,
            Some(json!({"codec": ""})),
            Some(json!({"codec": " unknown "})),
        ] {
            if let Some(metadata) = metadata {
                station["radiobrowser"] = metadata;
            }
            let parsed = parse_station(&station, "fm", false).unwrap();
            assert_eq!(parsed.candidates.len(), 1);
            assert_eq!(parsed.candidates[0].kind, RadioRelayKind::Audio);
            assert_eq!(parsed.candidates[0].mime, "audio/mpeg");
        }

        station["radiobrowser"]["codec"] = json!("WMA");
        let err = parse_station(&station, "fm", false).unwrap_err();
        assert_eq!(err.code, "RADIO_STATION_UNSUPPORTED_STREAM");
    }

    #[test]
    fn reports_missing_and_unusable_streams_separately() {
        for (urls, code) in [
            (json!([]), "RADIO_STATION_NO_STREAM"),
            (
                json!([
                    "http://localhost:4320/live.mp3",
                    "https://a.example.org/live.pls/",
                    "https://a.example.org/live.m3u;param=1"
                ]),
                "RADIO_STATION_UNSUPPORTED_STREAM",
            ),
        ] {
            let err = parse_station(&json!({"urls": urls}), "fm", false).unwrap_err();
            assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(err.code, code);
        }
    }

    #[test]
    fn rejects_credentials_non_http_and_local_or_special_use_hosts() {
        for invalid in [
            "ftp://radio.example.org/live.mp3",
            "//radio.example.org/live",
            "https:///radio.example.org/live",
            "https://user:pass@radio.example.org/live",
            "https://@radio.example.org/live",
            "http://localhost./live",
            "http://audio.local/live",
            "http://host.home.arpa/live",
            "http://0/live",
            "http://127.0.0.1/live",
            "http://0x7f000001/live",
            "http://10.0.0.1/live",
            "http://100.64.1.1/live",
            "http://169.254.169.254/live",
            "http://172.31.1.2/live",
            "http://192.168.1.2/live",
            "http://192.0.2.2/live",
            "http://198.18.1.2/live",
            "http://224.1.1.1/live",
            "http://255.255.255.255/live",
            "http://[::1]/live",
            "http://[::ffff:127.0.0.1]/live",
            "http://[fe80::1]/live",
            "http://[fd00::1]/live",
            "http://[2001:db8::1]/live",
            "http://[ff02::1]/live",
        ] {
            assert!(public_http_url(invalid).is_none(), "accepted {invalid}");
        }
        for valid in [
            "https://radio.example.org:8443/live",
            "http://8.8.8.8/live",
            "https://[2606:4700::1]/live",
        ] {
            assert!(public_http_url(valid).is_some(), "rejected {valid}");
        }
    }
}
