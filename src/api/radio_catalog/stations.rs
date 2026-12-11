use axum::http::StatusCode;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use url::{Host, Url};

use crate::library::{SOURCE_RADIO, SOURCE_TYPE_REMOTE, Track};
use crate::queue::{HLS_MIME, QueueError, check_endpoint_mime, normalize_mime};
use crate::upnp::RendererInfo;

use super::{ApiError, ApiResult, RadioCatalog, catalog_error};

impl RadioCatalog {
    pub(in crate::api) async fn resolve_station(
        &self,
        station_id: &str,
        renderer: &RendererInfo,
    ) -> ApiResult<Track> {
        let station_id = station_id.trim();
        if station_id.is_empty() {
            return Err(ApiError::bad_request("source.stationId is required"));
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
            .ok_or_else(|| {
                ApiError::not_found("RADIO_STATION_NOT_FOUND", "radio station not found")
            })?;
        let use_stream_metadata = catalog["schema_version"].as_u64() == Some(2);
        station_track(station, station_id, renderer, use_stream_metadata)
    }
}

fn station_track(
    station: &Value,
    id: &str,
    renderer: &RendererInfo,
    use_stream_metadata: bool,
) -> ApiResult<Track> {
    let entries = if use_stream_metadata {
        &station["streams"]
    } else {
        &station["urls"]
    };
    let codec = station["radiobrowser"]["codec"]
        .as_str()
        .unwrap_or_default();
    let mut has_url = false;
    let mut has_supported_stream = false;
    let (url, mime) = entries
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let raw = if use_stream_metadata {
                entry["url"].as_str()
            } else {
                entry.as_str()
            }?;
            has_url |= !raw.trim().is_empty();
            let url = public_http_url(raw)?;
            let (mime, rank) = if use_stream_metadata {
                catalog_stream_format(entry)?
            } else {
                stream_format(&url, codec)?
            };
            has_supported_stream = true;
            check_endpoint_mime(renderer, mime).ok()?;
            // Among compatible streams, prefer direct audio even over HTTP. Within
            // a delivery type, favor TLS, then common codecs, then catalog order.
            let score = (rank == HLS, url.scheme() != "https", rank);
            Some((score, url, mime))
        })
        .min_by_key(|(score, _, _)| *score)
        .map(|(_, url, mime)| (url, mime))
        .ok_or_else(|| {
            if has_supported_stream {
                return QueueError::CapabilityUnsupported(format!(
                    "radio station {id:?} has no compatible stream for player endpoint {:?}",
                    renderer.name
                ))
                .into();
            }
            let (code, message) = if has_url {
                (
                    "RADIO_STATION_UNSUPPORTED_STREAM",
                    "radio station has no supported public HTTP(S) stream",
                )
            } else {
                ("RADIO_STATION_NO_STREAM", "radio station has no stream URL")
            };
            ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, code, message, false)
        })?;

    let artwork_url = station["artwork"]
        .as_str()
        .and_then(public_http_url)
        .map(String::from)
        .unwrap_or_default();
    Ok(Track {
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
        mime: mime.into(),
        radio_stream_url: url.into(),
        available: true,
        ..Default::default()
    })
}

const HLS: u8 = 5;

// V2 format is specific to this URL; never infer from the path or station-wide codec.
fn catalog_stream_format(stream: &Value) -> Option<(&'static str, u8)> {
    let format = stream["format"].as_str()?;
    if !matches!(format, "audio" | "hls") {
        return None;
    }
    let mime = normalize_mime(stream["content_type"].as_str()?);
    Some(match (format, mime.as_str()) {
        ("audio", "audio/mpeg") => ("audio/mpeg", 0),
        ("audio", "audio/aac") => ("audio/aac", 1),
        ("audio", "audio/mp4" | "audio/x-m4a") => ("audio/mp4", 1),
        ("audio", "audio/flac" | "audio/x-flac") => ("audio/flac", 2),
        ("audio", "audio/ogg") => ("audio/ogg", 3),
        ("audio", "audio/wav") => ("audio/wav", 3),
        ("hls", HLS_MIME) => (HLS_MIME, HLS),
        _ => return None,
    })
}

