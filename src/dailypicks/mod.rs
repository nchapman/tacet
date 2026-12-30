//! Daily Picks — one album row that rotates every day.
//!
//! The loop: taste centroids (recent-listening centroid first, then far-out library
//! clusters) → randomly sampled representative library albums near each centroid → Qobuz
//! similar-album fetches per direction → per-direction quota draws from each direction's
//! top window, interleaved so the row spans related and exploratory picks.
//! Albums presented recently are remembered in the catalog (`daily_pick_seen`); only *picks*
//! are repeat-suppressed — anchors are invisible query seeds, so the repeat window never
//! gates them. Only picks presented before today suppress, so a day's row stays stable
//! across mid-day rebuilds.
//!
//! Centroid sources degrade gracefully: history-seeded query → whole-library `TasteProfile`
//! centers → library-centroid seeds. No engine → daily-sampled library rediscovery;
//! no Qobuz → the same ranking over the local album index.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, Utc};
use rand::RngExt;
use rand::SeedableRng;
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use tacet_rec::{EntityTable, RecommenderEngine, RerankOptions, ResolvedQuery, SeedSpec, SeedType};
use tokio::sync::Mutex;

pub mod lab;

use crate::cache::{Namespaced, Ttl};
use crate::library::normalize_isrc;
use crate::library::{Album, Catalog, PlayOutcome, Track, TrackFilter};
use crate::recommend::RecommendService;
use crate::recommend::fusion::{RankSignal, rank_score};
use crate::recommend::local_candidates::{score_local_index, top_k_positions};
use crate::recommend::local_index::{resolve_album_row, resolve_track_row};
use crate::recommend::profile::rerank_options_with_profile;
use crate::recommend::resolver::resolve_cached_qobuz_album_id;

pub const DAILY_PICKS_DEFAULT_LIMIT: usize = 6;
pub const DAILY_PICKS_MAX_LIMIT: usize = 24;

/// Play events scanned for seeds; dedupe leaves room to fill the seed list.
const HISTORY_EVENT_LIMIT: i32 = 120;
/// Maximum history tracks contributing seeds to the query.
const MAX_HISTORY_SEEDS: usize = 12;
/// Minimum resolvable history tracks before history counts as a usable taste signal.
const MIN_HISTORY_SEEDS: usize = 3;
/// Minimum distinct albums behind history seeds (three tracks of one album is not a taste).
const MIN_HISTORY_ALBUMS: usize = 2;
/// Library albums contributing seeds in the no-profile, no-history fallback.
const MAX_LIBRARY_SEEDS: usize = 40;
/// Recency half-life (days) for history seed weights.
const SEED_HALF_LIFE_DAYS: f64 = 14.0;
/// Cap on the summed recency weight of one track, so marathon replays can't dominate seeds.
const MAX_SEED_WEIGHT: f64 = 3.0;
/// Albums played (any outcome) inside this window are suppressed from the row.
const RECENT_PLAY_SUPPRESS_HOURS: i64 = 72;
/// Albums surfaced as picks inside this window are not shown again.
const PICK_REPEAT_WINDOW_DAYS: i64 = 30;
/// Maximum taste centroids sampled for anchor representatives.
const MAX_ANCHOR_CENTROIDS: usize = 3;
/// Representative albums drawn per centroid neighborhood.
const REPRESENTATIVES_PER_CENTER: usize = 2;
/// Candidates per direction (anchor centroid) eligible for the seeded quota draw.
const DIRECTION_TOP_WINDOW: usize = 6;
/// Library albums considered (closest first) when drawing representatives per centroid.
const CENTER_POOL_DEPTH: usize = 12;
/// Matches the Similar Albums candidate filter so short releases behave identically.
const MIN_ALBUM_TRACKS: i32 = 4;
const QOBUZ_HOT_TIMEOUT: Duration = Duration::from_secs(3);
/// Pool depth multiplier: the row is sampled from the top `limit * POOL_DEPTH` candidates so
/// daily rotation is visible while quality stays bounded by the cutoff.
const POOL_DEPTH: usize = 3;
/// Upper bound on library albums scanned by the no-engine rediscovery fallback.
const REDISCOVERY_SCAN_LIMIT: i32 = 5_000;
/// Rank-decay temperature for sampling weights: pool position `i` gets weight `exp(-i/TAU)`.
const SAMPLE_TAU: f64 = 6.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPicksResponse {
    /// UTC date (YYYY-MM-DD) the picks were generated for.
    pub date: String,
    pub items: Vec<Album>,
    pub signals: Vec<String>,
}

/// Seeding inputs gathered from listening history.
pub(crate) struct PickSeeds {
    /// Recency-weighted history tracks, heaviest first (converted to `SeedSpec`s with the engine).
    pub(crate) seed_tracks: Vec<(Track, f64)>,
    /// Distinct albums behind `seed_tracks`.
    seed_album_count: usize,
    /// Album IDs played (any outcome) within the suppression window; excluded from picks.
    suppressed_album_ids: HashSet<String>,
}

struct AlbumCand {
    album: Album,
    signal: RankSignal,
}

/// Deterministic per-day RNG seed derived from the UTC date.
pub(crate) fn daily_rng_seed(date: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "tacet-daily-picks".hash(&mut hasher);
    date.hash(&mut hasher);
    hasher.finish()
}

/// Recency weight in `(0, 1]` with an exponential half-life, clamped away from zero.
fn recency_weight(played_at: DateTime<Utc>, now: DateTime<Utc>) -> f64 {
    let age_days = (now - played_at).num_seconds().max(0) as f64 / 86_400.0;
    let w = (-age_days * std::f64::consts::LN_2 / SEED_HALF_LIFE_DAYS).exp();
    w.max(0.05)
}

/// Sort candidates by score (album-id tie-breaks for determinism), then draw the row from the
/// top `limit * POOL_DEPTH` with date-seeded weighted sampling without replacement:
/// pool position `i` wins with weight `exp(-i/SAMPLE_TAU)` (Efraimidis–Spirakis keys). The
/// top pick appears most days while deeper gems rotate in, and the output is stable for a
/// given seed regardless of input order.
pub fn select_daily_picks<R: rand::Rng>(
    scored: &mut [(Album, f32)],
    limit: usize,
    rng: &mut R,
) -> Vec<Album> {
    if limit == 0 || scored.is_empty() {
        return Vec::new();
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));

    let pool_end = scored.len().min(limit.saturating_mul(POOL_DEPTH));
    let mut keys: Vec<(f64, Album)> = Vec::with_capacity(pool_end);
    for (rank, (alb, _)) in scored.iter().take(pool_end).enumerate() {
        let weight = (-(rank as f64) / SAMPLE_TAU).exp();
        let u: f64 = rng.random::<f64>().max(f64::EPSILON);
        keys.push((u.powf(1.0 / weight), alb.clone()));
    }
    keys.sort_by(|a, b| b.0.total_cmp(&a.0));

    let order: Vec<Album> = keys.into_iter().map(|(_, a)| a).collect();
    space_and_select(&order, limit)
}

/// Cap one album per artist, defer same-artist duplicates, then backfill the remainder of the
/// pool when distinct artists can't fill the row. Pure so the rules are directly testable.
fn space_and_select(order: &[Album], limit: usize) -> Vec<Album> {
    let mut out = Vec::with_capacity(limit);
    let mut seen_artists: HashSet<String> = HashSet::new();
    for alb in order {
        if out.len() >= limit {
            break;
        }
        let ak = crate::recommend::dedup::artist_spacing_key(&alb.artist);
        if !ak.is_empty() && !seen_artists.insert(ak) {
            continue;
        }
        out.push(alb.clone());
    }
    if out.len() < limit {
        // Pool exhausted of distinct artists: allow repeats rather than ship a short row.
        for alb in order {
            if out.len() >= limit {
                break;
            }
            if !out.iter().any(|o| o.id == alb.id) {
                out.push(alb.clone());
            }
        }
    }
    out
}

