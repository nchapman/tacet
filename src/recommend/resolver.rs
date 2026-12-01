//! Lazy Qobuz seed resolution + SQLite `rec_qobuz_map` cache for Similar views and Radio.
//!
//! Caches confirmed hits (30d TTL) and confirmed misses (7d TTL) in `rec_qobuz_map` so local
//! album/artist/track seeds never repeat Qobuz lookups across page visits; transient errors
//! are never negative-cached.

use std::time::Duration;

use chrono::Utc;

use crate::library::{Album, Catalog, Track, normalize_isrc};
use crate::qobuz::client::strip_bracketed_suffix;
use crate::qobuz::{Client as QobuzClient, DynamicSuggestSeed, QobuzError};

use super::fusion::norm_key;

const POSITIVE_TTL_SECS: i64 = 30 * 24 * 3600;
const NEGATIVE_TTL_SECS: i64 = 7 * 24 * 3600;
const PER_CALL_TIMEOUT: Duration = Duration::from_secs(2);
const SEED_ALBUM_MAP_KIND: &str = "seed_album_v2";

fn cache_valid(found: bool, updated_at: i64, now: i64) -> bool {
    let ttl = if found {
        POSITIVE_TTL_SECS
    } else {
        NEGATIVE_TTL_SECS
    };
    now.saturating_sub(updated_at) < ttl
}

/// Resolves a local album to its Qobuz album ID, sharing `qobuz.match_album_id`'s
/// matcher and `amatch2` cache (0 HTTP calls when warm in either `rec_qobuz_map` or `AppCache`).
pub async fn resolve_cached_qobuz_album_id(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    alb: &Album,
) -> String {
    if let Some(raw) = alb.id.strip_prefix("qobuz:") {
        return raw.trim().to_string();
    }
    for v in &alb.versions {
        if let Some(raw) = v.id.strip_prefix("qobuz:") {
            return raw.trim().to_string();
        }
    }
    let now = Utc::now().timestamp();
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map(SEED_ALBUM_MAP_KIND, &alb.id)
        && cache_valid(entry.found, entry.updated_at, now)
    {
        return if entry.found {
            entry.qobuz_id
        } else {
            String::new()
        };
    }
    if qobuz.is_rate_limited() {
        return String::new();
    }
    match tokio::time::timeout(
        PER_CALL_TIMEOUT,
        qobuz.match_album_id(&alb.artist, &alb.title),
    )
    .await
    {
        Ok(Ok(qid)) => {
            let _ =
                catalog.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, &alb.id, &qid, "", !qid.is_empty());
            qid
        }
        Ok(Err(QobuzError::NotFound)) => {
            let _ = catalog.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, &alb.id, "", "", false);
            String::new()
        }
        // Transient timeout / HTTP / auth error: do not negative-cache.
        Ok(Err(_)) | Err(_) => String::new(),
    }
}

/// Resolves an artist name to its Qobuz artist ID, checking Qobuz's `aname` cache and
/// `rec_qobuz_map` before issuing a search (0 HTTP calls warm).
pub async fn resolve_cached_qobuz_artist_id(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    name: &str,
    hint: Option<i64>,
) -> Option<i64> {
    if let Some(id) = hint
        && id > 0
    {
        return Some(id);
    }
    if let Some(id) = qobuz.cached_artist_id(name) {
        return Some(id);
    }
    let target = norm_key(name);
    if target.is_empty() {
        return None;
    }
    let now = Utc::now().timestamp();
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("seed_artist", &target)
        && cache_valid(entry.found, entry.updated_at, now)
    {
        return if entry.found {
            entry.qobuz_id.parse::<i64>().ok().filter(|&n| n > 0)
        } else {
            None
        };
    }
    if qobuz.is_rate_limited() {
        return None;
    }
    let Ok(Ok(sr)) = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(name, 5, 0)).await else {
        return None;
    };
    let found = sr
        .artists
        .into_iter()
        .find(|a| norm_key(&a.name) == target)
        .map(|a| a.id);
    match found {
        Some(id) => {
            let _ = catalog.put_rec_qobuz_map("seed_artist", &target, &id.to_string(), "", true);
            Some(id)
        }
        None => {
            let _ = catalog.put_rec_qobuz_map("seed_artist", &target, "", "", false);
            None
        }
    }
}

