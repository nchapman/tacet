//! Lazy Qobuz resolution + SQLite `rec_qobuz_map` cache for seed IDs, Radio, and Vibe prompts.
//!
//! Caches both hits (30d TTL) and misses (7d TTL) in `rec_qobuz_map` so local seeds and
//! hydrated tracks never repeat Qobuz lookups across page visits.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use tokio::sync::Semaphore;

use crate::library::{Album, Catalog, Track, normalize_isrc};
use crate::qobuz::{Client as QobuzClient, DynamicSuggestSeed};

use super::fusion::norm_key;

const POSITIVE_TTL_SECS: i64 = 30 * 24 * 3600;
const NEGATIVE_TTL_SECS: i64 = 7 * 24 * 3600;
const PER_CALL_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_UNCACHED_PER_REQUEST: usize = 6;
const HYDRATE_CONCURRENCY: usize = 6;

#[derive(Debug, Clone)]
pub struct TrackLookupReq {
    pub mbid: String,
    pub artist: String,
    pub title: String,
    pub isrc: String,
}

fn cache_valid(found: bool, updated_at: i64, now: i64) -> bool {
    let ttl = if found {
        POSITIVE_TTL_SECS
    } else {
        NEGATIVE_TTL_SECS
    };
    now.saturating_sub(updated_at) < ttl
}

enum LookupOutcome<T> {
    Found(T),
    NotFound,
    Failed,
}

/// Single-HTTP-call Qobuz album lookup via `/catalog/search`, matching normalized artist & title.
/// Distinguishes a confirmed unmatched search (`NotFound`) from transient timeout/HTTP/auth
/// failures (`Failed`) so callers never negative-cache transient errors.
async fn search_qobuz_album_fast(
    qobuz: &QobuzClient,
    artist: &str,
    title: &str,
) -> LookupOutcome<Album> {
    let target_artist = norm_key(artist);
    let target_title = norm_key(title);
    if target_artist.is_empty() || target_title.is_empty() {
        return LookupOutcome::NotFound;
    }
    let query = format!("{} {}", artist.trim(), title.trim());
    let Ok(Ok(sr)) = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&query, 6, 0)).await
    else {
        return LookupOutcome::Failed;
    };
    match sr
        .albums
        .iter()
        .find(|a| norm_key(&a.artist) == target_artist && norm_key(&a.title) == target_title)
        .or_else(|| {
            sr.albums.iter().find(|a| {
                let aa = norm_key(&a.artist);
                let at = norm_key(&a.title);
                !aa.is_empty()
                    && !at.is_empty()
                    && (aa == target_artist
                        || aa.contains(&target_artist)
                        || target_artist.contains(&aa))
                    && (at == target_title
                        || at.starts_with(&target_title)
                        || target_title.starts_with(&at))
            })
        })
        .cloned()
    {
        Some(alb) => LookupOutcome::Found(alb),
        None => LookupOutcome::NotFound,
    }
}

/// Resolves a local album to its Qobuz album ID using `rec_qobuz_map` first (0 HTTP calls warm),
/// falling back to a single Qobuz search on cache miss.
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
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("seed_album", &alb.id)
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
    match search_qobuz_album_fast(qobuz, &alb.artist, &alb.title).await {
        LookupOutcome::Found(m) => {
            let qid =
                m.id.trim()
                    .strip_prefix("qobuz:")
                    .unwrap_or(m.id.trim())
                    .to_string();
            let _ = catalog.put_rec_qobuz_map("seed_album", &alb.id, &qid, "", !qid.is_empty());
            qid
        }
        LookupOutcome::NotFound => {
            let _ = catalog.put_rec_qobuz_map("seed_album", &alb.id, "", "", false);
            String::new()
        }
        LookupOutcome::Failed => String::new(),
    }
}

