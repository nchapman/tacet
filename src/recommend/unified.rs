//! Unified recommendation pipelines for Albums, Artists, Tracks, and Vibe prompts.
//!
//! Each pipeline gathers a reasonable candidate pool from the local library (`tacet-rec`
//! local index + `SonicIndex`) and Qobuz Pattern 1 endpoints, then lets `tacet-rec`
//! rerank the entire pool uniformly (with optional additive boosts and graceful Sonic /
//! Qobuz rank fallback for items `tacet-rec` cannot score).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::Serialize;
use tacet_rec::{
    ColdRecordingSeed, EntityTable, RecommenderEngine, RecordingRecommendOptions, RerankOptions,
    ResolvedQuery, SeedSpec, SeedType,
};

use crate::library::{Album, AlbumFilter, Catalog, SOURCE_LOCAL, SOURCE_TYPE_LOCAL, Track};
use crate::sonic::{MODEL_VERSION, SonicIndex};

use super::RecommendService;
use super::fusion::{RankSignal, norm_key, rank_score, z_score};
use super::local_index::{
    CONF_GENRE_FALLBACK, CONF_TIER0_MBID, CONF_TIER3_ACAREC, LocalRecIndex, resolve_album_row,
    resolve_artist_row, resolve_genre_fallback, resolve_track_row,
};
use super::resolver::{
    TrackLookupReq, hydrate_tracks, resolve_cached_qobuz_album_id, resolve_cached_qobuz_artist_id,
};

const QOBUZ_HOT_TIMEOUT: Duration = Duration::from_secs(3);

/// Ranking mode for Similar Albums / Artists / Tracks views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SimilarMode {
    /// Unified pool (local + Qobuz) reranked by `tacet-rec`.
    #[default]
    Smart,
    /// Pure local `SonicIndex` acoustic similarity.
    Sonic,
    /// Raw Qobuz similar/radio results in Qobuz's native order.
    Qobuz,
}

impl SimilarMode {
    pub fn parse(raw: Option<&str>) -> Result<Self, &'static str> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("smart") => Ok(Self::Smart),
            Some("sonic") => Ok(Self::Sonic),
            Some("qobuz") => Ok(Self::Qobuz),
            _ => Err("mode must be one of: smart, sonic, qobuz"),
        }
    }
}