fn seed_specs_from_tracks(
    engine: &RecommenderEngine,
    tracks: &[(crate::library::Track, f64)],
) -> Vec<SeedSpec> {
    let mut seeds = Vec::with_capacity(tracks.len());
    for (tr, weight) in tracks {
        if let Some((mbid, _, _)) = resolve_track_row(engine, tr) {
            seeds.push(SeedSpec {
                entity_type: SeedType::Recording,
                value: mbid,
                weight: *weight as f32,
            });
        }
    }
    seeds
}

/// Gather history seeds and the suppression set from recent play events.
/// Seeds aggregate recency-weighted completed plays per track so repeat listens compound;
/// suppression covers any outcome (an album bailed on yesterday should not resurface today).
pub(crate) fn collect_pick_seeds(catalog: &Catalog) -> PickSeeds {
    let now = Utc::now();
    let suppress_since = now - chrono::Duration::hours(RECENT_PLAY_SUPPRESS_HOURS);

    let (events, _) = catalog
        .play_history(HISTORY_EVENT_LIMIT, 0, None, None)
        .unwrap_or_default();

    let mut suppressed_album_ids = HashSet::new();
    let mut track_weights: HashMap<String, (Track, f64)> = HashMap::new();

    // play_history returns newest-first.
    for ev in &events {
        let album_id = ev.album_id.trim();
        if !album_id.is_empty() && ev.played_at >= suppress_since {
            suppressed_album_ids.insert(album_id.to_string());
        }
        if ev.outcome != PlayOutcome::Completed {
            continue;
        }
        let weight = recency_weight(ev.played_at, now);
        match track_weights.get_mut(&ev.track_id) {
            Some(entry) => entry.1 = (entry.1 + weight).min(MAX_SEED_WEIGHT),
            None => {
                if let Some(track) = catalog.track(&ev.track_id) {
                    track_weights.insert(ev.track_id.clone(), (track, weight));
                }
            }
        }
    }

    // Highest total recency weight first; frequency and recency blend through the sum.
    let mut seed_tracks: Vec<(Track, f64)> = track_weights.into_values().collect();
    // Tie-break on track id so equal weights (e.g. several tracks saturated at
    // MAX_SEED_WEIGHT) truncate deterministically instead of by HashMap order.
    seed_tracks.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
    seed_tracks.truncate(MAX_HISTORY_SEEDS);
    let seed_album_count = seed_tracks
        .iter()
        .filter_map(|(tr, _)| {
            let id = tr.album_id.trim();
            (!id.is_empty()).then(|| id.to_string())
        })
        .collect::<HashSet<_>>()
        .len();

    PickSeeds {
        seed_tracks,
        seed_album_count,
        suppressed_album_ids,
    }
}

/// Embedding for a library album: the exact release-group row when present, otherwise the
/// average of its resolvable track embeddings (most library rows lack `mb_release_group_id`,
/// while ISRC/MBID track resolution covers nearly everything).
pub fn album_embedding_of(
    engine: &RecommenderEngine,
    catalog: &Catalog,
    alb: &Album,
) -> Option<Vec<f32>> {
    if let Some((_, idx, _)) = resolve_album_row(engine, alb) {
        let e = engine.album_embedding(idx);
        if e.iter().any(|v| *v != 0.0) {
            return Some(e);
        }
    }
    let (tracks, _) = catalog
        .query_tracks(&TrackFilter {
            album_id: alb.id.clone(),
            limit: 100,
            ..Default::default()
        })
        .ok()?;
    let mut acc: Option<Vec<f32>> = None;
    let mut n = 0usize;
    for t in tracks {
        let mbid = t.mb_recording_id.trim();
        let isrc = normalize_isrc(&t.isrc);
        let resolved = if mbid.is_empty() {
            None
        } else {
            engine.resolve_track_index(mbid)
        }
        .or_else(|| {
            if isrc.is_empty() {
                None
            } else {
                engine.resolve_track_index(&isrc)
            }
        });
        let Some((_, idx)) = resolved else { continue };
        let emb = engine.track_embedding(idx);
        match acc.as_mut() {
            None => acc = Some(emb),
            Some(a) if a.len() == emb.len() => {
                for (slot, v) in a.iter_mut().zip(&emb) {
                    *slot += *v;
                }
            }
            _ => continue,
        }
        n += 1;
    }
    if let (Some(a), true) = (&mut acc, n > 1) {
        for slot in a.iter_mut() {
            *slot /= n as f32;
        }
    }
    acc.filter(|a| a.iter().any(|v| *v != 0.0))
}

/// Weighted average of the recent-listening track embeddings — where the listener's taste
/// currently sits. None when no seed track resolves to an embedding.
pub(crate) fn recent_listening_centroid(
    engine: &RecommenderEngine,
    seed_tracks: &[(Track, f64)],
) -> Option<Vec<f32>> {
    let mut acc: Vec<f32> = Vec::new();
    let mut wsum = 0.0f64;
    for (track, weight) in seed_tracks {
        let mbid = track.mb_recording_id.trim();
        let isrc = crate::library::normalize_isrc(&track.isrc);
        let resolved = if mbid.is_empty() {
            None
        } else {
            engine.resolve_track_index(mbid)
        }
        .or_else(|| {
            if isrc.is_empty() {
                None
            } else {
                engine.resolve_track_index(&isrc)
            }
        });
        // Unresolvable tracks are skipped, not fatal.
        let Some((_, idx)) = resolved else { continue };
        let emb = engine.track_embedding(idx);
        if acc.is_empty() {
            acc = vec![0.0; emb.len()];
        }
        for (slot, v) in acc.iter_mut().zip(&emb) {
            *slot += (*v as f64 * weight) as f32;
        }
        wsum += weight;
    }
    if wsum <= 0.0 || acc.is_empty() {
        return None;
    }
    for slot in &mut acc {
        *slot /= wsum as f32;
    }
    Some(acc)
}

/// Choose up to `k` profile centers that are far apart in embedding space: start from the
/// heaviest center, then greedily add the remaining center whose cosine similarity to all
/// already-chosen ones is smallest (max–min separation). When `from` is given (the recent-
/// listening centroid), chosen centers must also stay far from it — the closest clusters
/// lose. Order follows the greedy picks, heaviest first, so weight still breaks ties.
pub(crate) fn select_spread_centroids(
    centers: &[tacet_rec::ProfileCenter],
    k: usize,
    from: Option<&[f32]>,
) -> Vec<Vec<f32>> {
    if centers.is_empty() || k == 0 {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..centers.len())
        .filter(|&i| centers[i].vector.iter().any(|v| *v != 0.0))
        .collect();
    order.sort_by(|a, b| {
        centers[*b]
            .weight
            .total_cmp(&centers[*a].weight)
            .then(a.cmp(b))
    });

    let norm = |v: &[f32]| -> f32 {
        v.iter()
            .map(|x| x * x)
            .sum::<f32>()
            .sqrt()
            .max(f32::EPSILON)
    };
    let sim = |a: &[f32], b: &[f32]| -> f32 {
        a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>() / (norm(a) * norm(b))
    };

    let mut chosen: Vec<usize> = Vec::new();
    while chosen.len() < k.min(order.len()) {
        let best = order
            .iter()
            .filter(|c| !chosen.contains(c))
            .map(|cand| {
                // Similarity floor = closest of {recent-listening centroid, chosen centers}.
                let mut m = f32::NEG_INFINITY;
                if let Some(f) = from {
                    m = m.max(sim(&centers[*cand].vector, f));
                }
                for &s in &chosen {
                    m = m.max(sim(&centers[*cand].vector, &centers[s].vector));
                }
                (*cand, m)
            })
            // Maximize separation = minimize the largest similarity to the chosen set;
            // keep input-order preference on exact ties.
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        match best {
            Some((idx, _)) => chosen.push(idx),
            None => break,
        }
    }

    chosen
        .into_iter()
        .map(|i| centers[i].vector.clone())
        .collect()
}

