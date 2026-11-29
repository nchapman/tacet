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
pub const MAX_UNCACHED_PER_REQUEST: usize = 6;
const HYDRATE_CONCURRENCY: usize = 6;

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

/// Single-HTTP-call Qobuz album lookup via `/catalog/search`, matching normalized artist & title.
pub async fn search_qobuz_album_fast(
    qobuz: &QobuzClient,
    artist: &str,
    title: &str,
) -> Option<Album> {
    let target_artist = norm_key(artist);
    let target_title = norm_key(title);
    if target_artist.is_empty() || target_title.is_empty() {
        return None;
    }
    let query = format!("{} {}", artist.trim(), title.trim());
    let sr = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&query, 6, 0))
        .await
        .ok()
        .and_then(Result::ok)?;
    // Prefer exact normalized artist + title match, then prefix/contains match on title
    sr.albums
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
}

/// Resolves a batch of `tacet-rec` album candidates into playable Qobuz `Album`s using
/// SQLite cache first, then at most `MAX_UNCACHED_PER_REQUEST` concurrent 1-call Qobuz lookups.
pub async fn hydrate_albums(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    sem: &Arc<Semaphore>,
    reqs: Vec<AlbumLookupReq>,
    target_count: usize,
) -> Vec<(String, Album)> {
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
                let found = search_qobuz_album_fast(qobuz, &req.artist, &req.title).await;
                (req.mbid, found)
            }
        })
        .buffer_unordered(HYDRATE_CONCURRENCY)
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
    target_count: usize,
) -> Vec<(String, QobuzArtist)> {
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
        .buffer_unordered(HYDRATE_CONCURRENCY)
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
        .buffer_unordered(HYDRATE_CONCURRENCY)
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