fn stream_format(url: &Url, codec: &str) -> Option<(&'static str, u8)> {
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
    Some(match suffix {
        "pls" | "m3u" | "asx" | "xspf" | "mpd" | "wma" | "wmv" | "mp4" => return None,
        "m3u8" => (HLS_MIME, HLS),
        "mp3" | "mpeg" => ("audio/mpeg", 0),
        "aac" | "aacp" => ("audio/aac", 1),
        "m4a" => ("audio/mp4", 1),
        "flac" => ("audio/flac", 2),
        "ogg" | "oga" | "opus" => ("audio/ogg", 3),
        "wav" => ("audio/wav", 3),
        _ => match codec.trim().to_ascii_uppercase().as_str() {
            "MP3" | "MPEG" => ("audio/mpeg", 0),
            "AAC" | "AAC+" | "AACP" => ("audio/aac", 1),
            "FLAC" => ("audio/flac", 2),
            "OGG" | "VORBIS" | "OPUS" => ("audio/ogg", 3),
            "WAV" => ("audio/wav", 3),
            "HLS" => (HLS_MIME, HLS),
            // Many Icecast/Shoutcast mounts have neither an extension nor a codec hint.
            "" | "UNKNOWN" => ("audio/mpeg", 4),
            _ => return None,
        },
    })
}

/// Check catalog URLs syntactically only. The renderer is the HTTP client;
/// Tacet neither resolves station hostnames nor follows station redirects.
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

    fn v1_track(station: &Value, id: &str) -> ApiResult<Track> {
        station_track(station, id, &RendererInfo::default(), false)
    }

    #[test]
    fn ranks_direct_streams_then_tls_and_codec() {
        let station = json!({
            "name": "Test FM", "genre": "Jazz", "artwork": "https://cdn.example.org/logo.png",
            "urls": [
                "https://cdn.example.org/live.m3u8",
                "https://cdn.example.org/listen.%70LS?token=1",
                "https://cdn.example.org/listen.m3u",
                "http://cdn.example.org/live.mp3",
                "https://cdn.example.org/live.aac",
                "https://cdn.example.org/live.mp3?token=2",
                "https://cdn.example.org/backup.mp3"
            ],
            "radiobrowser": { "codec": "AAC" }
        });
        let track = v1_track(&station, "test-fm").unwrap();
        assert_eq!(track.id, "radio:test-fm");
        assert_eq!(track.title, "Test FM");
        assert_eq!(track.genre, "Jazz");
        assert_eq!(track.artwork_url, "https://cdn.example.org/logo.png");
        assert_eq!(
            track.radio_stream_url,
            "https://cdn.example.org/live.mp3?token=2"
        );
        assert_eq!(track.mime, "audio/mpeg");
        assert!(track.is_live());
        assert_eq!(track.duration_sec, 0);
        assert!(!serde_json::to_string(&track).unwrap().contains("live.mp3"));
    }

    #[test]
    fn prefers_direct_http_over_hls_but_accepts_hls_alone() {
        let mut station = json!({
            "urls": ["https://radio.example.org/index.m3u8", "http://radio.example.org/mount"],
            "radiobrowser": { "codec": "AAC+" }
        });
        let track = v1_track(&station, "fm").unwrap();
        assert_eq!(track.mime, "audio/aac");
        assert_eq!(track.radio_stream_url, "http://radio.example.org/mount");
        station["urls"].as_array_mut().unwrap().pop();
        assert_eq!(
            v1_track(&station, "fm").unwrap().mime,
            "application/vnd.apple.mpegurl"
        );
    }

    #[test]
    fn v1_infers_formats_before_selecting_a_compatible_alternate() {
        let station = json!({
            "urls": ["https://radio.example.org/live.mp3", "https://radio.example.org/mount"],
            "radiobrowser": { "codec": "AAC+" }
        });
        let renderer = RendererInfo {
            kind: "player".into(),
            sink_protocols: vec!["audio/aac".into()],
            ..Default::default()
        };
        let track = station_track(&station, "fm", &renderer, false).unwrap();
        assert_eq!(track.radio_stream_url, "https://radio.example.org/mount");
        assert_eq!(track.mime, "audio/aac");
    }

    #[test]
    fn v2_normalizes_direct_content_types() {
        for (raw, mime) in [
            ("audio/aacp", "audio/aac"),
            ("application/ogg", "audio/ogg"),
            ("audio/mp3", "audio/mpeg"),
            ("audio/mpeg; charset=UTF-8", "audio/mpeg"),
        ] {
            let stream = json!({"format": "audio", "content_type": raw});
            assert_eq!(catalog_stream_format(&stream).unwrap().0, mime);
        }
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
            let err = v1_track(&json!({"urls": urls}), "fm").unwrap_err();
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