fn build_available_modes(has_sonic: bool, has_qobuz: bool) -> Vec<&'static str> {
    let mut modes = vec!["smart"];
    if has_sonic {
        modes.push("sonic");
    }
    if has_qobuz {
        modes.push("qobuz");
    }
    modes
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedArtistItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qobuz_id: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artwork_url: String,
    pub in_library: bool,
    pub album_count: i32,
    pub track_count: i32,
    pub score: f32,
    pub sources: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedTrackItem {
    pub track: Track,
    pub score: f32,
    pub sources: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedAlbumsResponse {
    pub items: Vec<Album>,
    pub signals: Vec<&'static str>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_modes: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedArtistsResponse {
    pub items: Vec<UnifiedArtistItem>,
    pub signals: Vec<&'static str>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_modes: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedTracksResponse {
    pub items: Vec<UnifiedTrackItem>,
    pub signals: Vec<&'static str>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_modes: Vec<&'static str>,
}

/// Resolved `tacet-rec` query + seed confidence + original seed specs for ANN calls.
pub(crate) struct RecQuerySeed {
    pub query: ResolvedQuery,
    pub conf: f32,
    pub seeds: Vec<SeedSpec>,
    pub cold: Vec<ColdRecordingSeed>,
}

pub(crate) fn build_album_rec_query(
    engine: &RecommenderEngine,
    alb: &Album,
) -> Option<RecQuerySeed> {
    if let Some((mbid, _, conf)) = resolve_album_row(engine, alb) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::ReleaseGroup,
            value: mbid,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    if let Some((mbid, _, conf)) = resolve_artist_row(engine, &alb.artist, &alb.mb_artist_id) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Artist,
            value: mbid,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf: conf * 0.70,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    if let Some(genre) = resolve_genre_fallback(engine, &alb.genre) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Genre,
            value: genre,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf: CONF_GENRE_FALLBACK,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    None
}

pub(crate) fn build_artist_rec_query(
    engine: &RecommenderEngine,
    name: &str,
    mb_artist_id: &str,
    genre_hint: &str,
) -> Option<RecQuerySeed> {
    if let Some((mbid, _, conf)) = resolve_artist_row(engine, name, mb_artist_id) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Artist,
            value: mbid,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    if let Some(genre) = resolve_genre_fallback(engine, genre_hint) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Genre,
            value: genre,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf: CONF_GENRE_FALLBACK,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    None
}

pub(crate) fn build_track_rec_query(
    engine: &RecommenderEngine,
    track: &Track,
) -> Option<RecQuerySeed> {
    if let Some((mbid, _, conf)) = resolve_track_row(engine, track) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Recording,
            value: mbid,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    // Tier 3 cold start: project via ACARec metadata ONLY (audio_features = None).
    if engine.has_acarec() && !track.artist.trim().is_empty() && !track.title.trim().is_empty() {
        let genres: Vec<String> = track
            .genre
            .split([';', '/', ','])
            .map(str::trim)
            .filter(|s| s.len() >= 2)
            .map(String::from)
            .collect();
        let cold = vec![ColdRecordingSeed {
            artist_mbid: (!track.mb_artist_id.trim().is_empty())
                .then(|| track.mb_artist_id.trim().to_string()),
            artist_name: Some(track.artist.trim().to_string()),
            title: Some(track.title.trim().to_string()),
            genres,
            duration_ms: (track.duration_sec > 0).then(|| f64::from(track.duration_sec) * 1000.0),
            release_year: (track.year > 1900).then_some(track.year),
            explicit: None,
            audio_features: None,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&[], &cold) {
            return Some(RecQuerySeed {
                query,
                conf: CONF_TIER3_ACAREC,
                seeds: Vec::new(),
                cold,
            });
        }
    }
    if let Some((mbid, _, conf)) = resolve_artist_row(engine, &track.artist, &track.mb_artist_id) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Artist,
            value: mbid,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf: conf * 0.65,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    if let Some(genre) = resolve_genre_fallback(engine, &track.genre) {
        let seeds = vec![SeedSpec {
            entity_type: SeedType::Genre,
            value: genre,
            weight: 1.0,
        }];
        if let Some(query) = engine.resolve_query(&seeds, &[]) {
            return Some(RecQuerySeed {
                query,
                conf: CONF_GENRE_FALLBACK,
                seeds,
                cold: Vec::new(),
            });
        }
    }
    None
}

fn album_dedupe_key(a: &Album) -> String {
    format!("{}|{}", norm_key(&a.artist), norm_key(&a.title))
}

fn track_dedupe_key(t: &Track) -> String {
    format!("{}|{}", norm_key(&t.artist), norm_key(&t.title))
}

fn is_self_artist(
    engine: Option<&RecommenderEngine>,
    seed_artist: &str,
    cand_artist: &str,
) -> bool {
    let sa = norm_key(seed_artist);
    let ca = norm_key(cand_artist);
    if sa.is_empty() || ca.is_empty() {
        return false;
    }
    if sa == ca {
        return true;
    }
    engine.is_some_and(|e| e.is_self_alias(seed_artist, cand_artist))
}

// ---------------------------------------------------------------------------
// Unified Similar Albums
// ---------------------------------------------------------------------------

struct AlbumCand {
    album: Album,
    signal: RankSignal,
}

pub async fn similar_albums(
    svc: &RecommendService,
    album_id: &str,
    limit: usize,
    mode: SimilarMode,
) -> UnifiedAlbumsResponse {
    let seed = match resolve_seed_album(svc, album_id).await {
        Some(a) => a,
        None => {
            return UnifiedAlbumsResponse {
                items: Vec::new(),
                signals: Vec::new(),
                available_modes: Vec::new(),
            };
        }
    };

    let seed_key = album_dedupe_key(&seed);
    let has_qobuz = svc.connected_qobuz().is_some();
    let has_sonic = !svc.sonic.is_empty()
        && seed.source == SOURCE_LOCAL
        && svc
            .catalog
            .sonic_track_groups(MODEL_VERSION)
            .map(|rows| rows.iter().any(|(_, alb_id, _)| alb_id == &seed.id))
            .unwrap_or(false);
    let available_modes = build_available_modes(has_sonic, has_qobuz);

    if mode == SimilarMode::Qobuz {
        return similar_albums_qobuz(svc, &seed, &seed_key, limit, available_modes).await;
    }

    let mut signals_used: Vec<&'static str> = Vec::new();
    let mut cands: HashMap<String, AlbumCand> = HashMap::new();
    let engine = (mode == SimilarMode::Smart).then(|| svc.engine()).flatten();
    let local_idx = (mode == SimilarMode::Smart)
        .then(|| svc.local_index())
        .flatten();
    let rec_seed = engine
        .as_deref()
        .and_then(|eng| build_album_rec_query(eng, &seed));
    if rec_seed.is_some() {
        signals_used.push("recommender");
    }

    if let (Some(eng), Some(lidx), Some(rq)) =
        (engine.as_deref(), local_idx.as_deref(), rec_seed.as_ref())
    {
        collect_local_rec_albums(&svc.catalog, eng, lidx, rq, &seed.id, &seed_key, &mut cands);
    }
    if collect_sonic_albums(
        &svc.catalog,
        &svc.sonic,
        &seed.id,
        &seed_key,
        limit * 3,
        &mut cands,
    ) {
        signals_used.push("sonic");
    }
    if mode == SimilarMode::Smart
        && let Some(qb) = svc.connected_qobuz()
    {
        let qobuz_items = fetch_qobuz_similar_albums(&svc.catalog, qb, &seed, limit * 2).await;
        if !qobuz_items.is_empty() {
            signals_used.push("qobuz");
            merge_qobuz_albums(qobuz_items, &seed.id, &seed_key, &mut cands);
        }
    }

    let items = rerank_and_cap_albums(
        cands,
        engine.as_deref(),
        rec_seed.as_ref(),
        &seed.artist,
        limit,
    );
    UnifiedAlbumsResponse {
        items,
        signals: signals_used,
        available_modes,
    }
}

async fn similar_albums_qobuz(
    svc: &RecommendService,
    seed: &Album,
    seed_key: &str,
    limit: usize,
    available_modes: Vec<&'static str>,
) -> UnifiedAlbumsResponse {
    let mut items = Vec::new();
    let mut signals = Vec::new();
    if let Some(qb) = svc.connected_qobuz() {
        let qobuz_items = fetch_qobuz_similar_albums(&svc.catalog, qb, seed, limit * 2).await;
        if !qobuz_items.is_empty() {
            signals.push("qobuz");
            let mut seen = HashSet::new();
            for alb in qobuz_items {
                if alb.id == seed.id {
                    continue;
                }
                let key = album_dedupe_key(&alb);
                if key == seed_key || key == "|" || !seen.insert(key) {
                    continue;
                }
                items.push(alb);
                if items.len() >= limit {
                    break;
                }
            }
        }
    }
    UnifiedAlbumsResponse {
        items,
        signals,
        available_modes,
    }
}

async fn resolve_seed_album(svc: &RecommendService, album_id: &str) -> Option<Album> {
    if let Some(alb) = svc.catalog.album(album_id) {
        return Some(alb);
    }
    if let Some(raw) = album_id.strip_prefix("qobuz:")
        && let Some(qb) = svc.connected_qobuz()
    {
        return tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qb.get_album(raw))
            .await
            .ok()
            .and_then(Result::ok);
    }
    None
}

fn collect_local_rec_albums(
    catalog: &Catalog,
    engine: &RecommenderEngine,
    lidx: &LocalRecIndex,
    rq: &RecQuerySeed,
    seed_id: &str,
    seed_key: &str,
    cands: &mut HashMap<String, AlbumCand>,
) {
    if lidx.album_row_list.is_empty() {
        return;
    }
    let rows: Vec<usize> = lidx.album_row_list.iter().map(|(_, r, _)| *r).collect();
    let batch = engine.score_table_rows(
        EntityTable::ReleaseGroup,
        &rows,
        &rq.query,
        &RerankOptions::default(),
    );

    let mut scored: Vec<(usize, f32)> = batch
        .scores
        .iter()
        .enumerate()
        .map(|(i, &s)| (i, z_score(s, batch.bg_mean, batch.bg_std)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    for (i, z) in scored.into_iter().take(60) {
        let (ref alb_id, _, _) = lidx.album_row_list[i];
        if alb_id == seed_id {
            continue;
        }
        let Some(alb) = catalog.album(alb_id) else {
            continue;
        };
        let key = album_dedupe_key(&alb);
        if key == seed_key || key == "|" {
            continue;
        }
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.rec_z = Some(z);
                if e.album.source != SOURCE_LOCAL && alb.source == SOURCE_LOCAL {
                    e.album = alb.clone();
                }
            })
            .or_insert_with(|| AlbumCand {
                album: alb,
                signal: RankSignal {
                    rec_z: Some(z),
                    ..Default::default()
                },
            });
    }
}

/// Computes `(mean, std)` over centroid-to-centroid cosine similarities with a conservative
/// `std` floor so small libraries never inflate tiny centroid differences into extreme z-scores.
fn group_centroid_stats(matches: &[(String, f32)]) -> (f32, f32) {
    if matches.len() < 3 {
        return (0.75, 0.15);
    }
    let n = matches.len() as f32;
    let mean = matches.iter().map(|(_, s)| *s).sum::<f32>() / n;
    let var = matches
        .iter()
        .map(|(_, s)| {
            let d = *s - mean;
            d * d
        })
        .sum::<f32>()
        / n;
    (mean, var.sqrt().max(0.10))
}

fn collect_sonic_albums(
    catalog: &Catalog,
    sonic: &SonicIndex,
    seed_id: &str,
    seed_key: &str,
    top_k: usize,
    cands: &mut HashMap<String, AlbumCand>,
) -> bool {
    if sonic.is_empty() {
        return false;
    }
    let Ok(rows) = catalog.sonic_track_groups(MODEL_VERSION) else {
        return false;
    };
    let mut by_album: HashMap<String, Vec<String>> = HashMap::new();
    for (track_id, alb_id, _artist) in rows {
        if !alb_id.is_empty() {
            by_album.entry(alb_id).or_default().push(track_id);
        }
    }
    let group_count = by_album.len();
    if !by_album.contains_key(seed_id) {
        return false;
    }
    // Score against all local album centroids so background stats match centroid-vs-centroid scale
    let all_matches = sonic.similar_groups(&seed_id.to_string(), by_album, group_count.max(1));
    if all_matches.is_empty() {
        return false;
    }
    let (bg_mean, bg_std) = group_centroid_stats(&all_matches);

    for (alb_id, sim) in all_matches.into_iter().take(top_k.max(24)) {
        if alb_id == seed_id {
            continue;
        }
        let Some(alb) = catalog.album(&alb_id) else {
            continue;
        };
        let key = album_dedupe_key(&alb);
        if key == seed_key || key == "|" {
            continue;
        }
        let z = z_score(sim, bg_mean, bg_std);
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.sonic_z = Some(z);
                if e.album.source != SOURCE_LOCAL && alb.source == SOURCE_LOCAL {
                    e.album = alb.clone();
                }
            })
            .or_insert_with(|| AlbumCand {
                album: alb,
                signal: RankSignal {
                    sonic_z: Some(z),
                    ..Default::default()
                },
            });
    }
    true
}