/// Sample representative library albums around each taste centroid. Random draws from the
/// neighborhood of each interest cluster (not just its closest hits) so daily builds probe
/// the Qobuz similar-album graph from diverse angles instead of re-anchoring the same albums.
/// Returns one anchor group per centroid, globally deduplicated across centroids; empty
/// groups mean that direction could not yield anchors.
fn sample_taste_anchors<R: rand::Rng>(
    catalog: &Catalog,
    engine: &RecommenderEngine,
    centroids: &[Vec<f32>],
    rng: &mut R,
    excluded: &HashSet<String>,
) -> Vec<Vec<String>> {
    let (albums, _) = catalog
        .query_albums(&crate::library::AlbumFilter {
            group_versions: true,
            limit: 10_000,
            ..Default::default()
        })
        .unwrap_or_default();

    // Embed each eligible library album once, sorted by id for determinism.
    let mut embedded: Vec<(Album, Vec<f32>)> = Vec::new();
    for alb in albums {
        if !alb.available || excluded.contains(&alb.id) {
            continue;
        }
        if let Some(emb) = album_embedding_of(engine, catalog, &alb) {
            embedded.push((alb, emb));
        }
    }

    let mut out: Vec<Vec<String>> = Vec::new();
    let mut picked: HashSet<String> = HashSet::new();
    for center in centroids.iter().take(MAX_ANCHOR_CENTROIDS) {
        let norm = center
            .iter()
            .map(|v| v * v)
            .sum::<f32>()
            .sqrt()
            .max(f32::EPSILON);
        let mut near: Vec<(f32, Album)> = embedded
            .iter()
            .filter(|(_, e)| e.len() == center.len())
            .map(|(a, e)| {
                let dot: f32 = e.iter().zip(center.iter()).map(|(x, y)| x * y).sum();
                (dot / norm, a.clone())
            })
            .collect();
        near.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        near.truncate(CENTER_POOL_DEPTH);

        let mut pool: Vec<Album> = near.into_iter().map(|(_, a)| a).collect();
        let mut group = Vec::new();
        while group.len() < REPRESENTATIVES_PER_CENTER && !pool.is_empty() {
            let i = rng.random_range(0..pool.len());
            let alb = pool.remove(i);
            if picked.insert(alb.id.clone()) {
                group.push(alb.id);
            }
        }
        out.push(group);
    }
    out
}

/// Library-centroid seeds used when history is too thin to define a taste.
fn collect_library_seeds(catalog: &Catalog, engine: &RecommenderEngine) -> Vec<SeedSpec> {
    let Ok((albums, _)) = catalog.query_albums(&crate::library::AlbumFilter {
        group_versions: true,
        limit: MAX_LIBRARY_SEEDS as i32,
        ..Default::default()
    }) else {
        return Vec::new();
    };
    let mut seeds = Vec::with_capacity(albums.len());
    for alb in &albums {
        if !alb.available {
            continue;
        }
        if let Some((rgid, _, _)) = resolve_album_row(engine, alb) {
            seeds.push(SeedSpec {
                entity_type: SeedType::ReleaseGroup,
                value: rgid,
                weight: 1.0,
            });
        }
    }
    seeds
}

/// Score the full local album index against the query, excluding suppressed albums.
fn collect_local_album_cands(
    svc: &RecommendService,
    engine: &RecommenderEngine,
    query: &tacet_rec::ResolvedQuery,
    opts: &RerankOptions,
    suppressed: &HashSet<String>,
    top_k: usize,
) -> HashMap<String, AlbumCand> {
    let mut cands: HashMap<String, AlbumCand> = HashMap::new();
    let Some(idx) = svc.local_album_index() else {
        return cands;
    };
    if idx.entries.is_empty() {
        return cands;
    }
    let mut scores = vec![f32::NEG_INFINITY; idx.entries.len()];
    score_local_index(
        engine,
        EntityTable::ReleaseGroup,
        &idx.alb_rows,
        &idx.alb_pos,
        &idx.art_rows,
        &idx.art_pos,
        query,
        opts,
        &mut scores,
    );
    // Overshoot top_k so post-filter (suppression, short releases) still fills the row.
    for (pos, z) in top_k_positions(&scores, top_k) {
        let entry = &idx.entries[pos];
        if suppressed.contains(&entry.album_id) {
            continue;
        }
        let Some(alb) = svc.catalog.album(&entry.album_id) else {
            continue;
        };
        if !alb.available || (alb.track_count > 0 && alb.track_count < MIN_ALBUM_TRACKS) {
            continue;
        }
        let key = crate::recommend::dedup::album_dedupe_key(&alb);
        if key == "|" {
            continue;
        }
        cands.entry(key).or_insert_with(|| AlbumCand {
            album: alb,
            signal: RankSignal {
                rec_z: Some(z),
                ..Default::default()
            },
        });
    }
    cands
}

/// Merge Qobuz similar-album candidates anchored on taste-representative library albums.
/// Anchors are query seeds — deliberately *not* filtered by suppression, since the whole
/// point is to explore around the user's taste clusters; suppression applies to returned items.
/// Fetch Qobuz similar-album candidates around the anchors, hard-suppressed only. The
/// caller applies the soft (pick-seen) filter and decides when relaxed repeats may be
/// used to top up a short pool.
async fn fetch_qobuz_similar_cands(
    svc: &RecommendService,
    anchors: &[String],
    suppressed: &HashSet<String>,
    limit: usize,
) -> Vec<(String, AlbumCand)> {
    let Some(qb) = svc.connected_qobuz() else {
        return Vec::new();
    };
    let mut out: Vec<(String, AlbumCand)> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    for anchor_id in anchors {
        let Some(anchor) = svc.catalog.album(anchor_id) else {
            continue;
        };
        let qid = resolve_cached_qobuz_album_id(&svc.catalog, qb, &anchor).await;
        if qid.is_empty() {
            continue;
        }
        let items =
            match tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qb.similar_albums(&qid, limit as i32))
                .await
            {
                Ok(Ok(items)) => svc.catalog.prefer_local_albums(items),
                _ => continue,
            };
        for (rank, alb) in items.into_iter().enumerate() {
            if !alb.available || suppressed.contains(&alb.id) {
                continue;
            }
            if alb.track_count > 0 && alb.track_count < MIN_ALBUM_TRACKS {
                continue;
            }
            let key = crate::recommend::dedup::album_dedupe_key(&alb);
            if key == "|" || !seen_keys.insert(key.clone()) {
                continue;
            }
            out.push((
                key,
                AlbumCand {
                    album: alb,
                    signal: RankSignal {
                        qobuz_rank: Some(rank),
                        ..Default::default()
                    },
                },
            ));
        }
    }
    out
}

/// Home rows are durable only within an epoch. Include the process-local generation
/// in memory, but never derive a storage key from credentials or a generation.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct HomeSession {
    pub(crate) scope: String,
    generation: u64,
}

impl HomeSession {
    pub(crate) fn capture(qobuz: Option<&crate::qobuz::Client>) -> Self {
        match qobuz {
            Some(q) => {
                // One credentials read lock snapshots both components.
                let status = q.status();
                Self {
                    generation: status.auth_gen,
                    scope: format!("qb:{}", status.cache_epoch),
                }
            }
            None => Self {
                scope: "local".into(),
                generation: 0,
            },
        }
    }

