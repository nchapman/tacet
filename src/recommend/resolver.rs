//! Pattern 2 lazy Qobuz resolution + SQLite `rec_qobuz_map` cache.
//!
//! When `tacet-rec` surfaces a high-scoring catalog recommendation that is not in the user's
//! local library and Qobuz is connected, this resolver checks `rec_qobuz_map` first and falls
//! back to a bounded (`Semaphore(3)`, max 8 uncached lookups per request, 2s timeout each)
//! Qobuz search, caching both hits (30d TTL) and misses (7d TTL).

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::library::{Album, Catalog, Track};
use crate::qobuz::{Artist as QobuzArtist, Client as QobuzClient};

use super::fusion::norm_key;

const POSITIVE_TTL_SECS: i64 = 30 * 24 * 3600;
const NEGATIVE_TTL_SECS: i64 = 7 * 24 * 3600;
const PER_CALL_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_UNCACHED_PER_REQUEST: usize = 8;

#[derive(Debug, Clone)]
pub struct AlbumLookupReq {
    pub mbid: String,
    pub artist: String,
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct ArtistLookupReq {
    pub mbid: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct TrackLookupReq {
    pub mbid: String,
    pub artist: String,
    pub title: String,
    pub isrc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedArtistPayload {
    id: i64,
    name: String,
    #[serde(default)]
    artwork_url: String,
    #[serde(default)]
    albums_count: i32,
}

fn cache_valid(found: bool, updated_at: i64, now: i64) -> bool {
    let ttl = if found {
        POSITIVE_TTL_SECS
    } else {
        NEGATIVE_TTL_SECS
    };
    now.saturating_sub(updated_at) < ttl
}

/// Resolves a batch of `tacet-rec` album candidates into playable Qobuz `Album`s using
/// SQLite cache first, then at most `MAX_UNCACHED_PER_REQUEST` concurrent Qobuz lookups.
pub async fn hydrate_albums(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    sem: &Arc<Semaphore>,
    reqs: Vec<AlbumLookupReq>,
) -> Vec<(String, Album)> {
    if reqs.is_empty() || !qobuz.is_connected() {
        return Vec::new();
    }
    let now = Utc::now().timestamp();
    let mut hits = Vec::new();
    let mut misses = Vec::new();

    for req in reqs {
        if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("album", &req.mbid)
            && cache_valid(entry.found, entry.updated_at, now)
        {
            if entry.found
                && let Ok(alb) = serde_json::from_str::<Album>(&entry.payload_json)
            {
                hits.push((req.mbid, alb));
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

    let fetched: Vec<(String, Option<Album>)> = stream::iter(misses)
        .map(|req| {
            let sem = Arc::clone(sem);
            async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (req.mbid, None);
                };
                let found = tokio::time::timeout(
                    PER_CALL_TIMEOUT,
                    qobuz.match_album(&req.artist, &req.title),
                )
                .await
                .ok()
                .and_then(Result::ok);
                (req.mbid, found)
            }
        })
        .buffer_unordered(3)
        .collect()
        .await;

    for (mbid, opt) in fetched {
        match opt {
            Some(alb) => {
                let json = serde_json::to_string(&alb).unwrap_or_default();
                let _ = catalog.put_rec_qobuz_map("album", &mbid, &alb.external_id, &json, true);
                hits.push((mbid, alb));
            }
            None => {
                let _ = catalog.put_rec_qobuz_map("album", &mbid, "", "", false);
            }
        }
    }
    hits
}

/// Resolves a batch of `tacet-rec` artist candidates into Qobuz `Artist`s using cache + bounded search.
pub async fn hydrate_artists(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    sem: &Arc<Semaphore>,
    reqs: Vec<ArtistLookupReq>,
) -> Vec<(String, QobuzArtist)> {
    if reqs.is_empty() || !qobuz.is_connected() {
        return Vec::new();
    }
    let now = Utc::now().timestamp();
    let mut hits = Vec::new();
    let mut misses = Vec::new();

    for req in reqs {
        if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("artist", &req.mbid)
            && cache_valid(entry.found, entry.updated_at, now)
        {
            if entry.found
                && let Ok(cached) = serde_json::from_str::<CachedArtistPayload>(&entry.payload_json)
            {
                hits.push((
                    req.mbid,
                    QobuzArtist {
                        id: cached.id,
                        name: cached.name,
                        artwork_url: cached.artwork_url,
                        albums_count: cached.albums_count,
                        biography: String::new(),
                    },
                ));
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

    let fetched: Vec<(String, Option<QobuzArtist>)> = stream::iter(misses)
        .map(|req| {
            let sem = Arc::clone(sem);
            async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (req.mbid, None);
                };
                let target_norm = norm_key(&req.name);
                let found = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&req.name, 5, 0))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|sr| {
                        sr.artists
                            .into_iter()
                            .find(|a| norm_key(&a.name) == target_norm)
                    });
                (req.mbid, found)
            }
        })
        .buffer_unordered(3)
        .collect()
        .await;

    for (mbid, opt) in fetched {
        match opt {
            Some(art) => {
                let payload = CachedArtistPayload {
                    id: art.id,
                    name: art.name.clone(),
                    artwork_url: art.artwork_url.clone(),
                    albums_count: art.albums_count,
                };
                let json = serde_json::to_string(&payload).unwrap_or_default();
                let _ =
                    catalog.put_rec_qobuz_map("artist", &mbid, &art.id.to_string(), &json, true);
                hits.push((mbid, art));
            }
            None => {
                let _ = catalog.put_rec_qobuz_map("artist", &mbid, "", "", false);
            }
        }
    }
    hits
}

/// Resolves a batch of `tacet-rec` track candidates into playable Qobuz `Track`s.
pub async fn hydrate_tracks(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    sem: &Arc<Semaphore>,
    reqs: Vec<TrackLookupReq>,
) -> Vec<(String, Track)> {
    if reqs.is_empty() || !qobuz.is_connected() {
        return Vec::new();
    }
    let now = Utc::now().timestamp();
    let mut hits = Vec::new();
    let mut misses = Vec::new();

    for req in reqs {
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

    let fetched: Vec<(String, Option<Track>)> = stream::iter(misses)
        .map(|req| {
            let sem = Arc::clone(sem);
            async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (req.mbid, None);
                };
                let q = format!("{} {}", req.artist, req.title);
                let target_artist = norm_key(&req.artist);
                let target_title = norm_key(&req.title);
                let target_isrc = req.isrc.trim().to_ascii_uppercase();
                let found = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&q, 8, 0))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|sr| {
                        sr.tracks.into_iter().find(|t| {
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
                        })
                    });
                (req.mbid, found)
            }
        })
        .buffer_unordered(3)
        .collect()
        .await;

    for (mbid, opt) in fetched {
        match opt {
            Some(tr) => {
                let json = serde_json::to_string(&tr).unwrap_or_default();
                let _ = catalog.put_rec_qobuz_map("track", &mbid, &tr.external_id, &json, true);
                hits.push((mbid, tr));
            }
            None => {
                let _ = catalog.put_rec_qobuz_map("track", &mbid, "", "", false);
            }
        }
    }
    hits
}