async fn fetch_qobuz_similar_albums(
    catalog: &Catalog,
    qobuz: &crate::qobuz::Client,
    seed: &Album,
    limit: usize,
) -> Vec<Album> {
    let qid = resolve_cached_qobuz_album_id(catalog, qobuz, seed).await;
    if qid.is_empty() {
        return Vec::new();
    }
    match tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qobuz.similar_albums(&qid, limit as i32)).await {
        Ok(Ok(items)) => catalog.prefer_local_albums(items),
        _ => Vec::new(),
    }
}

fn merge_qobuz_albums(
    items: Vec<Album>,
    seed_id: &str,
    seed_key: &str,
    cands: &mut HashMap<String, AlbumCand>,
) {
    for (rank, alb) in items.into_iter().enumerate() {
        if alb.id == seed_id {
            continue;
        }
        let key = album_dedupe_key(&alb);
        if key == seed_key || key == "|" {
            continue;
        }
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.qobuz_rank = Some(e.signal.qobuz_rank.map_or(rank, |prev| prev.min(rank)));
                if e.album.artwork_url.is_empty() && !alb.artwork_url.is_empty() {
                    e.album.artwork_url = alb.artwork_url.clone();
                }
            })
            .or_insert_with(|| AlbumCand {
                album: alb,
                signal: RankSignal {
                    qobuz_rank: Some(rank),
                    ..Default::default()
                },
            });
    }
}

