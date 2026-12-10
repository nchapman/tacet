//! Daily Picks — one album row that rotates every day.
//!
//! Pipeline, modeled on the unified Similar and Radio paths:
//! 1. Seed a `tacet-rec` query from recent completed plays, aggregated per track so repeat
//!    listens compound (recency half-life weighted). With too little history, use the cached
//!    whole-library `TasteProfile` so brand-new users still get taste-shaped picks; only
//!    without a profile do we fall back to a library-centroid seed.
//! 2. Score the full local album index against the query (offline-safe) and merge Qobuz
//!    similar-album candidates anchored on the most recently played albums when connected.
//!    Qobuz arrivals are scored against the same query so they compete on one scale.
//! 3. Rank with the shared fusion scoring, suppress any album played in the last few days
//!    (any outcome), cap one album per artist, and sample the row from a deeper pool with a
//!    date-seeded RNG so membership visibly rotates daily but stays stable within a day.
//!
//! Degrades gracefully: no engine → daily-sampled library rediscovery; no Qobuz → local pool.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use rand::RngExt;
use rand::SeedableRng;
use serde::Serialize;
use std::hash::{Hash, Hasher};
use tacet_rec::{EntityTable, RecommenderEngine, RerankOptions, ResolvedQuery, SeedSpec, SeedType};
use tokio::sync::Mutex;

use crate::library::{Album, Catalog, PlayOutcome, Track};
use crate::recommend::RecommendService;
use crate::recommend::fusion::{RankSignal, rank_score};
use crate::recommend::local_candidates::{score_local_index, top_k_positions};
use crate::recommend::local_index::{resolve_album_row, resolve_artist_row, resolve_track_row};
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
/// Matches the Similar Albums candidate filter so short releases behave identically.
const MIN_ALBUM_TRACKS: i32 = 4;
/// Most recently completed-played albums used as anchors for Qobuz similar-album fetches.
/// These are query seeds, not recommendations — suppression does not apply to them.
const QOBUZ_ANCHOR_LIMIT: usize = 2;
const QOBUZ_HOT_TIMEOUT: Duration = Duration::from_secs(3);
/// Pool depth multiplier: the row is sampled from the top `limit * POOL_DEPTH` candidates so
/// daily rotation is visible while quality stays bounded by the cutoff.
const POOL_DEPTH: usize = 3;
/// Rank-decay temperature for sampling weights: pool position `i` gets weight `exp(-i/TAU)`.
const SAMPLE_TAU: f64 = 6.0;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPicksResponse {
    /// UTC date (YYYY-MM-DD) the picks were generated for.
    pub date: String,
    pub items: Vec<Album>,
    pub signals: Vec<String>,
}

/// Seeding inputs gathered from listening history.
struct PickSeeds {
    /// Recency-weighted history tracks, heaviest first (converted to `SeedSpec`s with the engine).
    seed_tracks: Vec<(Track, f64)>,
    /// Distinct albums behind `seed_tracks`.
    seed_album_count: usize,
    /// Album IDs played (any outcome) within the suppression window; excluded from picks.
    suppressed_album_ids: HashSet<String>,
    /// Newest-first album IDs from completed plays, used as Qobuz anchors.
    anchor_album_ids: Vec<String>,
}

struct AlbumCand {
    album: Album,
    signal: RankSignal,
}

