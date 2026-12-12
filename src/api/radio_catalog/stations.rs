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
    pub(super) bitrate_kbps: Option<u32>,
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
        parse_station(
            station,
            station_id,
            catalog["schema_version"].as_u64().unwrap_or(1),
        )
    }
}

fn parse_station(station: &Value, id: &str, version: u64) -> ApiResult<Station> {
    let entries = if version >= 2 {
        &station["streams"]
    } else {
        &station["urls"]
    };
    let codec = station["radiobrowser"]["codec"]
        .as_str()
        .unwrap_or_default();
    let mut has_url = false;
    let mut ranked = Vec::new();
    for entry in entries.as_array().into_iter().flatten() {
        let raw = if version >= 2 {
            entry["url"].as_str()
        } else {
            entry.as_str()
        };
        let Some(raw) = raw else { continue };
        has_url |= !raw.trim().is_empty();
        let Some(url) = public_http_url(raw) else {
            continue;
        };
        let format = if version >= 2 {
            catalog_stream_format(entry, codec)
        } else {
            legacy_stream_format(&url, codec)
        };
        let Some((kind, mime)) = format else { continue };
        if version == 3 && kind == RadioRelayKind::Hls {
            hls_candidates(&mut ranked, url, entry);
        } else {
            let facts = if version == 3 && kind == RadioRelayKind::Audio {
                entry
            } else {
                &Value::Null
            };
            if facts["codec"].is_null() || direct_codec_matches(mime, facts["codec"].as_str()) {
                ranked.push(ranked_candidate(url, kind, mime, facts));
            }
        }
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

type Ranked = ((std::cmp::Reverse<u32>, u8, bool, u8), Candidate);

fn direct_codec_matches(mime: &str, codec: Option<&str>) -> bool {
    matches!(
        (mime, codec),
        ("audio/aac" | "audio/mp4", Some("aac"))
            | ("audio/mpeg", Some("mp1" | "mp2" | "mp3"))
            | ("audio/mp4", Some("alac"))
            | ("audio/flac" | "audio/ogg", Some("flac"))
            | ("audio/ogg", Some("opus" | "vorbis" | "speex"))
            | (
                "audio/wav",
                Some(
                    "pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_u8" | "pcm_f32le" | "pcm_f64le"
                )
            )
    )
}

fn ranked_candidate(url: Url, kind: RadioRelayKind, mime: &'static str, facts: &Value) -> Ranked {
    let codec = facts["codec"].as_str();
    let credible_source = match facts["bitrate_source"].as_str() {
        Some("measured") => true,
        Some("icy-br" | "stream-header") => kind == RadioRelayKind::Audio,
        _ => false,
    };
    // Match the producer's bounded audio bitrate, never HLS delivery bandwidth.
    let bitrate_kbps = facts["bitrate"]
        .as_u64()
        .filter(|b| codec.is_some() && credible_source && (1..=2000).contains(b))
        .map(|b| b as u32);
    // Coarse, codec-neutral tiers avoid guessing an exact perceptual equivalence.
    // Fixed boundaries (rather than pairwise tolerances) keep ordering transitive.
    let quality =
        if matches!(codec, Some("flac" | "alac")) || (mime == "audio/wav" && codec.is_some()) {
            u32::MAX
        } else {
            bitrate_kbps.map_or(0, |b| 1 + (b + 16) / 32)
        };
    let delivery = match kind {
        RadioRelayKind::Audio => 0,
        RadioRelayKind::Playlist => 1,
        RadioRelayKind::Hls => 2,
    };
    let score = (
        std::cmp::Reverse(quality),
        delivery,
        url.scheme() != "https",
        if quality == 0 { mime_rank(mime) } else { 0 },
    );
    (
        score,
        Candidate {
            url,
            kind,
            mime,
            bitrate_kbps,
        },
    )
}

// A child URL skips the master's runtime CODECS / audio group checks. Require
// a sample from that child and reject conflicting manifest declarations.
fn supported_aac_declaration(facts: &Value) -> bool {
    matches!(
        facts["codecs"].as_str(),
        Some("mp4a.40.2" | "mp4a.40.5" | "mp4a.40.29")
    )
}

fn sampled_aac(facts: &Value) -> bool {
    if facts["codec"] != "aac" {
        return false;
    }
    let declaration = match facts["profile"].as_str() {
        Some("AAC-LC" | "LC") => "mp4a.40.2",
        Some("HE-AAC") => "mp4a.40.5",
        Some("HE-AACv2") => "mp4a.40.29",
        _ => return facts["profile"].is_null() && supported_aac_declaration(facts),
    };
    facts["codecs"].is_null() || facts["codecs"] == declaration
}

fn unprobed_hls(facts: &Value) -> bool {
    facts["codec"].is_null()
        && facts["profile"].is_null()
        && (facts["codecs"].is_null() || supported_aac_declaration(facts))
}

fn hls_candidates(ranked: &mut Vec<Ranked>, url: Url, entry: &Value) {
    let kind = RadioRelayKind::Hls;
    if let Some(children) = entry["renditions"].as_array().filter(|r| !r.is_empty()) {
        // The relay itself can validate an unprobed single-variant master,
        // including attributes not recorded by the catalog (e.g. AUDIO groups).
        let legacy_master = matches!(children.as_slice(), [only] if unprobed_hls(only)
            && only["url"].as_str().and_then(public_http_url).is_some());
        if !legacy_master {
            for child in children.iter().filter(|r| sampled_aac(r)) {
                if let Some(child_url) = child["url"].as_str().and_then(public_http_url) {
                    ranked.push(ranked_candidate(child_url, kind, "audio/aac", child));
                }
            }
            // A single-variant master can refresh a signed child URI if the one
            // captured by the catalog has expired. The relay checks it anew.
            if matches!(children.as_slice(), [child] if sampled_aac(child)
                && child["url"].as_str().and_then(public_http_url).is_some())
            {
                ranked.push(ranked_candidate(url, kind, "audio/aac", &Value::Null));
            }
            return;
        }
    } else if !entry["renditions"].is_null() && !entry["renditions"].is_array() {
        return;
    }
    if sampled_aac(entry) || unprobed_hls(entry) {
        ranked.push(ranked_candidate(url, kind, "audio/aac", entry));
    }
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
    fn ranks_actual_fip_rendition_above_mp3_but_below_near_equal_direct_aac() {
        let station = json!({"streams": [
            {"format":"audio", "url":"https://radio.example.org/mp3", "content_type":"audio/mpeg",
             "codec":"mp3", "bitrate":128, "bitrate_source":"icy-br"},
            {"format":"hls", "url":"https://radio.example.org/master", "renditions":[
                {"url":"https://radio.example.org/hi?token=1", "codecs":"mp4a.40.2",
                 "codec":"aac", "profile":"AAC-LC", "bitrate":195, "bitrate_source":"measured"}]},
            {"format":"audio", "url":"http://radio.example.org/aac", "content_type":"audio/aac",
             "codec":"aac", "bitrate":192, "bitrate_source":"icy-br"}
        ]});
        let station = parse_station(&station, "fip", 3).unwrap();
        let urls: Vec<_> = station.candidates.iter().map(|c| c.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "http://radio.example.org/aac",
                "https://radio.example.org/hi?token=1",
                "https://radio.example.org/mp3",
                "https://radio.example.org/master"
            ]
        );
    }

    #[test]
    fn equally_ranked_sampled_audio_retains_catalog_order_after_https() {
        let station = json!({"streams":[
            {"format":"audio", "url":"http://radio.example.org/http", "content_type":"audio/mpeg", "codec":"mp3", "bitrate":128, "bitrate_source":"icy-br"},
            {"format":"audio", "url":"https://radio.example.org/aac", "content_type":"audio/aac", "codec":"aac", "bitrate":128, "bitrate_source":"measured"},
            {"format":"audio", "url":"https://radio.example.org/mp3", "content_type":"audio/mpeg", "codec":"mp3", "bitrate":128, "bitrate_source":"icy-br"}
        ]});
        let parsed = parse_station(&station, "fm", 3).unwrap();
        let paths: Vec<_> = parsed.candidates.iter().map(|c| c.url.path()).collect();
        assert_eq!(paths, ["/aac", "/mp3", "/http"]);
    }

    #[test]
    fn only_sampled_facts_of_the_correct_version_affect_quality() {
        let station = json!({"radiobrowser":{"codec":"FLAC", "bitrate":1400},"streams":[
            {"format":"audio", "url":"https://radio.example.org/320", "content_type":"audio/mpeg", "bitrate":320, "bitrate_source":"icy-br"},
            {"format":"audio", "url":"https://radio.example.org/bad", "content_type":"audio/aac", "codec":"aac", "bitrate":512, "bitrate_source":"estimated"},
            {"format":"hls", "url":"https://radio.example.org/hls", "codec":"aac", "profile":"AAC-LC", "bitrate":160, "bitrate_source":"measured"},
            {"format":"audio", "url":"http://radio.example.org/flac", "content_type":"audio/flac", "codec":"flac"},
            {"format":"audio", "url":"https://radio.example.org/lies", "content_type":"audio/flac", "codec":"wma"}
        ]});
        let v3 = parse_station(&station, "fm", 3).unwrap();
        let ranked: Vec<_> = v3
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.bitrate_kbps, c.can_encode()))
            .collect();
        assert_eq!(
            ranked,
            [
                ("/flac", None, true),
                ("/hls", Some(160), false),
                ("/320", None, true),
                ("/bad", None, true)
            ]
        );
        let v2 = parse_station(&station, "fm", 2).unwrap();
        assert_eq!(v2.candidates[0].url.path(), "/320");
        assert!(v2.candidates.iter().all(|c| c.bitrate_kbps.is_none()));
    }

    #[test]
    fn retains_bbc_he_aac_media_playlists_and_uses_stream_header_rates() {
        let station = json!({"streams":[
            {"format":"hls", "url":"https://radio.example.org/bbc", "codec":"aac", "profile":"HE-AAC", "bitrate":97, "bitrate_source":"measured"},
            {"format":"audio", "url":"https://radio.example.org/mp3", "content_type":"audio/mpeg", "codec":"mp3", "bitrate":64, "bitrate_source":"stream-header"}
        ]});
        let station = parse_station(&station, "bbc", 3).unwrap();
        let actual: Vec<_> = station
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.bitrate_kbps))
            .collect();
        assert_eq!(actual, [("/bbc", Some(97)), ("/mp3", Some(64))]);
    }

    #[test]
    fn ignores_invalid_rates_and_delivery_bandwidth() {
        let mut facts = json!({"format":"hls", "url":"https://radio.example.org/320", "codec":"aac", "profile":"AAC-LC", "bandwidth_kbps":320});
        for (rate, source) in [
            (json!(0), "measured"),
            (json!(-1), "measured"),
            (json!(2001), "measured"),
            (json!(192), "icy-br"),
            (json!("192"), "measured"),
            (Value::Null, "measured"),
        ] {
            facts["bitrate"] = rate;
            facts["bitrate_source"] = json!(source);
            let station = parse_station(&json!({"streams":[facts]}), "fm", 3).unwrap();
            assert_eq!(station.candidates[0].bitrate_kbps, None);
        }
    }

    #[test]
    fn single_sampled_rendition_can_refresh_an_expiring_url_through_its_master() {
        let master = json!({"format":"hls", "url":"https://radio.example.org/master", "renditions":[
            {"url":"https://radio.example.org/child?sid=expired", "codec":"aac", "profile":"AAC-LC", "bitrate":195, "bitrate_source":"measured"}
        ]});
        let station = parse_station(&json!({"streams":[master]}), "fm", 3).unwrap();
        let paths: Vec<_> = station
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.bitrate_kbps))
            .collect();
        assert_eq!(paths, [("/child", Some(195)), ("/master", None)]);
    }

    #[test]
    fn incompatible_or_unsafe_hls_children_never_fall_back_to_master() {
        let url = "https://radio.example.org/child";
        for rendition in [
            json!({"url":url, "codec":"aac", "profile":"HE-AAC", "codecs":"mp4a.40.2"}),
            json!({"url":url, "codec":"aac", "profile":"AAC-LC", "codecs":"mp4a.40.2,avc1"}),
            json!({"url":url, "codec":"mp3", "codecs":"mp4a.40.2"}),
            json!({"url":"http://localhost/audio", "codec":"aac", "profile":"AAC-LC"}),
        ] {
            let master = json!({"format":"hls", "url":"https://radio.example.org/master", "renditions":[rendition]});
            let err = parse_station(&json!({"streams":[master]}), "fm", 3).unwrap_err();
            assert_eq!(err.code, "RADIO_STATION_UNSUPPORTED_STREAM");
        }
        let station =
            parse_station(&json!({"streams":[{"format":"hls", "url":url}]}), "fm", 3).unwrap();
        assert_eq!(station.candidates[0].kind, RadioRelayKind::Hls);
        assert_eq!(station.candidates[0].bitrate_kbps, None);
    }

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
        let Station { track, candidates } = parse_station(&station, "test-fm", 1).unwrap();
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
        let station = parse_station(&station, "fm", 1).unwrap();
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
            let parsed = parse_station(&station, "fm", 1).unwrap();
            assert_eq!(parsed.candidates.len(), 1);
            assert_eq!(parsed.candidates[0].kind, RadioRelayKind::Audio);
            assert_eq!(parsed.candidates[0].mime, "audio/mpeg");
        }

        station["radiobrowser"]["codec"] = json!("WMA");
        let err = parse_station(&station, "fm", 1).unwrap_err();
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
            let err = parse_station(&json!({"urls": urls}), "fm", 1).unwrap_err();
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