fn rerank_and_cap_albums(
    cands: HashMap<String, AlbumCand>,
    engine: Option<&RecommenderEngine>,
    rec_seed: Option<&RecQuerySeed>,
    seed_artist: &str,
    limit: usize,
) -> Vec<Album> {
    let mut pool: Vec<AlbumCand> = cands.into_values().collect();

    // Score every candidate missing a tacet-rec score uniformly (exact album first, else artist)
    if let (Some(eng), Some(rq)) = (engine, rec_seed) {
        let mut alb_pos = Vec::new();
        let mut alb_rows = Vec::new();
        let mut art_pos = Vec::new();
        let mut art_rows = Vec::new();
        for (i, c) in pool.iter().enumerate() {
            if c.signal.rec_z.is_some() {
                continue;
            }
            if let Some((_, row, _)) = resolve_album_row(eng, &c.album) {
                alb_pos.push(i);
                alb_rows.push(row);
            } else if let Some((_, row, _)) = resolve_artist_row(eng, &c.album.artist, "") {
                art_pos.push(i);
                art_rows.push(row);
            }
        }
        if !alb_rows.is_empty() {
            let batch = eng.score_table_rows(
                EntityTable::ReleaseGroup,
                &alb_rows,
                &rq.query,
                &RerankOptions::default(),
            );
            for (k, &pos) in alb_pos.iter().enumerate() {
                pool[pos].signal.rec_z =
                    Some(z_score(batch.scores[k], batch.bg_mean, batch.bg_std));
            }
        }
        if !art_rows.is_empty() {
            let batch = eng.score_table_rows(
                EntityTable::Artist,
                &art_rows,
                &rq.query,
                &RerankOptions::default(),
            );
            for (k, &pos) in art_pos.iter().enumerate() {
                pool[pos].signal.rec_z =
                    Some(z_score(batch.scores[k], batch.bg_mean, batch.bg_std));
            }
        }
    }

    let rec_active = rec_seed.is_some();
    let seed_ak = norm_key(seed_artist);
    let mut scored: Vec<(Album, f32)> = pool
        .into_iter()
        .map(|c| {
            let r = rank_score(&c.signal, rec_active);
            (c.album, r.score)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    // Exclude the seed artist and cap at 1 album per artist so the shelf surfaces distinct artists
    let mut out = Vec::with_capacity(limit);
    let mut seen_artists: HashSet<String> = HashSet::new();
    let mut deferred_same_artist: Vec<Album> = Vec::new();
    for (alb, _) in scored {
        if out.len() >= limit {
            break;
        }
        let ak = norm_key(&alb.artist);
        if !seed_ak.is_empty() && ak == seed_ak {
            deferred_same_artist.push(alb);
            continue;
        }
        if !ak.is_empty() && !seen_artists.insert(ak) {
            continue;
        }
        out.push(alb);
    }
    if out.len() < limit {
        for alb in deferred_same_artist.into_iter().take(limit - out.len()) {
            out.push(alb);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Unified Similar Artists
// ---------------------------------------------------------------------------

struct ArtistCand {
    name: String,
    qobuz_id: Option<i64>,
    artwork_url: String,
    in_library: bool,
    album_count: i32,
    track_count: i32,
    signal: RankSignal,
}

pub async fn similar_artists(
    svc: &RecommendService,
    artist_name: &str,
    qobuz_artist_id: Option<i64>,
    limit: usize,
    mode: SimilarMode,
) -> UnifiedArtistsResponse {
    let seed_name = artist_name.trim().to_string();
    let local_artists = build_local_artist_meta(&svc.catalog);
    let seed_norm = norm_key(&seed_name);
    let seed_meta = local_artists.get(&seed_norm);
    let seed_mbid = seed_meta.map(|m| m.mb_artist_id.as_str()).unwrap_or("");
    let seed_genre = seed_meta.map(|m| m.genre.as_str()).unwrap_or("");

    let has_qobuz = svc.connected_qobuz().is_some();
    let has_sonic = !svc.sonic.is_empty()
        && !seed_norm.is_empty()
        && svc
            .catalog
            .sonic_track_groups(MODEL_VERSION)
            .map(|rows| rows.iter().any(|(_, _, a)| norm_key(a) == seed_norm))
            .unwrap_or(false);
    let available_modes = build_available_modes(has_sonic, has_qobuz);

    let mut signals_used: Vec<&'static str> = Vec::new();
    let mut cands: HashMap<String, ArtistCand> = HashMap::new();
    let engine = svc.engine();
    let rec_seed = if mode == SimilarMode::Smart {
        engine
            .as_deref()
            .and_then(|eng| build_artist_rec_query(eng, &seed_name, seed_mbid, seed_genre))
    } else {
        None
    };
    if rec_seed.is_some() {
        signals_used.push("recommender");
    }

    if mode == SimilarMode::Smart
        && let (Some(eng), Some(lidx), Some(rq)) = (
            engine.as_deref(),
            svc.local_index().as_deref(),
            rec_seed.as_ref(),
        )
    {
        collect_local_rec_artists(eng, lidx, rq, &seed_name, &local_artists, &mut cands);
    }

    if mode != SimilarMode::Qobuz
        && collect_sonic_artists(
            &svc.catalog,
            &svc.sonic,
            engine.as_deref(),
            &seed_name,
            &local_artists,
            limit * 3,
            &mut cands,
        )
    {
        signals_used.push("sonic");
    }

    if mode != SimilarMode::Sonic
        && let Some(qb) = svc.connected_qobuz()
        && let Some(qid) =
            resolve_cached_qobuz_artist_id(&svc.catalog, qb, &seed_name, qobuz_artist_id).await
        && let Ok(Ok(items)) = tokio::time::timeout(
            QOBUZ_HOT_TIMEOUT,
            qb.similar_artists(qid, (limit * 2) as i32),
        )
        .await
        && !items.is_empty()
    {
        signals_used.push("qobuz");
        merge_qobuz_artists(
            items,
            engine.as_deref(),
            &seed_name,
            &local_artists,
            &mut cands,
        );
    }

    let rerank_eng = (mode == SimilarMode::Smart)
        .then_some(engine.as_deref())
        .flatten();
    let ranked = rerank_artists(cands, rerank_eng, rec_seed.as_ref(), limit);

    UnifiedArtistsResponse {
        items: ranked,
        signals: signals_used,
        available_modes,
    }
}

struct LocalArtistMeta {
    display_name: String,
    artwork_url: String,
    album_count: i32,
    track_count: i32,
    mb_artist_id: String,
    genre: String,
}

fn build_local_artist_meta(catalog: &Catalog) -> HashMap<String, LocalArtistMeta> {
    let albums = catalog
        .query_albums(&AlbumFilter {
            source_type: SOURCE_TYPE_LOCAL.into(),
            limit: 100_000,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();

    let mut out: HashMap<String, LocalArtistMeta> = HashMap::new();
    for a in albums {
        if !a.available || a.artist.trim().is_empty() {
            continue;
        }
        let key = norm_key(&a.artist);
        if key.is_empty() {
            continue;
        }
        out.entry(key)
            .and_modify(|m| {
                m.album_count += 1;
                m.track_count += a.track_count;
                if m.artwork_url.is_empty() && !a.artwork_url.is_empty() {
                    m.artwork_url = a.artwork_url.clone();
                }
                if m.mb_artist_id.is_empty() && !a.mb_artist_id.is_empty() {
                    m.mb_artist_id = a.mb_artist_id.clone();
                }
                if m.genre.is_empty() && !a.genre.is_empty() {
                    m.genre = a.genre.clone();
                }
            })
            .or_insert_with(|| LocalArtistMeta {
                display_name: a.artist.trim().to_string(),
                artwork_url: a.artwork_url,
                album_count: 1,
                track_count: a.track_count,
                mb_artist_id: a.mb_artist_id,
                genre: a.genre,
            });
    }
    out
}

fn collect_local_rec_artists(
    engine: &RecommenderEngine,
    lidx: &LocalRecIndex,
    rq: &RecQuerySeed,
    seed_name: &str,
    local_artists: &HashMap<String, LocalArtistMeta>,
    cands: &mut HashMap<String, ArtistCand>,
) {
    if lidx.artist_row_list.is_empty() {
        return;
    }
    let rows: Vec<usize> = lidx.artist_row_list.iter().map(|(_, r, _)| *r).collect();
    let batch = engine.score_table_rows(
        EntityTable::Artist,
        &rows,
        &rq.query,
        &RerankOptions::default(),
    );
    let mut scored: Vec<(usize, f32)> = batch
        .scores
        .iter()
        .enumerate()
        .map(|(i, &s)| (i, z_score(s, batch.bg_mean, batch.bg_std)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    for (i, z) in scored.into_iter().take(60) {
        let (ref name, _, _) = lidx.artist_row_list[i];
        if is_self_artist(Some(engine), seed_name, name) {
            continue;
        }
        let key = norm_key(name);
        if key.is_empty() {
            continue;
        }
        let meta = local_artists.get(&key);
        cands
            .entry(key)
            .and_modify(|e| e.signal.rec_z = Some(z))
            .or_insert_with(|| ArtistCand {
                name: meta.map_or_else(|| name.clone(), |m| m.display_name.clone()),
                qobuz_id: None,
                artwork_url: meta.map_or_default(|m| m.artwork_url.clone()),
                in_library: true,
                album_count: meta.map_or(0, |m| m.album_count),
                track_count: meta.map_or(0, |m| m.track_count),
                signal: RankSignal {
                    rec_z: Some(z),
                    ..Default::default()
                },
            });
    }
}

fn collect_sonic_artists(
    catalog: &Catalog,
    sonic: &SonicIndex,
    engine: Option<&RecommenderEngine>,
    seed_name: &str,
    local_artists: &HashMap<String, LocalArtistMeta>,
    top_k: usize,
    cands: &mut HashMap<String, ArtistCand>,
) -> bool {
    if sonic.is_empty() {
        return false;
    }
    let Ok(rows) = catalog.sonic_track_groups(MODEL_VERSION) else {
        return false;
    };
    let mut by_artist: HashMap<String, Vec<String>> = HashMap::new();
    let mut display_names: HashMap<String, String> = HashMap::new();
    for (track_id, _alb_id, artist) in rows {
        let key = norm_key(&artist);
        if !key.is_empty() {
            display_names
                .entry(key.clone())
                .or_insert_with(|| artist.trim().to_string());
            by_artist.entry(key).or_default().push(track_id);
        }
    }
    let seed_key = norm_key(seed_name);
    let group_count = by_artist.len();
    if !by_artist.contains_key(&seed_key) {
        return false;
    }
    let all_matches = sonic.similar_groups(&seed_key, by_artist, group_count.max(1));
    if all_matches.is_empty() {
        return false;
    }
    let (bg_mean, bg_std) = group_centroid_stats(&all_matches);

    for (key, sim) in all_matches.into_iter().take(top_k.max(24)) {
        let name = display_names.get(&key).cloned().unwrap_or_default();
        if key == seed_key || is_self_artist(engine, seed_name, &name) {
            continue;
        }
        let meta = local_artists.get(&key);
        let z = z_score(sim, bg_mean, bg_std);
        cands
            .entry(key)
            .and_modify(|e| e.signal.sonic_z = Some(z))
            .or_insert_with(|| ArtistCand {
                name: meta.map_or(name, |m| m.display_name.clone()),
                qobuz_id: None,
                artwork_url: meta.map_or_default(|m| m.artwork_url.clone()),
                in_library: true,
                album_count: meta.map_or(0, |m| m.album_count),
                track_count: meta.map_or(0, |m| m.track_count),
                signal: RankSignal {
                    sonic_z: Some(z),
                    ..Default::default()
                },
            });
    }
    true
}

fn merge_qobuz_artists(
    items: Vec<crate::qobuz::Artist>,
    engine: Option<&RecommenderEngine>,
    seed_name: &str,
    local_artists: &HashMap<String, LocalArtistMeta>,
    cands: &mut HashMap<String, ArtistCand>,
) {
    for (rank, art) in items.into_iter().enumerate() {
        if is_self_artist(engine, seed_name, &art.name) {
            continue;
        }
        let key = norm_key(&art.name);
        if key.is_empty() {
            continue;
        }
        let meta = local_artists.get(&key);
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.qobuz_rank = Some(e.signal.qobuz_rank.map_or(rank, |p| p.min(rank)));
                if e.qobuz_id.is_none() {
                    e.qobuz_id = Some(art.id);
                }
                if !art.artwork_url.is_empty() {
                    e.artwork_url = art.artwork_url.clone();
                }
            })
            .or_insert_with(|| ArtistCand {
                name: meta.map_or_else(|| art.name.clone(), |m| m.display_name.clone()),
                qobuz_id: Some(art.id),
                artwork_url: if !art.artwork_url.is_empty() {
                    art.artwork_url
                } else {
                    meta.map_or_default(|m| m.artwork_url.clone())
                },
                in_library: meta.is_some(),
                album_count: meta.map_or(art.albums_count, |m| m.album_count),
                track_count: meta.map_or(0, |m| m.track_count),
                signal: RankSignal {
                    qobuz_rank: Some(rank),
                    ..Default::default()
                },
            });
    }
}

fn rerank_artists(
    cands: HashMap<String, ArtistCand>,
    engine: Option<&RecommenderEngine>,
    rec_seed: Option<&RecQuerySeed>,
    limit: usize,
) -> Vec<UnifiedArtistItem> {
    let mut pool: Vec<ArtistCand> = cands.into_values().collect();

    if let (Some(eng), Some(rq)) = (engine, rec_seed) {
        let mut pos = Vec::new();
        let mut rows = Vec::new();
        for (i, c) in pool.iter().enumerate() {
            if c.signal.rec_z.is_some() {
                continue;
            }
            if let Some((_, row, _)) = resolve_artist_row(eng, &c.name, "") {
                pos.push(i);
                rows.push(row);
            }
        }
        if !rows.is_empty() {
            let batch = eng.score_table_rows(
                EntityTable::Artist,
                &rows,
                &rq.query,
                &RerankOptions::default(),
            );
            for (k, &p) in pos.iter().enumerate() {
                pool[p].signal.rec_z = Some(z_score(batch.scores[k], batch.bg_mean, batch.bg_std));
            }
        }
    }

    let rec_active = rec_seed.is_some();
    let mut ranked: Vec<UnifiedArtistItem> = pool
        .into_iter()
        .map(|c| {
            let r = rank_score(&c.signal, rec_active);
            UnifiedArtistItem {
                name: c.name,
                qobuz_id: c.qobuz_id,
                artwork_url: c.artwork_url,
                in_library: c.in_library,
                album_count: c.album_count,
                track_count: c.track_count,
                score: r.score,
                sources: r.sources,
            }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked.truncate(limit);
    ranked
}

// ---------------------------------------------------------------------------
// Unified Similar Tracks (Queue Related Tab)
// ---------------------------------------------------------------------------

struct TrackCand {
    track: Track,
    signal: RankSignal,
}

pub async fn similar_tracks(
    svc: &RecommendService,
    track_id: &str,
    limit: usize,
    mode: SimilarMode,
) -> UnifiedTracksResponse {
    let seed = match resolve_seed_track(svc, track_id).await {
        Some(t) => t,
        None => {
            return UnifiedTracksResponse {
                items: Vec::new(),
                signals: Vec::new(),
                available_modes: Vec::new(),
            };
        }
    };

    let seed_key = track_dedupe_key(&seed);
    let has_qobuz = svc.connected_qobuz().is_some();
    let has_sonic = svc.sonic.track_vector(&seed.id).is_some();
    let available_modes = build_available_modes(has_sonic, has_qobuz);

    let mut signals_used: Vec<&'static str> = Vec::new();
    let mut cands: HashMap<String, TrackCand> = HashMap::new();
    let engine = (mode == SimilarMode::Smart).then(|| svc.engine()).flatten();
    let rec_seed = engine
        .as_deref()
        .and_then(|eng| build_track_rec_query(eng, &seed));
    if rec_seed.is_some() {
        signals_used.push("recommender");
    }

    if let (Some(eng), Some(lidx), Some(rq)) = (
        engine.as_deref(),
        svc.local_index().as_deref(),
        rec_seed.as_ref(),
    ) {
        collect_local_rec_tracks(&svc.catalog, eng, lidx, rq, &seed.id, &seed_key, &mut cands);
    }

    if mode != SimilarMode::Qobuz
        && collect_sonic_tracks(
            &svc.catalog,
            &svc.sonic,
            &seed.id,
            &seed_key,
            limit * 4,
            &mut cands,
        )
    {
        signals_used.push("sonic");
    }

    if mode != SimilarMode::Sonic
        && let Some(qb) = svc.connected_qobuz()
        && let Some(qtid) = resolve_qobuz_track_id(qb, &seed).await
        && let Ok(Ok(tracks)) = tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qb.radio_track(qtid)).await
        && !tracks.is_empty()
    {
        signals_used.push("qobuz");
        let preferred = svc.catalog.prefer_local_tracks(tracks);
        merge_qobuz_tracks(preferred, &seed.id, &seed_key, &mut cands);
    }

    let items = rerank_and_cap_tracks(
        cands,
        engine.as_deref(),
        rec_seed.as_ref(),
        &seed.artist,
        limit,
    );
    UnifiedTracksResponse {
        items,
        signals: signals_used,
        available_modes,
    }
}

async fn resolve_seed_track(svc: &RecommendService, track_id: &str) -> Option<Track> {
    if let Some(t) = svc.catalog.track(track_id) {
        return Some(t);
    }
    if let Some(raw) = track_id.strip_prefix("qobuz:")
        && let Ok(qid) = raw.parse::<i64>()
        && let Some(qb) = svc.connected_qobuz()
    {
        return tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qb.get_track(qid))
            .await
            .ok()
            .and_then(Result::ok);
    }
    None
}

async fn resolve_qobuz_track_id(qobuz: &crate::qobuz::Client, track: &Track) -> Option<i64> {
    if track.qobuz_track_id > 0 {
        return Some(track.qobuz_track_id);
    }
    if let Some(raw) = track.id.strip_prefix("qobuz:")
        && let Ok(id) = raw.parse::<i64>()
        && id > 0
    {
        return Some(id);
    }
    if qobuz.is_rate_limited() || track.artist.trim().is_empty() || track.title.trim().is_empty() {
        return None;
    }
    let q = format!("{} {}", track.artist.trim(), track.title.trim());
    let ta = norm_key(&track.artist);
    let tt = norm_key(&track.title);
    tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qobuz.search(&q, 5, 0))
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|sr| {
            sr.tracks
                .into_iter()
                .find(|t| norm_key(&t.artist) == ta && norm_key(&t.title) == tt)
        })
        .map(|t| t.qobuz_track_id)
        .filter(|&id| id > 0)
}

fn collect_local_rec_tracks(
    catalog: &Catalog,
    engine: &RecommenderEngine,
    lidx: &LocalRecIndex,
    rq: &RecQuerySeed,
    seed_id: &str,
    seed_key: &str,
    cands: &mut HashMap<String, TrackCand>,
) {
    if lidx.track_row_list.is_empty() {
        return;
    }
    let rows: Vec<usize> = lidx.track_row_list.iter().map(|(_, r, _)| *r).collect();
    let batch = engine.score_table_rows(
        EntityTable::Recording,
        &rows,
        &rq.query,
        &RerankOptions::default(),
    );
    let mut scored: Vec<(usize, f32)> = batch
        .scores
        .iter()
        .enumerate()
        .map(|(i, &s)| (i, z_score(s, batch.bg_mean, batch.bg_std)))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    for (i, z) in scored.into_iter().take(80) {
        let (ref tid, _, _) = lidx.track_row_list[i];
        if tid == seed_id {
            continue;
        }
        let Some(tr) = catalog.track(tid) else {
            continue;
        };
        let key = track_dedupe_key(&tr);
        if key == seed_key || key == "|" {
            continue;
        }
        cands
            .entry(key)
            .and_modify(|e| e.signal.rec_z = Some(z))
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: RankSignal {
                    rec_z: Some(z),
                    ..Default::default()
                },
            });
    }
}

fn collect_sonic_tracks(
    catalog: &Catalog,
    sonic: &SonicIndex,
    seed_id: &str,
    seed_key: &str,
    top_k: usize,
    cands: &mut HashMap<String, TrackCand>,
) -> bool {
    let Some(seed_vec) = sonic.track_vector(seed_id) else {
        return false;
    };
    let (bg_mean, bg_std) = sonic.background_stats(&seed_vec);
    let matches = sonic.similar_tracks(seed_id, top_k.max(30));
    if matches.is_empty() {
        return false;
    }
    for (tid, sim) in matches {
        let Some(tr) = catalog.track(&tid) else {
            continue;
        };
        let key = track_dedupe_key(&tr);
        if key == seed_key || key == "|" {
            continue;
        }
        let z = z_score(sim, bg_mean, bg_std);
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.sonic_z = Some(z);
                if e.track.source != SOURCE_LOCAL && tr.source == SOURCE_LOCAL {
                    e.track = tr.clone();
                }
            })
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: RankSignal {
                    sonic_z: Some(z),
                    ..Default::default()
                },
            });
    }
    true
}