/// Deterministic per-day RNG seed derived from the UTC date.
fn daily_rng_seed(date: &str) -> u64 {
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

/// Gather history seeds, suppression set, and Qobuz anchors from recent play events.
/// Seeds aggregate recency-weighted completed plays per track so repeat listens compound;
/// suppression covers any outcome (an album bailed on yesterday should not resurface today).
fn collect_pick_seeds(catalog: &Catalog) -> PickSeeds {
    let now = Utc::now();
    let suppress_since = now - chrono::Duration::hours(RECENT_PLAY_SUPPRESS_HOURS);

    let (events, _) = catalog
        .play_history(HISTORY_EVENT_LIMIT, 0, None, None)
        .unwrap_or_default();

    let mut suppressed_album_ids = HashSet::new();
    let mut anchor_album_ids: Vec<String> = Vec::new();
    let mut track_weights: HashMap<String, (Track, f64)> = HashMap::new();
    let mut seen_anchors: HashSet<String> = HashSet::new();

    // play_history returns newest-first.
    for ev in &events {
        let album_id = ev.album_id.trim();
        if !album_id.is_empty() {
            if ev.played_at >= suppress_since {
                suppressed_album_ids.insert(album_id.to_string());
            }
            if ev.outcome == PlayOutcome::Completed && seen_anchors.insert(album_id.to_string()) {
                anchor_album_ids.push(album_id.to_string());
            }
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

    anchor_album_ids.truncate(QOBUZ_ANCHOR_LIMIT);
    PickSeeds {
        seed_tracks,
        seed_album_count,
        suppressed_album_ids,
        anchor_album_ids,
    }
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

/// Merge Qobuz similar-album candidates anchored on the most recently played albums. Anchors
/// are query seeds — deliberately *not* filtered by suppression, since the whole point is to
/// explore around what the user listens to now; suppression applies to returned items only.
async fn merge_qobuz_album_cands(
    svc: &RecommendService,
    anchors: &[String],
    suppressed: &HashSet<String>,
    limit: usize,
    cands: &mut HashMap<String, AlbumCand>,
) -> bool {
    let Some(qb) = svc.connected_qobuz() else {
        return false;
    };
    let mut merged = false;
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
            if key == "|" {
                continue;
            }
            cands.entry(key).or_insert_with(|| AlbumCand {
                album: alb,
                signal: RankSignal {
                    qobuz_rank: Some(rank),
                    ..Default::default()
                },
            });
            merged = true;
        }
    }
    merged
}

/// Score merged candidates that lack a `rec_z` (Qobuz arrivals) against the same query so they
/// compete on one scale with local index hits instead of the damped rank fallback. Exact
/// release group first, artist fallback — mirroring the unified Similar Albums rerank pass.
fn score_unscored_cands(
    engine: &RecommenderEngine,
    query: &ResolvedQuery,
    opts: &RerankOptions,
    cands: &mut HashMap<String, AlbumCand>,
) {
    let mut keys: Vec<String> = cands
        .iter()
        .filter(|(_, c)| c.signal.rec_z.is_none())
        .map(|(k, _)| k.clone())
        .collect();
    keys.sort(); // deterministic pool positions regardless of HashMap iteration order

    let mut alb_pos = Vec::new();
    let mut alb_rows = Vec::new();
    let mut art_pos = Vec::new();
    let mut art_rows = Vec::new();
    for (pos, key) in keys.iter().enumerate() {
        let alb = &cands[key].album;
        if let Some((_, row, _)) = resolve_album_row(engine, alb) {
            alb_pos.push(pos);
            alb_rows.push(row);
        } else if let Some((_, row, _)) = resolve_artist_row(engine, &alb.artist, &alb.mb_artist_id)
        {
            art_pos.push(pos);
            art_rows.push(row);
        }
    }
    let mut scores = vec![f32::NEG_INFINITY; keys.len()];
    score_local_index(
        engine,
        EntityTable::ReleaseGroup,
        &alb_rows,
        &alb_pos,
        &art_rows,
        &art_pos,
        query,
        opts,
        &mut scores,
    );
    for (pos, key) in keys.iter().enumerate() {
        if scores[pos].is_finite()
            && let Some(c) = cands.get_mut(key)
        {
            c.signal.rec_z = Some(scores[pos]);
        }
    }
}

/// Build one day's picks. Returns items plus which signals contributed.
pub async fn build_daily_picks(
    svc: &RecommendService,
    limit: usize,
    today: NaiveDate,
) -> DailyPicksResponse {
    let date = today.format("%Y-%m-%d").to_string();
    let engine = svc.engine();
    let catalog = &svc.catalog;

    let seeds = collect_pick_seeds(catalog);

    // No recommender: fall back to a daily-sampled library rediscovery row.
    let Some(engine) = engine else {
        let (albums, _) = catalog
            .query_albums(&crate::library::AlbumFilter {
                limit: 200,
                ..Default::default()
            })
            .unwrap_or_default();
        // Uniform date-seeded scores stand in for model scores so the sampled pool
        // spans the whole library instead of degenerating into album-id order.
        let mut rng = rand::rngs::StdRng::seed_from_u64(daily_rng_seed(&date));
        let mut scored: Vec<(Album, f32)> = albums
            .into_iter()
            .filter(|a| a.available && !seeds.suppressed_album_ids.contains(&a.id))
            .map(|a| (a, rng.random::<f32>()))
            .collect();
        let items = select_daily_picks(&mut scored, limit, &mut rng);
        return DailyPicksResponse {
            date,
            items,
            signals: vec!["library".to_string()],
        };
    };

    // Query ladder: history seeds → whole-library TasteProfile → library centroid.
    let history_seeds = seed_specs_from_tracks(&engine, &seeds.seed_tracks);
    let using_history =
        history_seeds.len() >= MIN_HISTORY_SEEDS && seeds.seed_album_count >= MIN_HISTORY_ALBUMS;
    let profile = svc.taste_profile();
    let library_centroid = || {
        let seed_specs = collect_library_seeds(catalog, &engine);
        (!seed_specs.is_empty())
            .then(|| engine.resolve_query(&seed_specs, &[]))
            .flatten()
    };
    let (query, taste_signal) = if using_history {
        (engine.resolve_query(&history_seeds, &[]), "history")
    } else if let Some(pq) = profile
        .as_deref()
        .and_then(|p| engine.resolve_profile_query(p, &[]).ok().flatten())
    {
        (Some(pq), "taste")
    } else {
        // A degenerate or unresolvable profile must not dead-end the ladder; fall
        // through to library-centroid seeds rather than shipping an empty row.
        (library_centroid(), "library")
    };
    let Some(query) = query else {
        return DailyPicksResponse {
            date,
            items: Vec::new(),
            signals: Vec::new(),
        };
    };

    let mut signals = vec![taste_signal.to_string(), "recommender".to_string()];

    let opts = rerank_options_with_profile(svc.taste_profile().as_deref());
    let mut cands = collect_local_album_cands(
        svc,
        &engine,
        &query,
        &opts,
        &seeds.suppressed_album_ids,
        limit.saturating_mul(4).max(24),
    );

    if merge_qobuz_album_cands(
        svc,
        &seeds.anchor_album_ids,
        &seeds.suppressed_album_ids,
        limit,
        &mut cands,
    )
    .await
    {
        signals.push("qobuz".to_string());
        // Put Qobuz arrivals on the same scale so they can compete with local hits.
        score_unscored_cands(&engine, &query, &opts, &mut cands);
    }

    let mut scored: Vec<(Album, f32)> = cands
        .into_values()
        .map(|c| {
            let r = rank_score(&c.signal, true);
            (c.album, r.score)
        })
        .collect();
    let mut rng = rand::rngs::StdRng::seed_from_u64(daily_rng_seed(&date));
    let items = select_daily_picks(&mut scored, limit, &mut rng);

    DailyPicksResponse {
        date,
        items,
        signals,
    }
}

/// Caches one build per `(date, catalog generation, limit)` so repeat requests are instant
/// and the row stays stable within a UTC day.
pub struct DailyPicksService {
    recommend: Arc<RecommendService>,
    cache: Mutex<Option<CachedPicks>>,
}

struct CachedPicks {
    date: String,
    generation: u64,
    limit: usize,
    /// Whether the recommender engine was loaded when this row was built; a row produced
    /// before the bundle finished loading must not persist once the engine is ready.
    engine_ready: bool,
    resp: Arc<DailyPicksResponse>,
}

impl DailyPicksService {
    pub fn new(recommend: Arc<RecommendService>) -> Self {
        Self {
            recommend,
            cache: Mutex::new(None),
        }
    }

    pub async fn picks(&self, limit: usize) -> Arc<DailyPicksResponse> {
        let today = Utc::now().date_naive();
        let date = today.format("%Y-%m-%d").to_string();
        let generation = self.recommend.catalog.catalog_generation();
        let engine_ready = self.recommend.engine().is_some();

        if let Some(hit) = self.cache.lock().await.as_ref()
            && hit.date == date
            && hit.generation == generation
            && hit.limit == limit
            && hit.engine_ready == engine_ready
        {
            return Arc::clone(&hit.resp);
        }

        let resp = Arc::new(build_daily_picks(&self.recommend, limit, today).await);
        *self.cache.lock().await = Some(CachedPicks {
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
}