fn match_qobuz_seed_track(
    tracks: Vec<Track>,
    isrc: &str,
    ta: &str,
    tt_exact: &str,
    tt_base: &str,
) -> Option<DynamicSuggestSeed> {
    tracks
        .into_iter()
        .find(|t| {
            t.qobuz_track_id > 0
                && ((!isrc.is_empty() && normalize_isrc(&t.isrc) == isrc)
                    || (!ta.is_empty()
                        && norm_key(&t.artist) == ta
                        && (norm_key(&t.title) == tt_exact
                            || norm_key(strip_bracketed_suffix(&t.title)) == tt_base)))
        })
        .map(|t| DynamicSuggestSeed {
            track_id: t.qobuz_track_id,
            artist_id: t.qobuz_artist_id,
            genre_id: t.qobuz_genre_id,
            label_id: t.qobuz_label_id,
        })
}

/// Resolves a track to its Qobuz track/artist/genre/label IDs using `rec_qobuz_map` first
/// (0 HTTP calls warm), falling back to a single Qobuz search (ISRC first, else artist + title).
pub async fn resolve_cached_qobuz_track(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    track: &Track,
) -> Option<DynamicSuggestSeed> {
    let direct_id = if track.qobuz_track_id > 0 {
        track.qobuz_track_id
    } else {
        track
            .id
            .strip_prefix("qobuz:")
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|&id| id > 0)
            .unwrap_or(0)
    };
    if direct_id > 0 {
        return Some(DynamicSuggestSeed {
            track_id: direct_id,
            artist_id: track.qobuz_artist_id,
            genre_id: track.qobuz_genre_id,
            label_id: track.qobuz_label_id,
        });
    }

    let now = Utc::now().timestamp();
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("seed_track", &track.id)
        && cache_valid(entry.found, entry.updated_at, now)
    {
        if !entry.found {
            return None;
        }
        if let Ok(seed) = serde_json::from_str::<DynamicSuggestSeed>(&entry.payload_json)
            && seed.track_id > 0
        {
            return Some(seed);
        }
        if let Ok(tid) = entry.qobuz_id.parse::<i64>()
            && tid > 0
        {
            return Some(DynamicSuggestSeed {
                track_id: tid,
                artist_id: 0,
                genre_id: 0,
                label_id: 0,
            });
        }
        return None;
    }

    if qobuz.is_rate_limited() {
        return None;
    }
    let isrc = normalize_isrc(&track.isrc);
    let ta = norm_key(&track.artist);
    let clean_title = strip_bracketed_suffix(&track.title);
    let tt_exact = norm_key(&track.title);
    let tt_base = norm_key(clean_title);

    let mut matched: Option<DynamicSuggestSeed> = None;
    let mut searched = false;
    let mut any_transient_err = false;

    // 1. Try exact ISRC first when present.
    if !isrc.is_empty() {
        searched = true;
        match tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&isrc, 5, 0)).await {
            Ok(Ok(sr)) => {
                matched = match_qobuz_seed_track(sr.tracks, &isrc, &ta, &tt_exact, &tt_base);
            }
            Ok(Err(_)) | Err(_) => {
                any_transient_err = true;
            }
        }
    }

    // 2. Fall back to `artist + clean title` when the local file's ISRC (e.g. a Greatest Hits
    // compilation CD) isn't indexed on Qobuz under that exact ISRC.
    if matched.is_none() && !ta.is_empty() && !tt_base.is_empty() {
        searched = true;
        let query = format!("{} {}", track.artist.trim(), clean_title);
        match tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&query, 5, 0)).await {
            Ok(Ok(sr)) => {
                matched = match_qobuz_seed_track(sr.tracks, &isrc, &ta, &tt_exact, &tt_base);
            }
            Ok(Err(_)) | Err(_) => {
                any_transient_err = true;
            }
        }
    }

    if !searched {
        return None;
    }

    match matched {
        Some(seed) => {
            let json = serde_json::to_string(&seed).unwrap_or_default();
            let _ = catalog.put_rec_qobuz_map(
                "seed_track",
                &track.id,
                &seed.track_id.to_string(),
                &json,
                true,
            );
            Some(seed)
        }
        None => {
            if !any_transient_err {
                let _ = catalog.put_rec_qobuz_map("seed_track", &track.id, "", "", false);
            }
            None
        }
    }
}