fn merge_qobuz_tracks(
    items: Vec<Track>,
    seed_id: &str,
    seed_key: &str,
    cands: &mut HashMap<String, TrackCand>,
) {
    for (rank, tr) in items.into_iter().enumerate() {
        if tr.id == seed_id {
            continue;
        }
        let key = track_dedupe_key(&tr);
        if key == seed_key || key == "|" {
            continue;
        }
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.qobuz_rank = Some(e.signal.qobuz_rank.map_or(rank, |p| p.min(rank)));
            })
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: RankSignal {
                    qobuz_rank: Some(rank),
                    ..Default::default()
                },
            });
    }
}

async fn fetch_pattern2_tracks(
    svc: &RecommendService,
    engine: &RecommenderEngine,
    lidx: Option<&LocalRecIndex>,
    rq: &RecQuerySeed,
    seed_key: &str,
    limit: usize,
) -> Vec<(Track, f32, f32)> {
    let Some(qobuz) = svc.connected_qobuz() else {
        return Vec::new();
    };
    let opts = RecordingRecommendOptions {
        limit: (limit * 2).clamp(16, 28),
        diversity: 0.25,
        ..Default::default()
    };
    let Ok(resp) = engine.recommend_recordings(&rq.seeds, &rq.cold, &opts) else {
        return Vec::new();
    };
    if resp.recordings.is_empty() {
        return Vec::new();
    }

    let resolved_rows: Vec<(usize, usize)> = resp
        .recordings
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            engine
                .resolve_track_index(&r.recording_mbid)
                .map(|(_, row)| (i, row))
        })
        .collect();
    let mut z_by_pos: HashMap<usize, f32> = HashMap::with_capacity(resolved_rows.len());
    let mut row_by_pos: HashMap<usize, usize> = HashMap::with_capacity(resolved_rows.len());
    if !resolved_rows.is_empty() {
        let rows: Vec<usize> = resolved_rows.iter().map(|&(_, r)| r).collect();
        let batch = engine.score_table_rows(
            EntityTable::Recording,
            &rows,
            &rq.query,
            &RerankOptions::default(),
        );
        for ((pos, row), &score) in resolved_rows.into_iter().zip(batch.scores.iter()) {
            z_by_pos.insert(pos, z_score(score, batch.bg_mean, batch.bg_std));
            row_by_pos.insert(pos, row);
        }
    }

    let mut reqs = Vec::new();
    let mut z_by_mbid: HashMap<String, f32> = HashMap::new();
    for (idx, r) in resp.recordings.iter().enumerate() {
        let artist = r.artists.first().map(|a| a.name.as_str()).unwrap_or("");
        let key = format!("{}|{}", norm_key(artist), norm_key(&r.title));
        if key == seed_key {
            continue;
        }
        if let Some(li) = lidx
            && let Some(row) = row_by_pos.get(&idx)
            && li.row_to_tracks.contains_key(row)
        {
            continue;
        }
        let z = z_by_pos.get(&idx).copied().unwrap_or(1.5);
        z_by_mbid.insert(r.recording_mbid.clone(), z);
        reqs.push(TrackLookupReq {
            mbid: r.recording_mbid.clone(),
            artist: artist.to_string(),
            title: r.title.clone(),
            isrc: r.isrc.clone().unwrap_or_default(),
        });
    }

    let target = limit.clamp(8, 14);
    let hydrated = hydrate_tracks(&svc.catalog, qobuz, &svc.qobuz_resolve_sem, reqs, target).await;
    let preferred = svc
        .catalog
        .prefer_local_tracks(hydrated.iter().map(|(_, t)| t.clone()).collect());
    hydrated
        .into_iter()
        .zip(preferred)
        .map(|((mbid, _), tr)| {
            let z = z_by_mbid.get(&mbid).copied().unwrap_or(1.5);
            (tr, z, rq.conf * CONF_TIER0_MBID)
        })
        .collect()
}

