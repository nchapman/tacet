//! Daily Picks — one album row that rotates every day.
//!
//! v1 pipeline, modeled on the unified Similar and Radio paths:
//! 1. Seed a `tacet-rec` query from recent completed plays (recency-weighted). With little or
//!    no history, fall back to a library-centroid seed so brand-new users still get picks.
//! 2. Score the full local album index against the query (offline-safe) and merge Qobuz
//!    similar-album candidates anchored on the most recently played albums when connected.
//! 3. Rank with the shared fusion scoring, suppress albums played in the last few days,
//!    cap one album per artist, and apply a small date-seeded jitter so the row reshuffles
//!    daily but is stable within a day.
//!
//! Degrades gracefully: no engine → daily-shuffled library rediscovery; no Qobuz → local pool.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use std::hash::{Hash, Hasher};
use tacet_rec::{EntityTable, RecommenderEngine, RerankOptions, SeedSpec, SeedType};
use tokio::sync::Mutex;

use crate::library::{Album, Catalog};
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
/// Minimum history seeds before we trust history over the library centroid.
const MIN_HISTORY_SEEDS: usize = 3;
/// Library albums contributing seeds in the no-history fallback.
const MAX_LIBRARY_SEEDS: usize = 40;
/// Recency half-life (days) for history seed weights.
const SEED_HALF_LIFE_DAYS: f64 = 14.0;
/// Albums with a completed play inside this window are suppressed from the row.
const RECENT_PLAY_SUPPRESS_HOURS: i64 = 72;
/// Matches the Similar Albums candidate filter so short releases behave identically.
const MIN_ALBUM_TRACKS: i32 = 4;
/// Most recently played albums used as anchors for Qobuz similar-album fetches.
const QOBUZ_ANCHOR_LIMIT: usize = 2;
const QOBUZ_HOT_TIMEOUT: Duration = Duration::from_secs(3);
/// Multiplicative score jitter amplitude; keeps daily ordering stable but reshuffles ties.
const DAILY_JITTER: f32 = 0.04;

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
    /// `tacet-rec` seeds built from recency-weighted history tracks.
    history_seeds: Vec<SeedSpec>,
    /// Album IDs played within the suppression window (excluded from picks and anchors).
    suppressed_album_ids: HashSet<String>,
    /// Newest-first album IDs from history, used as Qobuz anchors.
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

/// Deterministic per-day jitter in `[-DAILY_JITTER, DAILY_JITTER]` derived from the album id,
/// so ordering never depends on HashMap iteration order or input sequence.
fn daily_jitter(album_id: &str, date_seed: u64) -> f32 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "tacet-daily-jitter".hash(&mut hasher);
    album_id.hash(&mut hasher);
    date_seed.hash(&mut hasher);
    let unit = (hasher.finish() % 20_001) as f32 / 10_000.0 - 1.0; // [-1, 1]
    unit * DAILY_JITTER
}