    pub(crate) fn current(&self, svc: &RecommendService) -> bool {
        *self == Self::capture(svc.qobuz.as_deref())
    }

    fn recent_picks(&self, catalog: &Catalog, since: i64, before: i64) -> Vec<(String, i64)> {
        let prefix = format!("v2:{}:", self.scope);
        catalog
            .recent_picks(since, before)
            .into_iter()
            .filter_map(|(id, timestamp)| Some((id.strip_prefix(&prefix)?.to_owned(), timestamp)))
            .collect()
    }
}

fn empty_picks(today: NaiveDate) -> DailyPicksResponse {
    DailyPicksResponse {
        date: today.to_string(),
        items: Vec::new(),
        signals: Vec::new(),
    }
}

/// Build one day's picks. Returns items plus which signals contributed.
pub async fn build_daily_picks(
    svc: &RecommendService,
    limit: usize,
    today: NaiveDate,
) -> DailyPicksResponse {
    let session = HomeSession::capture(svc.qobuz.as_deref());
    build_for_session(svc, limit, today, &session).await
}

async fn build_for_session(
    svc: &RecommendService,
    limit: usize,
    today: NaiveDate,
    session: &HomeSession,
) -> DailyPicksResponse {
    let row = select_row(svc, limit, today, session).await;
    if !session.current(svc) {
        return empty_picks(today);
    }
    if !row.items.is_empty() {
        // The seen table is keyed by a string. Scope those keys too, so an old
        // account's presentations can never suppress the new account's picks.
        let ids = row
            .items
            .iter()
            .map(|a| format!("v2:{}:{}", session.scope, a.id))
            .collect::<Vec<_>>();
        let now = Utc::now();
        let since = now - chrono::Duration::days(PICK_REPEAT_WINDOW_DAYS);
        if let Err(e) = svc
            .catalog
            .record_daily_picks(&ids, now.timestamp(), since.timestamp())
        {
            tracing::warn!(error = %e, "failed to record daily pick seen state");
        }
    }
    if session.current(svc) {
        row
    } else {
        empty_picks(today)
    }
}

async fn select_row(
    svc: &RecommendService,
    limit: usize,
    today: NaiveDate,
    session: &HomeSession,
) -> DailyPicksResponse {
    let date = today.format("%Y-%m-%d").to_string();
    let engine = svc.engine();
    let catalog = &svc.catalog;

    let seeds = collect_pick_seeds(catalog);

    // No recommender: fall back to a daily-sampled library rediscovery row.
    let Some(engine) = engine else {
        return library_rediscovery_fallback(
            session,
            catalog,
            &seeds.suppressed_album_ids,
            limit,
            &date,
        );
    };

    let Some((query, taste_signal)) = resolve_taste_query(svc, &engine, &seeds) else {
        return DailyPicksResponse {
            date,
            items: Vec::new(),
            signals: Vec::new(),
        };
    };

    let mut signals = vec![taste_signal.to_string(), "recommender".to_string()];

    // Hard exclusions (never recommend): recent plays, plus any sampled anchors. Soft
    // exclusions (preferred, but droppable when the pool runs dry): albums surfaced as
    // picks inside the repeat-suppression window.
    let now = Utc::now();
    let seen_since = now - chrono::Duration::days(PICK_REPEAT_WINDOW_DAYS);
    let mut hard_excluded = seeds.suppressed_album_ids.clone();
    // Only picks presented *before today* suppress: recording today's row must not
    // reshuffle it on mid-day rebuilds (restarts, rescans, different limits).
    let seen_rows = session.recent_picks(catalog, seen_since.timestamp(), day_start_unix(today));
    let soft_excluded: HashSet<String> = seen_rows.iter().map(|(id, _)| id.clone()).collect();
    // Relaxation order: oldest presentation first, so repeats can't keep favoring
    // yesterday's lane while the rest of the library ages out.
    let seen_rank: HashMap<String, usize> = seen_rows
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (id.clone(), i))
        .collect();

    // Quota row: each anchor direction contributes its own share, interleaved.
    let mut picks: Vec<Album> = Vec::new();
    let mut relaxed_seen: Vec<Album> = Vec::new();
    if svc.connected_qobuz().is_some() {
        let (p, relaxed) = collect_anchor_picks(
            svc,
            &engine,
            &query,
            &date,
            limit,
            recent_listening_centroid(&engine, &seeds.seed_tracks),
            &mut hard_excluded,
            &soft_excluded,
        )
        .await;
        if !p.is_empty() {
            signals.push("qobuz".to_string());
        }
        picks = p;
        relaxed_seen = relaxed;
    }

    // Rank the local album index against the same query whenever the row is short.
    if picks.len() < limit {
        append_local_topup(
            svc,
            &engine,
            &query,
            &hard_excluded,
            &soft_excluded,
            &mut picks,
            limit,
        );
    }

    // Still short? Let Qobuz arrivals already shown inside the window top up the row,
    // oldest-shown first.
    if picks.len() < limit && !relaxed_seen.is_empty() {
        relaxed_seen.sort_by_key(|a| seen_rank.get(&a.id).copied().unwrap_or(usize::MAX));
        for alb in relaxed_seen {
            if picks.len() >= limit {
                break;
            }
            if !picks.iter().any(|p| p.id == alb.id) {
                picks.push(alb);
            }
        }
    }

    // Absolute last resort: every exclusion tier covered the library (tiny library whose
    // albums were all recently played). Never ship an empty row while content exists.
    if picks.is_empty() {
        return library_rediscovery_fallback(session, catalog, &HashSet::new(), limit, &date);
    }

    // One album per artist where possible; backfill repeats rather than ship short.
    let items = space_and_select(&picks, limit);

    DailyPicksResponse {
        date,
        items,
        signals,
    }
}

/// Query ladder: history seeds → whole-library TasteProfile → library centroid. A degenerate
/// or unresolvable profile falls through to library-centroid seeds rather than dead-ending.
fn resolve_taste_query(
    svc: &RecommendService,
    engine: &RecommenderEngine,
    seeds: &PickSeeds,
) -> Option<(ResolvedQuery, &'static str)> {
    let history_seeds = seed_specs_from_tracks(engine, &seeds.seed_tracks);
    let using_history =
        history_seeds.len() >= MIN_HISTORY_SEEDS && seeds.seed_album_count >= MIN_HISTORY_ALBUMS;
    if using_history {
        return engine
            .resolve_query(&history_seeds, &[])
            .map(|q| (q, "history"));
    }
    let profile = svc.taste_profile();
    if let Some(pq) = profile
        .as_deref()
        .and_then(|p| engine.resolve_profile_query(p, &[]).ok().flatten())
    {
        return Some((pq, "taste"));
    }
    let seed_specs = collect_library_seeds(&svc.catalog, engine);
    (!seed_specs.is_empty())
        .then(|| engine.resolve_query(&seed_specs, &[]))
        .flatten()
        .map(|q| (q, "library"))
}

/// Fill a short row from the local album index ranked against the same query. Relaxes to
/// play-suppression-only when the repeat window has claimed every candidate.
fn append_local_topup(
    svc: &RecommendService,
    engine: &RecommenderEngine,
    query: &ResolvedQuery,
    hard_excluded: &HashSet<String>,
    soft_excluded: &HashSet<String>,
    picks: &mut Vec<Album>,
    limit: usize,
) {
    let opts = rerank_options_with_profile(svc.taste_profile().as_deref());
    let mut local = collect_local_album_cands(
        svc,
        engine,
        query,
        &opts,
        &union_hard_soft(hard_excluded, soft_excluded),
        limit.saturating_mul(4).max(24),
    );
    if local.is_empty() {
        local = collect_local_album_cands(
            svc,
            engine,
            query,
            &opts,
            hard_excluded,
            limit.saturating_mul(4).max(24),
        );
    }
    let mut local_albums: Vec<(Album, f32)> = local
        .into_values()
        .map(|c| {
            let r = rank_score(&c.signal, true);
            (c.album, r.score)
        })
        .collect();
    local_albums.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));
    for (alb, _) in local_albums {
        if picks.len() >= limit {
            break;
        }
        if !picks.iter().any(|p| p.id == alb.id) {
            picks.push(alb);
        }
    }
}