fn merge_pattern2_tracks(
    items: Vec<(Track, f32, f32)>,
    seed_key: &str,
    cands: &mut HashMap<String, TrackCand>,
) {
    for (tr, z, _) in items {
        let key = track_dedupe_key(&tr);
        if key == seed_key || key == "|" {
            continue;
        }
        cands
            .entry(key)
            .and_modify(|e| {
                if e.signal.rec_z.is_none() {
                    e.signal.rec_z = Some(z);
                }
            })
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: RankSignal {
                    rec_z: Some(z),
                    ..Default::default()
                },
            });
    }
}

fn rerank_and_cap_tracks(
    cands: HashMap<String, TrackCand>,
    engine: Option<&RecommenderEngine>,
    rec_seed: Option<&RecQuerySeed>,
    seed_artist: &str,
    limit: usize,
) -> Vec<UnifiedTrackItem> {
    let mut pool: Vec<TrackCand> = cands.into_values().collect();

    // Score every candidate missing a tacet-rec score uniformly (exact recording first, else artist)
    if let (Some(eng), Some(rq)) = (engine, rec_seed) {
        let mut trk_pos = Vec::new();
        let mut trk_rows = Vec::new();
        let mut art_pos = Vec::new();
        let mut art_rows = Vec::new();
        for (i, c) in pool.iter().enumerate() {
            if c.signal.rec_z.is_some() {
                continue;
            }
            if let Some((_, row, _)) = resolve_track_row(eng, &c.track) {
                trk_pos.push(i);
                trk_rows.push(row);
            } else if let Some((_, row, _)) = resolve_artist_row(eng, &c.track.artist, "") {
                art_pos.push(i);
                art_rows.push(row);
            }
        }
        if !trk_rows.is_empty() {
            let batch = eng.score_table_rows(
                EntityTable::Recording,
                &trk_rows,
                &rq.query,
                &RerankOptions::default(),
            );
            for (k, &p) in trk_pos.iter().enumerate() {
                pool[p].signal.rec_z = Some(z_score(batch.scores[k], batch.bg_mean, batch.bg_std));
            }
        }
        if !art_rows.is_empty() {
            let batch = eng.score_table_rows(
                EntityTable::Artist,
                &art_rows,
                &rq.query,
                &RerankOptions::default(),
            );
            for (k, &p) in art_pos.iter().enumerate() {
                pool[p].signal.rec_z = Some(z_score(batch.scores[k], batch.bg_mean, batch.bg_std));
            }
        }
    }

    let rec_active = rec_seed.is_some();
    let seed_artist_key = norm_key(seed_artist);
    let mut scored: Vec<(Track, f32, Vec<&'static str>)> = pool
        .into_iter()
        .map(|c| {
            let r = rank_score(&c.signal, rec_active);
            (c.track, r.score, r.sources)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    // Gentle diversity: at most 1 track from the seed artist, max 2 per other artist
    let mut out = Vec::with_capacity(limit);
    let mut per_artist: HashMap<String, usize> = HashMap::new();
    let mut seen_ids = HashSet::new();
    for (tr, score, sources) in scored {
        if out.len() >= limit {
            break;
        }
        if !seen_ids.insert(tr.id.clone()) {
            continue;
        }
        let ak = norm_key(&tr.artist);
        let cap = if !seed_artist_key.is_empty() && ak == seed_artist_key {
            1
        } else {
            2
        };
        let count = per_artist.entry(ak).or_insert(0);
        if *count >= cap {
            continue;
        }
        *count += 1;
        out.push(UnifiedTrackItem {
            track: tr,
            score,
            sources,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Vibe Prompt Search (natural-language text → unified tracks)
// ---------------------------------------------------------------------------

pub async fn vibe_tracks(
    svc: &RecommendService,
    prompt: &str,
    limit: usize,
) -> Result<UnifiedTracksResponse, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("prompt is required".into());
    }
    let Some(engine) = svc.engine() else {
        return Err("recommendation engine is not enabled or not loaded".into());
    };
    if !engine.has_vibe() {
        return Err("vibe encoder is not available in this bundle".into());
    }
    let seeds = vec![SeedSpec {
        entity_type: SeedType::Mood,
        value: prompt.to_string(),
        weight: 1.0,
    }];
    let Some(query) = engine.resolve_query(&seeds, &[]) else {
        return Err("could not encode vibe prompt".into());
    };
    let rq = RecQuerySeed {
        query,
        conf: 1.0,
        seeds,
        cold: Vec::new(),
    };

    let mut cands: HashMap<String, TrackCand> = HashMap::new();
    let local_idx = svc.local_index();
    if let Some(lidx) = local_idx.as_deref() {
        collect_local_rec_tracks(&svc.catalog, &engine, lidx, &rq, "", "", &mut cands);
    }
    if svc.connected_qobuz().is_some() {
        let p2 = fetch_pattern2_tracks(svc, &engine, local_idx.as_deref(), &rq, "", limit).await;
        merge_pattern2_tracks(p2, "", &mut cands);
    }

    let items = rerank_and_cap_tracks(cands, Some(&engine), Some(&rq), "", limit);
    Ok(UnifiedTracksResponse {
        items,
        signals: vec!["recommender"],
        available_modes: Vec::new(),
    })
}