/// Sort by score (with deterministic date-seeded jitter and album-id tie-breaks), cap one
/// album per artist, allow same-artist albums to backfill, and cap at `limit`. Pure so it is
/// directly testable and independent of candidate map ordering.
pub fn select_daily_picks(scored: &mut [(Album, f32)], limit: usize, date_seed: u64) -> Vec<Album> {
    for (album, score) in scored.iter_mut() {
        *score *= 1.0 + daily_jitter(&album.id, date_seed);
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.id.cmp(&b.0.id)));

    let mut out = Vec::with_capacity(limit);
    let mut seen_artists: HashSet<String> = HashSet::new();
    let mut deferred_same_artist: Vec<Album> = Vec::new();
    for (alb, _) in scored.iter_mut() {
        if out.len() >= limit {
            break;
        }
        let ak = crate::recommend::dedup::artist_spacing_key(&alb.artist);
        if !ak.is_empty() && !seen_artists.insert(ak) {
            deferred_same_artist.push(alb.clone());
            continue;
        }
        out.push(alb.clone());
    }
    if out.len() < limit {
        for alb in deferred_same_artist.into_iter().take(limit - out.len()) {
            out.push(alb);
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
fn collect_pick_seeds(catalog: &Catalog, engine: Option<&RecommenderEngine>) -> PickSeeds {
    let now = Utc::now();
    let suppress_since = now - chrono::Duration::hours(RECENT_PLAY_SUPPRESS_HOURS);

    let (events, _) = catalog
        .play_history(
            HISTORY_EVENT_LIMIT,
            0,
            Some(crate::library::PlayOutcome::Completed),
            None,
        )
        .unwrap_or_default();

    let mut suppressed_album_ids = HashSet::new();
    let mut anchor_album_ids: Vec<String> = Vec::new();
    let mut seed_tracks: Vec<(crate::library::Track, f64)> = Vec::new();
    let mut seen_tracks: HashSet<String> = HashSet::new();
    let mut seen_anchors: HashSet<String> = HashSet::new();

    // play_history returns newest-first.
    for ev in &events {
        let album_id = ev.album_id.trim();
        if !album_id.is_empty() {
            if ev.played_at >= suppress_since {
                suppressed_album_ids.insert(album_id.to_string());
            }
            if seen_anchors.insert(album_id.to_string()) {
                anchor_album_ids.push(album_id.to_string());
            }
        }
        if seed_tracks.len() < MAX_HISTORY_SEEDS
            && seen_tracks.insert(ev.track_id.clone())
            && let Some(track) = catalog.track(&ev.track_id)
        {
            seed_tracks.push((track, recency_weight(ev.played_at, now)));
        }
    }

    let history_seeds = engine
        .map(|eng| seed_specs_from_tracks(eng, &seed_tracks))
        .unwrap_or_default();

    anchor_album_ids.truncate(QOBUZ_ANCHOR_LIMIT);
    PickSeeds {
        history_seeds,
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

/// Merge Qobuz similar-album candidates anchored on the most recently played albums.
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
        // Anchors are recent listens: never recommend an anchor back.
        if suppressed.contains(anchor_id) {
            continue;
        }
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

/// Build one day's picks. Returns items plus which signals contributed.
pub async fn build_daily_picks(
    svc: &RecommendService,
    limit: usize,
    today: NaiveDate,
) -> DailyPicksResponse {
    let date = today.format("%Y-%m-%d").to_string();
    let engine = svc.engine();
    let catalog = &svc.catalog;

    let seeds = collect_pick_seeds(catalog, engine.as_deref());

    // No recommender: fall back to a daily-shuffled library rediscovery row.
    let Some(engine) = engine else {
        let (albums, _) = catalog
            .query_albums(&crate::library::AlbumFilter {
                limit: 200,
                ..Default::default()
            })
            .unwrap_or_default();
        let mut scored: Vec<(Album, f32)> = albums
            .into_iter()
            .filter(|a| a.available && !seeds.suppressed_album_ids.contains(&a.id))
            .map(|a| (a, 1.0))
            .collect();
        let items = select_daily_picks(&mut scored, limit, daily_rng_seed(&date));
        return DailyPicksResponse {
            date,
            items,
            signals: vec!["library".to_string()],
        };
    };

    let using_history = seeds.history_seeds.len() >= MIN_HISTORY_SEEDS;
    let seed_specs = if using_history {
        seeds.history_seeds.clone()
    } else {
        collect_library_seeds(catalog, &engine)
    };
    if seed_specs.is_empty() {
        return DailyPicksResponse {
            date,
            items: Vec::new(),
            signals: Vec::new(),
        };
    }
    let Some(query) = engine.resolve_query(&seed_specs, &[]) else {
        return DailyPicksResponse {
            date,
            items: Vec::new(),
            signals: Vec::new(),
        };
    };

    let mut signals = Vec::new();
    if using_history {
        signals.push("history".to_string());
    } else {
        signals.push("library".to_string());
    }
    signals.push("recommender".to_string());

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
    }

    let mut scored: Vec<(Album, f32)> = cands
        .into_values()
        .map(|c| {
            let r = rank_score(&c.signal, true);
            (c.album, r.score)
        })
        .collect();
    let items = select_daily_picks(&mut scored, limit, daily_rng_seed(&date));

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

        if let Some(hit) = self.cache.lock().await.as_ref()
            && hit.date == date
            && hit.generation == generation
            && hit.limit == limit
        {
            return Arc::clone(&hit.resp);
        }

        let resp = Arc::new(build_daily_picks(&self.recommend, limit, today).await);
        *self.cache.lock().await = Some(CachedPicks {
            date,
            generation,
            limit,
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
        let mut a1 = albums.clone();
        let run_a = ids(select_daily_picks(&mut a1, 6, daily_rng_seed("2026-12-10")));
        let mut a2 = albums.clone();
        let run_a_again = ids(select_daily_picks(&mut a2, 6, daily_rng_seed("2026-12-10")));
        assert_eq!(run_a, run_a_again);

        let mut b1 = albums;
        let run_b = ids(select_daily_picks(&mut b1, 6, daily_rng_seed("2026-12-11")));
        assert_ne!(run_a, run_b, "jitter should rotate the row across days");
    }

    #[test]
    fn selection_does_not_depend_on_input_order() {
        // Candidates arrive from HashMaps whose iteration order varies between builds;
        // jitter and tie-breaks must be keyed on album id, not position.
        let albums: Vec<(Album, f32)> = (0..12)
            .map(|i| {
                (
                    mk_album(&format!("a{i}"), &format!("Artist {i}")),
                    if i % 3 == 0 { 1.0 } else { 0.5 },
                )
            })
            .collect();
        let ids = |runs: Vec<Album>| runs.into_iter().map(|a| a.id).collect::<Vec<_>>();
        let seed = daily_rng_seed("2026-12-10");

        let mut forward = albums.clone();
        let out_forward = ids(select_daily_picks(&mut forward, 6, seed));

        let mut reversed: Vec<(Album, f32)> = albums.into_iter().rev().collect();
        let out_reversed = ids(select_daily_picks(&mut reversed, 6, seed));

        assert_eq!(out_forward, out_reversed);
    }

    #[test]
    fn selection_caps_one_album_per_artist_and_backfills() {
        let mut scored: Vec<(Album, f32)> = vec![
            (mk_album("a1", "Same Artist"), 1.0),
            (mk_album("a2", "Same Artist"), 0.9),
            (mk_album("a3", "Other Artist"), 0.8),
            (mk_album("a4", "Third Artist"), 0.7),
        ];
        let out = select_daily_picks(&mut scored, 3, 7);
        assert_eq!(out.len(), 3);
        // Same-artist duplicate is deferred, and all distinct artists make the row.
        let artists: HashSet<String> = out.iter().map(|a| a.artist.clone()).collect();
        assert_eq!(artists.len(), 3);
    }

    #[test]
    fn selection_handles_empty_and_tiny_inputs() {
        let mut empty: Vec<(Album, f32)> = Vec::new();
        assert!(select_daily_picks(&mut empty, 6, 1).is_empty());
        let mut one = vec![(mk_album("a1", "A"), 1.0)];
        let out = select_daily_picks(&mut one, 6, 1);
        assert_eq!(out.len(), 1);
    }
}
