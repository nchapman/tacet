use axum::http::StatusCode;
use serde_json::Value;
use url::{Host, Url};

use crate::library::{SOURCE_RADIO, SOURCE_TYPE_REMOTE, Track};
use crate::media::RadioRelayKind;
use crate::queue::normalize_mime;

use super::streams::OpenedFacts;
use super::{ApiError, ApiResult, RadioCatalog, catalog_error};

pub(super) const MAX_CANDIDATES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) url: Url,
    pub(super) kind: RadioRelayKind,
    pub(super) facts: OpenedFacts,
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
        let station_id = station_id.to_owned();
        tokio::task::spawn_blocking(move || {
            let catalog: Value = serde_json::from_slice(&body)
                .map_err(|_| catalog_error(StatusCode::BAD_GATEWAY))?;
            let station = catalog["stations"]
                .as_array()
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|s| s["id"].as_str() == Some(station_id.as_str()))
                })
                .ok_or_else(not_found)?;
            parse_station(station, &station_id)
        })
        .await
        .map_err(|_| catalog_error(StatusCode::BAD_GATEWAY))?
    }
}

pub(super) fn station_uuids(station: &Value) -> impl Iterator<Item = &str> {
    let browser = &station["radiobrowser"];
    std::iter::once(browser)
        .chain(browser.as_array().into_iter().flatten())
        .filter_map(|claim| {
            claim["stationuuid"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

// Library identity, not click attribution. Never let claim order choose a channel.
pub(super) fn station_uuid(station: &Value) -> Option<&str> {
    let canonical = station["id"]
        .as_str()
        .and_then(|id| id.strip_prefix("tacet-"));
    let mut claims = station_uuids(station);
    let first = claims.next()?;
    if Some(first) == canonical {
        return Some(first);
    }
    let mut unique = true;
    for uuid in claims {
        if Some(uuid) == canonical {
            return Some(uuid);
        }
        unique &= uuid == first;
    }
    unique.then_some(first)
}

fn parse_station(station: &Value, id: &str) -> ApiResult<Station> {
    let v4 = station["radiobrowser"].is_array();
    let codec = station["radiobrowser"]["codec"]
        .as_str()
        .unwrap_or_default();
    let mut has_url = false;
    let mut ranked = Vec::new();
    for entry in station["streams"].as_array().into_iter().flatten() {
        let Some(raw) = entry["url"].as_str() else {
            continue;
        };
        has_url |= !raw.trim().is_empty();
        let Some(url) = public_http_url(raw) else {
            continue;
        };
        let Some((kind, mime)) = catalog_stream_format(entry, codec, v4) else {
            continue;
        };
        match kind {
            // V4 deliberately strips transient child URLs. Open the master and
            // let the protected relay select and validate the current variant.
            RadioRelayKind::Hls if v4 => {
                if sampled_aac(entry) {
                    ranked.push(ranked_candidate(url, kind, mime, entry));
                }
            }
            RadioRelayKind::Hls => hls_candidates(&mut ranked, url, entry),
            RadioRelayKind::Playlist => {
                ranked.push(ranked_candidate(url, kind, mime, &Value::Null))
            }
            RadioRelayKind::Audio => {
                if entry["codec"].is_null() || direct_codec_matches(mime, entry["codec"].as_str()) {
                    ranked.push(ranked_candidate(url, kind, mime, entry));
                }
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
        .and_then(|path| {
            if v4 {
                super::release::artwork_name(path)
                    .map(|name| format!("/api/v1/radio/artwork/{name}"))
            } else {
                public_http_url(path).map(String::from)
            }
        })
        .unwrap_or_default();
    let track = Track {
        id: format!("radio:{id}"),
        source: SOURCE_RADIO.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_RADIO.into(),
        external_id: id.into(),
        radio_station_uuid: station_uuid(station).map(str::to_owned),
        title: station["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id)
            .into(),
        album: "Internet Radio".into(),
        genre: station["genre"]
            .as_str()
            .or_else(|| station["genres"][0].as_str())
            .unwrap_or_default()
            .into(),
        artwork_url,
        available: true,
        ..Default::default()
    };
    if !v4 {
        ranked.sort_by_key(|(score, _)| *score);
    }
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
    let facts = opened_facts(kind, facts);
    let codec = facts.codec.as_deref();
    // Coarse, codec-neutral tiers avoid guessing an exact perceptual equivalence.
    // Fixed boundaries (rather than pairwise tolerances) keep ordering transitive.
    let quality =
        if matches!(codec, Some("flac" | "alac")) || (mime == "audio/wav" && codec.is_some()) {
            u32::MAX
        } else {
            facts.bitrate_kbps.map_or(0, |b| 1 + (b + 16) / 32)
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
            facts,
        },
    )
}

// Callers pass only the validated direct source or sampled HLS rendition; a
// playlist or refreshed master has no evidence about the audio behind it.
fn opened_facts(kind: RadioRelayKind, facts: &Value) -> OpenedFacts {
    let codec = facts["codec"].as_str();
    let credible_source = match facts["bitrate_source"].as_str() {
        Some("measured") => Some("measured"),
        Some("icy-br") if kind == RadioRelayKind::Audio => Some("icy-br"),
        _ => None,
    };
    // Match the producer's bounded audio bitrate, never HLS delivery bandwidth.
    let bitrate_kbps = facts["bitrate"]
        .as_u64()
        .filter(|b| codec.is_some() && credible_source.is_some() && (1..=2000).contains(b))
        .map(|b| b as u32);
    OpenedFacts {
        delivery: match kind {
            RadioRelayKind::Audio => "direct",
            RadioRelayKind::Playlist => "playlist",
            RadioRelayKind::Hls => "hls",
        },
        codec: codec.map(str::to_owned),
        profile: facts["profile"]
            .as_str()
            .filter(|profile| {
                codec == Some("aac")
                    && matches!(
                        *profile,
                        "LC" | "AAC-LC"
                            | "HE-AAC"
                            | "HE-AACv2"
                            | "AAC-Main"
                            | "AAC-SSR"
                            | "AAC-LTP"
                    )
            })
            .map(str::to_owned),
        bitrate_kbps,
        bitrate_source: bitrate_kbps.and(credible_source),
        sample_rate: sampled_number(facts, codec, "sample_rate", 768_000),
        channels: sampled_number(facts, codec, "channels", 32),
    }
}

fn sampled_number(facts: &Value, codec: Option<&str>, key: &str, max: u32) -> Option<u32> {
    codec?;
    facts[key]
        .as_u64()
        .filter(|n| (1..=u64::from(max)).contains(n))
        .map(|n| n as u32)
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
        let unprobed_master = matches!(children.as_slice(), [only] if unprobed_hls(only)
            && only["url"].as_str().and_then(public_http_url).is_some());
        if !unprobed_master {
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

// Only legacy playlist wrappers need the station hint; v4 measures the target itself.
fn catalog_stream_format(
    stream: &Value,
    codec: &str,
    v4: bool,
) -> Option<(RadioRelayKind, &'static str)> {
    Some(match stream["format"].as_str()? {
        "audio" => (
            RadioRelayKind::Audio,
            allowed_mime(&normalize_mime(stream["content_type"].as_str()?))?,
        ),
        "hls" => (RadioRelayKind::Hls, "audio/aac"),
        "playlist" if v4 => {
            let mime = allowed_mime(&normalize_mime(stream["target_content_type"].as_str()?))?;
            if stream["target_format"] != "audio"
                || !direct_codec_matches(mime, stream["codec"].as_str())
            {
                return None;
            }
            (RadioRelayKind::Playlist, mime)
        }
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

/// Preliminary URL filter. The relay independently checks DNS, connection targets,
/// redirects, and resources referenced by HLS manifests.
pub(super) fn public_http_url(raw: &str) -> Option<Url> {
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
        let station = parse_station(&station, "fip").unwrap();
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
        let parsed = parse_station(&station, "fm").unwrap();
        let paths: Vec<_> = parsed.candidates.iter().map(|c| c.url.path()).collect();
        assert_eq!(paths, ["/aac", "/mp3", "/http"]);
    }

    #[test]
    fn only_credible_per_stream_facts_affect_quality() {
        let station = json!({"radiobrowser":{"codec":"FLAC", "bitrate":1400},"streams":[
            {"format":"audio", "url":"https://radio.example.org/320", "content_type":"audio/mpeg", "bitrate":320, "bitrate_source":"icy-br"},
            {"format":"audio", "url":"https://radio.example.org/bad", "content_type":"audio/aac", "codec":"aac", "bitrate":512, "bitrate_source":"estimated"},
            {"format":"hls", "url":"https://radio.example.org/hls", "codec":"aac", "profile":"AAC-LC", "bitrate":160, "bitrate_source":"measured"},
            {"format":"audio", "url":"http://radio.example.org/flac", "content_type":"audio/flac", "codec":"flac"},
            {"format":"audio", "url":"https://radio.example.org/lies", "content_type":"audio/flac", "codec":"wma"}
        ]});
        let station = parse_station(&station, "fm").unwrap();
        let ranked: Vec<_> = station
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.facts.bitrate_kbps, c.can_encode()))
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
    }

    #[test]
    fn retains_bbc_he_aac_media_playlists_and_ignores_unknown_bitrate_sources() {
        let station = json!({"streams":[
            {"format":"hls", "url":"https://radio.example.org/bbc", "codec":"aac", "profile":"HE-AAC", "bitrate":97, "bitrate_source":"measured"},
            {"format":"audio", "url":"https://radio.example.org/mp3", "content_type":"audio/mpeg", "codec":"mp3", "bitrate":64, "bitrate_source":"stream-header"}
        ]});
        let station = parse_station(&station, "bbc").unwrap();
        let actual: Vec<_> = station
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.facts.bitrate_kbps))
            .collect();
        assert_eq!(actual, [("/bbc", Some(97)), ("/mp3", None)]);
    }

    #[test]
    fn reports_only_bounded_sampled_facts_for_direct_audio() {
        let mut entry = json!({"format":"audio", "url":"https://radio.example.org/audio",
            "content_type":"audio/aac", "codec":"aac", "profile":"https://upstream.example.org/private",
            "bitrate":128, "bitrate_source":"icy-br", "sample_rate":4294967297u64, "channels":-2});
        let facts = |entry: &Value| {
            let station = parse_station(&json!({"streams":[entry]}), "fm").unwrap();
            serde_json::to_value(&station.candidates[0].facts).unwrap()
        };
        assert_eq!(
            facts(&entry),
            json!({"delivery":"direct", "codec":"aac", "bitrateKbps":128, "bitrateSource":"icy-br"})
        );
        entry["codec"] = Value::Null;
        entry["sample_rate"] = json!(48000);
        entry["channels"] = json!(2);
        assert_eq!(facts(&entry), json!({"delivery":"direct"}));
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
            let station = parse_station(&json!({"streams":[facts]}), "fm").unwrap();
            assert_eq!(station.candidates[0].facts.bitrate_kbps, None);
        }
    }

    #[test]
    fn single_sampled_rendition_can_refresh_an_expiring_url_through_its_master() {
        let master = json!({"format":"hls", "url":"https://radio.example.org/master", "renditions":[
            {"url":"https://radio.example.org/child?sid=expired", "codec":"aac", "profile":"AAC-LC", "bitrate":195, "bitrate_source":"measured"}
        ]});
        let station = parse_station(&json!({"streams":[master]}), "fm").unwrap();
        let paths: Vec<_> = station
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.facts.bitrate_kbps))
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
            let err = parse_station(&json!({"streams":[master]}), "fm").unwrap_err();
            assert_eq!(err.code, "RADIO_STATION_UNSUPPORTED_STREAM");
        }
        let station =
            parse_station(&json!({"streams":[{"format":"hls", "url":url}]}), "fm").unwrap();
        assert_eq!(station.candidates[0].kind, RadioRelayKind::Hls);
        assert_eq!(station.candidates[0].facts.bitrate_kbps, None);
    }

    #[test]
    fn ranks_unique_candidates_without_exposing_upstream_in_track() {
        let station = json!({
            "name": "Test FM", "genre": "Jazz", "artwork": "https://cdn.example.org/logo.png",
            "streams": [
                {"format":"hls","url":"https://cdn.example.org/live.m3u8"},
                {"format":"playlist","url":"https://cdn.example.org/listen.%70LS?token=1"},
                {"format":"playlist","url":"https://cdn.example.org/listen.m3u"},
                {"format":"audio","url":"http://cdn.example.org/live.mp3","content_type":"audio/mpeg"},
                {"format":"audio","url":"https://cdn.example.org/live.aac","content_type":"audio/aac"},
                {"format":"audio","url":"https://cdn.example.org/live.mp3?token=2","content_type":"audio/mpeg"},
                {"format":"audio","url":"https://cdn.example.org/live.mp3?token=2#ignored","content_type":"audio/mpeg"},
                {"format":"audio","url":"https://cdn.example.org/backup.mp3","content_type":"audio/mpeg"}
            ],
            "radiobrowser": { "codec": "AAC" }
        });
        let Station { track, candidates } = parse_station(&station, "test-fm").unwrap();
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
    fn reports_missing_and_unusable_streams_separately() {
        for (streams, code) in [
            (json!([]), "RADIO_STATION_NO_STREAM"),
            (
                json!([
                    {"format":"audio", "url":"http://localhost:4320/live.mp3", "content_type":"audio/mpeg"},
                    {"format":"playlist", "url":"https://a.example.org/listen"},
                    {"url":"https://a.example.org/live.mp3"}
                ]),
                "RADIO_STATION_UNSUPPORTED_STREAM",
            ),
        ] {
            let err = parse_station(&json!({"streams": streams}), "fm").unwrap_err();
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

#[cfg(test)]
mod staged_release {
    use super::*;
    #[test]
    #[ignore = "requires TACET_RADIO_CATALOG pointing at a staged v4 release"]
    fn inspect_local_release() {
        use super::super::release;
        let root = std::path::PathBuf::from(std::env::var_os("TACET_RADIO_CATALOG").unwrap());
        let bytes = release::local(&root).unwrap();
        let catalog: Value = serde_json::from_slice(&bytes).unwrap();
        let rows = catalog["stations"].as_array().unwrap();
        let mut art = std::collections::HashSet::new();
        let mut supported = 0;
        let mut candidates = 0;
        let mut total = 0;
        for row in rows {
            let id = row["id"].as_str().unwrap();
            if let Some(path) = row["artwork"].as_str()
                && art.insert(path)
            {
                let name = release::artwork_name(path).unwrap();
                assert!(release::artwork(&root, name).is_some(), "{name}");
            }
            total += row["streams"].as_array().unwrap().len();
            if let Ok(station) = parse_station(row, id) {
                supported += 1;
                candidates += station.candidates.len();
            } else {
                eprintln!("unsupported: {id}");
            }
        }
        eprintln!(
            "{supported}/{} stations, {candidates}/{total} streams, {} collections",
            rows.len(),
            catalog["collections"].as_array().unwrap().len()
        );
        eprintln!("{} logos", art.len());
        assert!(supported > 0);
    }
}