/// Resolves an artist name to its Qobuz artist ID using `rec_qobuz_map` first (0 HTTP calls warm).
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
    let tt = norm_key(&track.title);
    let query = if !isrc.is_empty() {
        isrc.clone()
    } else if !ta.is_empty() && !tt.is_empty() {
        format!("{} {}", track.artist.trim(), track.title.trim())
    } else {
        return None;
    };

    let Ok(Ok(sr)) = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&query, 5, 0)).await
    else {
        return None;
    };
    let matched = sr
        .tracks
        .into_iter()
        .find(|t| {
            t.qobuz_track_id > 0
                && ((!isrc.is_empty() && normalize_isrc(&t.isrc) == isrc)
                    || (norm_key(&t.artist) == ta && norm_key(&t.title) == tt))
        })
        .map(|t| DynamicSuggestSeed {
            track_id: t.qobuz_track_id,
            artist_id: t.qobuz_artist_id,
            genre_id: t.qobuz_genre_id,
            label_id: t.qobuz_label_id,
        });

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
            let _ = catalog.put_rec_qobuz_map("seed_track", &track.id, "", "", false);
            None
        }
    }
}

/// Resolves a batch of `tacet-rec` track candidates into playable Qobuz `Track`s.
pub async fn hydrate_tracks(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    sem: &Arc<Semaphore>,
    reqs: Vec<TrackLookupReq>,
    target_count: usize,
) -> Vec<(String, Track)> {
    if reqs.is_empty() || !qobuz.is_connected() {
        return Vec::new();
    }
    let now = Utc::now().timestamp();
    let cap = target_count.max(1);
    let mut hits = Vec::new();
    let mut misses = Vec::new();

    for req in reqs {
        if hits.len() + misses.len() >= cap {
            break;
        }
        if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("track", &req.mbid)
            && cache_valid(entry.found, entry.updated_at, now)
        {
            if entry.found
                && let Ok(tr) = serde_json::from_str::<Track>(&entry.payload_json)
            {
                hits.push((req.mbid, tr));
            }
            continue;
        }
        if misses.len() < MAX_UNCACHED_PER_REQUEST {
            misses.push(req);
        }
    }

    if misses.is_empty() || qobuz.is_rate_limited() {
        return hits;
    }

    let fetched: Vec<(String, Result<Option<Track>, ()>)> = stream::iter(misses)
        .map(|req| {
            let sem = Arc::clone(sem);
            async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (req.mbid, Err(()));
                };
                let q = format!("{} {}", req.artist, req.title);
                let target_artist = norm_key(&req.artist);
                let target_title = norm_key(&req.title);
                let target_isrc = req.isrc.trim().to_ascii_uppercase();
                let res = match tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&q, 8, 0)).await
                {
                    Ok(Ok(sr)) => Ok(sr.tracks.into_iter().find(|t| {
                        if !target_isrc.is_empty()
                            && t.isrc.trim().eq_ignore_ascii_case(&target_isrc)
                        {
                            return true;
                        }
                        let ta = norm_key(&t.artist);
                        let tt = norm_key(&t.title);
                        !ta.is_empty()
                            && !tt.is_empty()
                            && (ta == target_artist || ta.contains(&target_artist))
                            && (tt == target_title
                                || tt.starts_with(&target_title)
                                || target_title.starts_with(&tt))
                    })),
                    _ => Err(()),
                };
                (req.mbid, res)
            }
        })
        .buffer_unordered(HYDRATE_CONCURRENCY)
        .collect()
        .await;

    for (mbid, res) in fetched {
        match res {
            Ok(Some(tr)) => {
                let json = serde_json::to_string(&tr).unwrap_or_default();
                let _ = catalog.put_rec_qobuz_map("track", &mbid, &tr.external_id, &json, true);
                hits.push((mbid, tr));
            }
            Ok(None) => {
                let _ = catalog.put_rec_qobuz_map("track", &mbid, "", "", false);
            }
            Err(()) => {}
        }
    }
    hits
}