/// Per-direction quota selection: sample representative library albums around each taste
/// centroid, fetch Qobuz similar-albums per direction, and draw each direction's share of
/// the row from its own top window (date-seeded, without replacement). Round-robin
/// interleaving keeps the row spanning directions instead of one lane sweeping it.
/// Returns (fresh picks, seen-window arrivals held back for top-up only).
#[allow(clippy::too_many_arguments)]
async fn collect_anchor_picks(
    svc: &RecommendService,
    engine: &RecommenderEngine,
    query: &ResolvedQuery,
    date: &str,
    limit: usize,
    recent_centroid: Option<Vec<f32>>,
    hard_excluded: &mut HashSet<String>,
    soft_excluded: &HashSet<String>,
) -> (Vec<Album>, Vec<Album>) {
    // Centroid 1 is where listening sits right now; the remaining anchor centroids are
    // library clusters picked far from it (and from each other) for exploration.
    // Without a recent centroid, fall back to spread-selected profile centers, or the
    // resolved query vector (history-seeded or library-centroid).
    let profile = svc.taste_profile();
    let mut centroids: Vec<Vec<f32>> = Vec::new();
    if let Some(rc) = recent_centroid.filter(|v| v.iter().any(|x| *x != 0.0)) {
        centroids.push(rc.clone());
        centroids.extend(
            profile
                .as_deref()
                .map(|p| select_spread_centroids(&p.centers, MAX_ANCHOR_CENTROIDS - 1, Some(&rc)))
                .unwrap_or_default(),
        );
    } else {
        centroids = profile
            .as_deref()
            .map(|p| select_spread_centroids(&p.centers, MAX_ANCHOR_CENTROIDS, None))
            .filter(|c| !c.is_empty())
            .unwrap_or_default();
    }
    if centroids.is_empty() {
        centroids.push(query.query_vector.clone());
    }

    // Anchors are query seeds that are never presented, so the repeat window must not
    // gate them — otherwise the anchor pool erodes toward empty and directions collapse
    // onto a single lane. Repeat suppression applies to *arrivals* (the picks) instead.
    let mut anchor_rng =
        rand::rngs::StdRng::seed_from_u64(daily_rng_seed(date).wrapping_mul(31).wrapping_add(7));
    let anchor_groups = sample_taste_anchors(
        &svc.catalog,
        engine,
        &centroids,
        &mut anchor_rng,
        hard_excluded,
    );
    // Anchors are query seeds: never recommend an anchor itself back.
    let all_anchors: Vec<String> = anchor_groups.iter().flatten().cloned().collect();
    hard_excluded.extend(all_anchors.iter().cloned());

    // One direction per non-empty anchor group; the quota spreads over surviving
    // directions so a thin lane cannot silently hand its share to another.
    let dirs = anchor_groups.iter().filter(|g| !g.is_empty()).count();
    let per_direction = limit.div_ceil(dirs.max(1));
    let seed_base = daily_rng_seed(date).wrapping_mul(17);

    let mut windows: Vec<Vec<Album>> = Vec::new();
    let mut relaxed_seen: Vec<Album> = Vec::new();
    let mut claimed: HashSet<String> = hard_excluded.clone();
    // Claim by dedupe key as well so alternate editions of an anchor or of an earlier
    // direction's pick cannot leak into another window.
    let mut claimed_keys: HashSet<String> = all_anchors
        .iter()
        .filter_map(|id| svc.catalog.album(id))
        .map(|a| crate::recommend::dedup::album_dedupe_key(&a))
        .collect();
    for group in anchor_groups.iter().filter(|g| !g.is_empty()) {
        let fetched =
            fetch_qobuz_similar_cands(svc, group, &claimed, DIRECTION_TOP_WINDOW * 2).await;
        let mut window = Vec::new();
        for (_, cand) in fetched {
            let key = crate::recommend::dedup::album_dedupe_key(&cand.album);
            if !claimed.insert(cand.album.id.clone()) || !claimed_keys.insert(key) {
                continue;
            }
            if soft_excluded.contains(&cand.album.id) {
                relaxed_seen.push(cand.album);
            } else {
                window.push(cand.album);
            }
        }
        windows.push(window);
    }

    (
        quota_select(&windows, per_direction, seed_base),
        relaxed_seen,
    )
}

