//! Candidate gatherers for shelf-seeded Radio ("Suggested Albums" / "Suggested Artists").
//!
//! Collects playable tracks directly from the visible shelf albums or artists (local SQLite
//! plus bounded concurrent Qobuz fetches), so `RadioEngine` can rerank them against the
//! current page's seed + `TasteProfile` and sequence them through the standard radio ranker.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::library::{Catalog, SOURCE_LOCAL, Track, TrackFilter};
use crate::qobuz::Client as QobuzClient;
use crate::radio::rank::source_base_weight;
use crate::radio::types::{Candidate, CandidateSource, RadioScope};

pub const MAX_SHELF_SEEDS: usize = 24;
const MAX_CONCURRENT_QOBUZ_FETCHES: usize = 6;
const SHELF_QOBUZ_TIMEOUT: Duration = Duration::from_secs(5);
const ARTIST_TRACKS_PER_SEED: i32 = 12;

fn dedup_trimmed(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_string());
            if out.len() >= MAX_SHELF_SEEDS {
                break;
            }
        }
    }
    out
}

fn parse_qobuz_artist_id(raw: &str) -> Option<i64> {
    raw.strip_prefix("qobuz:")
        .unwrap_or(raw)
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
}

fn push_tracks_as_candidates(
    out: &mut Vec<Candidate>,
    tracks: Vec<Track>,
    scope: RadioScope,
    shelf_rank: usize,
) {
    let base = source_base_weight(CandidateSource::Shelf);
    let rank_decay = (1.0 - shelf_rank as f32 * 0.015).max(0.65);
    for (ti, tr) in tracks.into_iter().enumerate() {
        if !tr.available {
            continue;
        }
        if scope == RadioScope::Local && tr.source != SOURCE_LOCAL {
            continue;
        }
        let track_decay = (1.0 - ti as f32 * 0.008).max(0.8);
        out.push(Candidate {
            track: tr,
            score: base * rank_decay * track_decay,
            source: CandidateSource::Shelf,
        });
    }
}

/// Gathers all playable tracks from the supplied album IDs (local catalog first, then
/// concurrent cached Qobuz album lookups for remote IDs).
pub async fn candidates_from_shelf_albums(
    album_ids: &[String],
    catalog: &Catalog,
    qobuz: Option<&Arc<QobuzClient>>,
    scope: RadioScope,
) -> Vec<Candidate> {
    let ids = dedup_trimmed(album_ids);
    if ids.is_empty() {
        return Vec::new();
    }

    let qobuz_live = match (scope, qobuz) {
        (RadioScope::All, Some(q)) if q.is_connected() => Some(Arc::clone(q)),
        _ => None,
    };

    let mut out = Vec::new();
    let mut remote_to_fetch: Vec<(usize, String)> = Vec::new();

    for (idx, id) in ids.iter().enumerate() {
        if let Some(alb) = catalog.album(id)
            && !alb.tracks.is_empty()
        {
            push_tracks_as_candidates(&mut out, alb.tracks, scope, idx);
            continue;
        }
        if qobuz_live.is_some() && !id.starts_with("local:") {
            let qid = id.strip_prefix("qobuz:").unwrap_or(id).to_string();
            if !qid.is_empty() {
                remote_to_fetch.push((idx, qid));
            }
        }
    }

    if let Some(q) = qobuz_live
        && !remote_to_fetch.is_empty()
    {
        let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_QOBUZ_FETCHES));
        let mut set = JoinSet::new();
        for (idx, qid) in remote_to_fetch {
            let q = Arc::clone(&q);
            let sem = Arc::clone(&sem);
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (idx, Vec::new());
                };
                match q.get_album(&qid).await {
                    Ok(alb) => (idx, alb.tracks),
                    Err(e) => {
                        tracing::debug!(album_id = %qid, error = %e, "shelf album radio fetch failed");
                        (idx, Vec::new())
                    }
                }
            });
        }
        let _ = tokio::time::timeout(SHELF_QOBUZ_TIMEOUT, async {
            while let Some(res) = set.join_next().await {
                if let Ok((idx, tracks)) = res {
                    push_tracks_as_candidates(&mut out, tracks, scope, idx);
                }
            }
        })
        .await;
    }

    out
}

/// Gathers top/local tracks from the supplied artist identifiers (`qobuz:<id>`, numeric Qobuz ID,
/// or artist name). Uses concurrent cached `qobuz.get_artist` / `get_artist_by_name` when
/// connected, plus local catalog tracks for local-only or offline libraries.
pub async fn candidates_from_shelf_artists(
    artist_ids: &[String],
    catalog: &Catalog,
    qobuz: Option<&Arc<QobuzClient>>,
    scope: RadioScope,
) -> Vec<Candidate> {
    let ids = dedup_trimmed(artist_ids);
    if ids.is_empty() {
        return Vec::new();
    }

    let qobuz_live = match (scope, qobuz) {
        (RadioScope::All, Some(q)) if q.is_connected() => Some(Arc::clone(q)),
        _ => None,
    };

    let mut out = Vec::new();

    // Always gather local tracks for shelf artists so local-only and offline radio work
    // immediately — including Qobuz artist IDs that map to an artist in the local catalog.
    for (idx, raw) in ids.iter().enumerate() {
        let local_name = match parse_qobuz_artist_id(raw) {
            Some(qid) => catalog
                .artist_name_by_qobuz_id(qid)
                .or_else(|| (!raw.starts_with("qobuz:")).then(|| raw.clone())),
            None => Some(raw.clone()),
        };
        if let Some(name) = local_name
            && let Ok((tracks, _)) = catalog.query_tracks(&TrackFilter {
                artist: name,
                limit: ARTIST_TRACKS_PER_SEED,
                ..Default::default()
            })
        {
            push_tracks_as_candidates(&mut out, tracks, scope, idx);
        }
    }

    if let Some(q) = qobuz_live {
        let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_QOBUZ_FETCHES));
        let mut set = JoinSet::new();
        for (idx, raw) in ids.into_iter().enumerate() {
            let q = Arc::clone(&q);
            let sem = Arc::clone(&sem);
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (idx, String::new(), Vec::new());
                };
                let res = if let Some(qid) = parse_qobuz_artist_id(&raw) {
                    q.get_artist(qid, ARTIST_TRACKS_PER_SEED).await
                } else {
                    q.get_artist_by_name(&raw, ARTIST_TRACKS_PER_SEED).await
                };
                match res {
                    Ok(detail) => (idx, detail.artist.name, detail.tracks),
                    Err(e) => {
                        tracing::debug!(artist = %raw, error = %e, "shelf artist radio fetch failed");
                        (idx, String::new(), Vec::new())
                    }
                }
            });
        }
        let _ = tokio::time::timeout(SHELF_QOBUZ_TIMEOUT, async {
            while let Some(res) = set.join_next().await {
                if let Ok((idx, resolved_name, tracks)) = res {
                    if !tracks.is_empty() {
                        push_tracks_as_candidates(&mut out, tracks, scope, idx);
                    } else if !resolved_name.is_empty()
                        && let Ok((local_tracks, _)) = catalog.query_tracks(&TrackFilter {
                            artist: resolved_name,
                            limit: ARTIST_TRACKS_PER_SEED,
                            ..Default::default()
                        })
                    {
                        push_tracks_as_candidates(&mut out, local_tracks, scope, idx);
                    }
                }
            }
        })
        .await;
    }

    out
}