/// Draw each direction's share from its top window with the date-seeded rng (without
/// replacement), then round-robin interleave the draws so no single direction can sweep
/// the row.
fn quota_select(windows: &[Vec<Album>], per_direction: usize, seed_base: u64) -> Vec<Album> {
    let mut draws: Vec<Vec<Album>> = Vec::new();
    for (d, window) in windows.iter().enumerate() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed_base.wrapping_add(d as u64 * 101));
        let mut pool: Vec<Album> = window.iter().take(DIRECTION_TOP_WINDOW).cloned().collect();
        let mut chosen = Vec::new();
        while chosen.len() < per_direction && !pool.is_empty() {
            let i = rng.random_range(0..pool.len());
            chosen.push(pool.remove(i));
        }
        draws.push(chosen);
    }
    let mut out: Vec<Album> = Vec::new();
    let mut i = 0;
    loop {
        let mut progressed = false;
        for d in &draws {
            if let Some(a) = d.get(i)
                && !out.iter().any(|o| o.id == a.id)
            {
                out.push(a.clone());
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
        i += 1;
    }
    out
}

/// Local midnight for `today` — upper bound of the "presented before today" window.
/// `.earliest()` resolves DST-ambiguous or non-existent midnights instead of failing.
fn day_start_unix(today: NaiveDate) -> i64 {
    today
        .and_hms_opt(0, 0, 0)
        .and_then(|dt| dt.and_local_timezone(Local).earliest())
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

/// Merge two exclusion sets without caring which is hard vs soft.
fn union_hard_soft(a: &HashSet<String>, b: &HashSet<String>) -> HashSet<String> {
    let mut out = a.clone();
    out.extend(b.iter().cloned());
    out
}

/// No-engine fallback: uniformly score the library with date-seeded pseudo-scores so the
/// sampled pool spans the whole library instead of degenerating into album-id order.
/// Applies the same repeat-suppression window as the main path so mode
/// switches do not leak repeats.
fn library_rediscovery_fallback(
    session: &HomeSession,
    catalog: &Catalog,
    suppressed: &HashSet<String>,
    limit: usize,
    date: &str,
) -> DailyPicksResponse {
    let (albums, _) = catalog
        .query_albums(&crate::library::AlbumFilter {
            limit: REDISCOVERY_SCAN_LIMIT,
            ..Default::default()
        })
        .unwrap_or_default();
    let now = Utc::now();
    let seen_since = now - chrono::Duration::days(PICK_REPEAT_WINDOW_DAYS);
    let soft: HashSet<String> = match NaiveDate::parse_from_str(date, "%Y-%m-%d") {
        Ok(d) => session
            .recent_picks(catalog, seen_since.timestamp(), day_start_unix(d))
            .into_iter()
            .map(|(id, _)| id)
            .collect(),
        Err(_) => HashSet::new(),
    };
    let mut rng = rand::rngs::StdRng::seed_from_u64(daily_rng_seed(date));
    // Exclude soft-seen albums from the primary draw, exactly like the main path;
    // they are only used to top up when the fresh pool starves the row.
    let (fresh_albums, soft_seen): (Vec<Album>, Vec<Album>) = albums
        .into_iter()
        .filter(|a| a.available && !suppressed.contains(&a.id))
        .partition(|a| !soft.contains(&a.id));
    let mut scored: Vec<(Album, f32)> = fresh_albums
        .into_iter()
        .map(|a| (a, rng.random::<f32>()))
        .collect();
    let mut items = select_daily_picks(&mut scored, limit, &mut rng);
    // Relax the repeat window if it starved the row (small libraries), drawing the
    // recently-seen albums in a seeded order so the row stays stable within the day.
    if items.len() < limit {
        let mut soft_pool = soft_seen;
        soft_pool.sort_by(|a, b| a.id.cmp(&b.id));
        use rand::seq::SliceRandom;
        soft_pool.shuffle(&mut rng);
        for a in soft_pool {
            if items.len() >= limit {
                break;
            }
            items.push(a);
        }
    }
    DailyPicksResponse {
        date: date.to_string(),
        items,
        signals: vec!["library".to_string()],
    }
}

/// Persistence lifetime for a day-scoped shelf row. Rows are only addressable on
/// their build date, so the TTL exists to reclaim superseded days shortly after
/// they roll over; a row is never served past its own date.
const PERSIST_TTL: Duration = Duration::from_secs(36 * 3600);

/// On-disk envelope for a persisted picks row. `engine_ready` records whether the
/// recommender engine was loaded at build time; a row produced before the bundle
/// finished loading must not be served once the engine is ready (same rule as the
/// in-memory slot).
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedPicks {
    engine_ready: bool,
    resp: DailyPicksResponse,
}

/// Caches one build per `(date, catalog generation, limit)` so repeat requests are instant
/// and the row stays stable within a UTC day. With a `persistent` store, the day's row
/// also survives restarts: any process that built it today leaves a SQLite-backed copy
/// that later processes serve without rebuilding. Shelves refresh on the daily cycle
/// (see `home_warmup`), not on every library scan, so a generation bump mid-day does
/// not force a rebuild.
pub struct DailyPicksService {
    recommend: Arc<RecommendService>,
    cache: Mutex<Option<CachedPicks>>,
    /// SQLite-backed shelf store (`home:` namespace); `None` disables persistence.
    persistent: Option<Namespaced>,
}

struct CachedPicks {
    session: HomeSession,
    date: String,
    generation: u64,
    limit: usize,
    /// Whether the recommender engine was loaded when this row was built; a row produced
    /// before the bundle finished loading must not persist once the engine is ready.
    engine_ready: bool,
    resp: Arc<DailyPicksResponse>,
}

impl DailyPicksService {
    pub fn new(recommend: Arc<RecommendService>, persistent: Option<Namespaced>) -> Self {
        Self {
            recommend,
            cache: Mutex::new(None),
            persistent,
        }
    }

    /// Key of the persisted row for `date` at `limit` inside the `home` namespace.
    fn persistent_key(session: &HomeSession, date: &str, limit: usize) -> String {
        format!("daily-picks:v2:{}:{limit}:{date}", session.scope)
    }

    /// Reads the persisted row for `date`, but only when it was built under the
    /// same engine-readiness state and genuinely belongs to `date`.
    fn persistent_hit(
        &self,
        session: &HomeSession,
        date: &str,
        limit: usize,
        engine_ready: bool,
    ) -> Option<Arc<DailyPicksResponse>> {
        let ns = self.persistent.as_ref()?;
        let bytes = ns
            .get(&Self::persistent_key(session, date, limit))
            .ok()
            .flatten()?;
        let row: PersistedPicks = serde_json::from_slice(&bytes).ok()?;
        if row.engine_ready != engine_ready || row.resp.date != date {
            return None;
        }
        Some(Arc::new(row.resp))
    }

    /// Best-effort write of a built row; failures log and never block serving.
    fn persist_picks(
        &self,
        session: &HomeSession,
        date: &str,
        limit: usize,
        engine_ready: bool,
        resp: &DailyPicksResponse,
    ) {
        let Some(ns) = self.persistent.as_ref() else {
            return;
        };
        if !session.current(&self.recommend) {
            return;
        }
        let row = PersistedPicks {
            engine_ready,
            resp: resp.clone(),
        };
        match serde_json::to_vec(&row) {
            Ok(bytes) => {
                if let Err(e) = ns.set(
                    &Self::persistent_key(session, date, limit),
                    &bytes,
                    Ttl::After(PERSIST_TTL),
                ) {
                    tracing::warn!(error = %e, "failed to persist daily-picks row");
                }
            }
            Err(e) => tracing::warn!(error = %e, "failed to serialize daily-picks row"),
        }
    }

    pub async fn picks(&self, limit: usize) -> Arc<DailyPicksResponse> {
        let session = HomeSession::capture(self.recommend.qobuz.as_deref());
        // Serialize the build, including the seen-state write, but fence waiters too.
        let mut cache = self.cache.lock().await;
        let today = Local::now().date_naive();
        let date = today.to_string();
        let generation = self.recommend.catalog.catalog_generation();
        let engine_ready = self.recommend.engine().is_some();
        if !session.current(&self.recommend) {
            return Arc::new(empty_picks(today));
        }
        if let Some(hit) = cache.as_ref()
            && hit.session == session
            && hit.date == date
            && hit.generation == generation
            && hit.limit == limit
            && hit.engine_ready == engine_ready
        {
            return Arc::clone(&hit.resp);
        }

        // Same-account persisted shelves deliberately survive mid-day scans.
        let resp = match self.persistent_hit(&session, &date, limit, engine_ready) {
            Some(row) => row,
            None => {
                let row =
                    Arc::new(build_for_session(&self.recommend, limit, today, &session).await);
                if engine_ready {
                    self.persist_picks(&session, &date, limit, engine_ready, &row);
                }
                row
            }
        };
        if !session.current(&self.recommend) {
            return Arc::new(empty_picks(today));
        }
        *cache = Some(CachedPicks {
            session,
            date,
            generation,
            limit,
            engine_ready,
            resp: Arc::clone(&resp),
        });
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn simultaneous_cold_requests_share_one_daily_row() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = DailyPicksService::new(
            RecommendService::new(
                Catalog::new_in_memory(vec![]),
                None,
                tmp.path().to_path_buf(),
                tokio_util::sync::CancellationToken::new(),
            ),
            None,
        );
        // Put both requests at the cache lookup before either can publish a row.
        let guard = svc.cache.lock().await;
        let mut first = Box::pin(svc.picks(6));
        let mut second = Box::pin(svc.picks(6));
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(guard);
        let (a, b) = tokio::join!(first, second);
        assert!(Arc::ptr_eq(&a, &b));
    }

    fn mem_cache() -> Arc<crate::cache::Cache> {
        crate::cache::Cache::open(":memory:", crate::cache::CacheOptions::default()).unwrap()
    }

    fn seed_picks(
        home: &Namespaced,
        date: &str,
        limit: usize,
        engine_ready: bool,
        resp: &DailyPicksResponse,
    ) {
        home.set(
            &format!("daily-picks:v2:local:{limit}:{date}"),
            &serde_json::to_vec(&PersistedPicks {
                engine_ready,
                resp: resp.clone(),
            })
            .unwrap(),
            crate::cache::Ttl::Never,
        )
        .unwrap();
    }

    #[tokio::test]
    async fn account_switch_isolates_daily_picks_in_memory_and_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let qb = crate::qobuz::Client::new(crate::qobuz::Config {
            app_id: "app".into(),
            auth_token: "first".into(),
            ..Default::default()
        });
        let service = || {
            DailyPicksService::new(
                RecommendService::new(
                    Catalog::new_in_memory(vec![]),
                    Some(qb.clone()),
                    tmp.path().into(),
                    Default::default(),
                ),
                Some(home.clone()),
            )
        };
        let svc = service();
        let date = Local::now().date_naive().to_string();
        svc.persist_picks(
            &HomeSession::capture(Some(&qb)),
            &date,
            6,
            false,
            &DailyPicksResponse {
                date: date.clone(),
                items: vec![mk_album("first", "First")],
                signals: vec![],
            },
        );
        let old = HomeSession::capture(Some(&qb));
        let first = svc.picks(6).await;
        assert_eq!(first.items[0].id, "first");
        assert_eq!(service().picks(6).await.items[0].id, "first");
        let guard = svc.cache.lock().await;
        let mut late = Box::pin(svc.picks(6));
        assert!(futures_util::poll!(&mut late).is_pending());
        qb.set_credentials("", "", "second");
        drop(guard);
        assert!(late.await.items.is_empty());
        svc.persist_picks(&old, &date, 7, false, &first);
        assert!(svc.persistent_hit(&old, &date, 7, false).is_none());
        assert!(svc.picks(6).await.items.is_empty());
        assert!(service().picks(6).await.items.is_empty());
    }

    #[tokio::test]
    async fn restart_reuses_only_a_verified_epoch_and_scoped_seen_state() {
        let tmp = tempfile::tempdir().unwrap();
        let date = Local::now().date_naive().to_string();
        let open = |token: &str| {
            let cat =
                Catalog::open(tmp.path().join("library.db").to_str().unwrap(), vec![]).unwrap();
            let qb = crate::qobuz::Client::new(crate::qobuz::Config {
                app_id: "app".into(),
                auth_token: token.into(),
                ..Default::default()
            });
            qb.reconcile_library_session(&cat, token).unwrap();
            let cache = crate::cache::Cache::open(
                tmp.path().join("cache.db").to_str().unwrap(),
                Default::default(),
            )
            .unwrap();
            let svc = DailyPicksService::new(
                RecommendService::new(cat, Some(qb.clone()), tmp.path().into(), Default::default()),
                Some(cache.namespace("home")),
            );
            (svc, HomeSession::capture(Some(&qb)), cache)
        };
        {
            let (svc, session, _cache) = open("first");
            let response = DailyPicksResponse {
                date: date.clone(),
                items: vec![mk_album("first", "Artist")],
                signals: vec![],
            };
            svc.persist_picks(&session, &date, 6, false, &response);
            svc.recommend
                .catalog
                .record_daily_picks(
                    &[format!("v2:{}:first", session.scope), "unscoped".into()],
                    2,
                    1,
                )
                .unwrap();
        }
        {
            let (svc, session, _cache) = open("first");
            assert_eq!(svc.picks(6).await.items[0].id, "first");
            assert_eq!(
                session.recent_picks(&svc.recommend.catalog, 1, 3),
                [("first".into(), 2)]
            );
        }
        let (svc, session, _cache) = open("second");
        assert!(svc.picks(6).await.items.is_empty());
        assert!(
            session
                .recent_picks(&svc.recommend.catalog, 1, 3)
                .is_empty()
        );
    }

    #[tokio::test]
    async fn persisted_row_is_served_without_a_rebuild() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        seed_picks(
            &home,
            &today,
            6,
            false,
            &DailyPicksResponse {
                date: today.clone(),
                items: vec![mk_album("sentinel-album", "Sentinel Artist")],
                signals: vec!["test".to_string()],
            },
        );

        let svc = DailyPicksService::new(
            RecommendService::new(
                Catalog::new_in_memory(vec![]),
                None,
                tmp.path().to_path_buf(),
                tokio_util::sync::CancellationToken::new(),
            ),
            Some(home),
        );
        let got = svc.picks(6).await;
        assert_eq!(
            got.items.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["sentinel-album"],
            "a persisted same-day row must be served without rebuilding"
        );
    }

    #[tokio::test]
    async fn persisted_row_from_another_day_is_not_served() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        seed_picks(
            &home,
            &today,
            6,
            false,
            &DailyPicksResponse {
                date: "2020-01-01".to_string(),
                items: vec![mk_album("stale-album", "Stale Artist")],
                signals: vec![],
            },
        );

        let svc = DailyPicksService::new(
            RecommendService::new(
                Catalog::new_in_memory(vec![]),
                None,
                tmp.path().to_path_buf(),
                tokio_util::sync::CancellationToken::new(),
            ),
            Some(home),
        );
        let got = svc.picks(6).await;
        assert!(
            got.items.iter().all(|a| a.id != "stale-album"),
            "a row whose stored date disagrees with its key must not be served"
        );
    }

    #[tokio::test]
    async fn persisted_row_engine_gate_blocks_a_readiness_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        seed_picks(
            &home,
            &today,
            6,
            true,
            &DailyPicksResponse {
                date: today.clone(),
                items: vec![mk_album("engine-row", "Engine Artist")],
                signals: vec![],
            },
        );

        // No engine is loaded here, so a row built with the engine ready must not
        // leak into this process (same rule as the in-memory slot).
        let svc = DailyPicksService::new(
            RecommendService::new(
                Catalog::new_in_memory(vec![]),
                None,
                tmp.path().to_path_buf(),
                tokio_util::sync::CancellationToken::new(),
            ),
            Some(home),
        );
        let got = svc.picks(6).await;
        assert!(got.items.iter().all(|a| a.id != "engine-row"));
    }

    #[tokio::test]
    async fn built_row_persistence_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = mem_cache();
        let home = cache.namespace("home");
        let today = Local::now().date_naive().format("%Y-%m-%d").to_string();
        let rec = || {
            RecommendService::new(
                Catalog::new_in_memory(vec![]),
                None,
                tmp.path().to_path_buf(),
                tokio_util::sync::CancellationToken::new(),
            )
        };

        let writer = DailyPicksService::new(rec(), Some(home.clone()));
        // Engine-less test environment: the read gate only serves rows whose
        // engine-readiness matches, so the written row must carry `false`.
        writer.persist_picks(
            &HomeSession::capture(None),
            &today,
            6,
            false,
            &DailyPicksResponse {
                date: today.clone(),
                items: vec![mk_album("written-album", "Written Artist")],
                signals: vec!["library".to_string()],
            },
        );

        let bytes = home
            .get(&format!("daily-picks:v2:local:6:{today}"))
            .unwrap()
            .expect("persist_picks must write the shelf row");
        let back: PersistedPicks = serde_json::from_slice(&bytes).unwrap();
        assert!(!back.engine_ready);
        assert_eq!(back.resp.items[0].id, "written-album");

        // A cold service (empty in-memory slot) picks the row up from the store.
        let reader = DailyPicksService::new(rec(), Some(home));
        assert_eq!(reader.picks(6).await.items[0].id, "written-album");
    }

    fn mk_album(id: &str, artist: &str) -> Album {
        Album {
            id: id.to_string(),
            artist: artist.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn recency_weight_decays_and_floors() {
        let now = Utc::now();
        let fresh = recency_weight(now, now);
        let old = recency_weight(now - chrono::Duration::days(90), now);
        assert!(fresh > old);
        assert!(old >= 0.05);
        assert!(recency_weight(now + chrono::Duration::hours(1), now) <= 1.0);
    }

    #[test]
    fn daily_rng_seed_is_stable_per_date_and_differs_across_dates() {
        assert_eq!(daily_rng_seed("2026-12-10"), daily_rng_seed("2026-12-10"));
        assert_ne!(daily_rng_seed("2026-12-10"), daily_rng_seed("2026-12-11"));
    }

    #[test]
    fn selection_is_stable_within_a_day_and_reshuffles_across_days() {
        let albums: Vec<(Album, f32)> = (0..12)
            .map(|i| (mk_album(&format!("a{i}"), &format!("Artist {i}")), 1.0))
            .collect();
        let ids = |runs: Vec<Album>| runs.into_iter().map(|a| a.id).collect::<Vec<_>>();
        let run = |date: &str| {
            let mut a = albums.clone();
            let mut rng = rand::rngs::StdRng::seed_from_u64(daily_rng_seed(date));
            ids(select_daily_picks(&mut a, 6, &mut rng))
        };
        assert_eq!(run("2026-12-10"), run("2026-12-10"));
        assert_ne!(
            run("2026-12-10"),
            run("2026-12-11"),
            "sampling should rotate the row across days"
        );
    }

    #[test]
    fn selection_does_not_depend_on_input_order() {
        // Candidates arrive from HashMaps whose iteration order varies between builds;
        // sorting and sampling must be keyed on score/id, not input position.
        let albums: Vec<(Album, f32)> = (0..12)
            .map(|i| {
                (
                    mk_album(&format!("a{i}"), &format!("Artist {i}")),
                    if i % 3 == 0 { 1.0 } else { 0.5 },
                )
            })
            .collect();
        let ids = |runs: Vec<Album>| runs.into_iter().map(|a| a.id).collect::<Vec<_>>();

        let mut forward = albums.clone();
        let mut rng = rand::rngs::StdRng::seed_from_u64(5);
        let out_forward = ids(select_daily_picks(&mut forward, 6, &mut rng));

        let mut reversed: Vec<(Album, f32)> = albums.into_iter().rev().collect();
        let mut rng2 = rand::rngs::StdRng::seed_from_u64(5);
        let out_reversed = ids(select_daily_picks(&mut reversed, 6, &mut rng2));

        assert_eq!(out_forward, out_reversed);
    }

    #[test]
    fn spacing_prefers_distinct_artists_and_backfills_when_pool_runs_out() {
        let order = vec![
            mk_album("a1", "Same Artist"),
            mk_album("a2", "Same Artist"),
            mk_album("a3", "Other Artist"),
            mk_album("a4", "Third Artist"),
        ];
        let out = space_and_select(&order, 3);
        assert_eq!(out.len(), 3);
        // The same-artist duplicate only appears when distinct artists can't fill the row.
        let artists: HashSet<String> = out.iter().map(|a| a.artist.clone()).collect();
        assert_eq!(artists.len(), 3);

        // Exhausted pool: repeat rather than ship a short row.
        let thin = vec![mk_album("a1", "Solo Artist"), mk_album("a2", "Solo Artist")];
        let out = space_and_select(&thin, 2);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn selection_handles_empty_and_tiny_inputs() {
        let mut empty: Vec<(Album, f32)> = Vec::new();
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        assert!(select_daily_picks(&mut empty, 6, &mut rng).is_empty());
        let mut one = vec![(mk_album("a1", "A"), 1.0)];
        let out = select_daily_picks(&mut one, 6, &mut rng);
        assert_eq!(out.len(), 1);
    }

    fn mk_center(weight: f32, vector: Vec<f32>) -> tacet_rec::ProfileCenter {
        tacet_rec::ProfileCenter {
            weight,
            vector,
            top_genres: Vec::new(),
            item_count: 0,
        }
    }

    #[test]
    fn spread_selection_skips_duplicate_direction_centers() {
        // Three near-duplicate centers plus two well-separated ones; with k=3 the
        // duplicates must lose to the orthogonal directions.
        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        let c = vec![0.0, 0.0, 1.0];
        let centers = vec![
            mk_center(1.0, a.clone()),
            mk_center(1.0, vec![0.9, 0.1, 0.0]), // near-duplicate of a, same weight order
            mk_center(1.0, b),
            mk_center(1.0, c),
        ];
        let chosen = select_spread_centroids(&centers, 3, None);
        assert_eq!(chosen.len(), 3);
        // The first pick is the heaviest (index 0); the near-duplicate never enters.
        assert_eq!(chosen[0], a);
        assert!(!chosen.contains(&vec![0.9, 0.1, 0.0]));
    }

    #[test]
    fn quota_select_gives_each_direction_its_share_and_interleaves() {
        let windows: Vec<Vec<Album>> = (0..3)
            .map(|d| {
                (0..8)
                    .map(|i| mk_album(&format!("d{d}a{i}"), &format!("A{i}")))
                    .collect()
            })
            .collect();
        let row = quota_select(&windows, 2, 42);
        assert_eq!(row.len(), 6, "two draws per direction, three directions");
        // Round-robin: each consecutive pair of rounds covers every direction exactly once
        // (draw order within a round depends on the seeded rng).
        let prefixes: Vec<String> = row.iter().map(|a| a.id.chars().take(2).collect()).collect();
        let sorted_round = |r: &[String]| {
            let mut v = r.to_vec();
            v.sort();
            v
        };
        assert_eq!(sorted_round(&prefixes[0..3]), vec!["d0", "d1", "d2"]);
        assert_eq!(sorted_round(&prefixes[3..6]), vec!["d0", "d1", "d2"]);
        // Every album belongs to some direction window; no duplicates.
        let ids: HashSet<String> = row.iter().map(|a| a.id.clone()).collect();
        assert_eq!(ids.len(), row.len());
        // Seeded stability and cross-seed rotation.
        let again = quota_select(&windows, 2, 42);
        let other = quota_select(&windows, 2, 43);
        let mut want: Vec<&str> = ids.iter().map(String::as_str).collect();
        want.sort();
        let mut got: Vec<&str> = again.iter().map(|a| a.id.as_str()).collect();
        got.sort();
        assert_eq!(want, got, "same seed must reproduce the row");
        assert!(!row.is_empty() && !other.is_empty());
    }

    #[test]
    fn quota_select_handles_empty_and_thin_directions() {
        let windows = vec![Vec::new(), vec![mk_album("only", "Solo")]];
        let row = quota_select(&windows, 2, 7);
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].id, "only");
        assert!(quota_select(&[], 2, 7).is_empty());
    }

    #[test]
    fn spread_selection_anchors_away_from_recent_listening() {
        // With a recent-listening centroid, the first pick must be the cluster farthest
        // from it, and the center closest to current listening loses entirely.
        let a = vec![1.0, 0.0, 0.0]; // near current listening
        let b = vec![0.0, 1.0, 0.0];
        let c = vec![0.0, 0.0, 1.0];
        let centers = vec![
            mk_center(1.0, a.clone()),
            mk_center(1.0, b),
            mk_center(1.0, c),
        ];
        let recent = vec![0.95, 0.05, 0.0]; // sits on top of `a`
        let chosen = select_spread_centroids(&centers, 2, Some(&recent));
        assert_eq!(chosen.len(), 2);
        assert!(
            !chosen.contains(&a),
            "current-listening cluster must not anchor"
        );
        assert!(chosen.contains(&vec![0.0, 1.0, 0.0]));
        assert!(chosen.contains(&vec![0.0, 0.0, 1.0]));
    }

    #[test]
    fn spread_selection_handles_fewer_centers_zero_vectors_and_empty() {
        let centers = vec![
            mk_center(0.5, vec![1.0, 0.0]),
            mk_center(0.5, vec![0.0, 0.0]), // degenerate: filtered out
        ];
        let chosen = select_spread_centroids(&centers, 3, None);
        assert_eq!(chosen, vec![vec![1.0, 0.0]]);
        assert!(select_spread_centroids(&[], 3, None).is_empty());
        assert!(select_spread_centroids(&centers, 0, None).is_empty());
    }
}
