//! Unified recommendation pipelines for Albums, Artists, Tracks, and Vibe prompts.
//!
//! Each pipeline runs the same 3-stage `Recall → Score → Sequence` flow over whichever
//! signals are currently active (`tacet-rec`, `SonicIndex`, Qobuz), returning a single
//! deduplicated, local-preferred list.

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
use super::fusion::{FusionWeights, SignalInput, fuse_signals, norm_key, z_score};
use super::local_index::{
    CONF_GENRE_FALLBACK, CONF_TIER0_MBID, CONF_TIER3_ACAREC, LocalRecIndex, resolve_album_row,
    resolve_artist_row, resolve_genre_fallback, resolve_track_row,
};
use super::resolver::{
    TrackLookupReq, hydrate_tracks, resolve_cached_qobuz_album_id, resolve_cached_qobuz_artist_id,
};

const QOBUZ_HOT_TIMEOUT: Duration = Duration::from_secs(3);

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
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedArtistsResponse {
    pub items: Vec<UnifiedArtistItem>,
    pub signals: Vec<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedTracksResponse {
    pub items: Vec<UnifiedTrackItem>,
    pub signals: Vec<&'static str>,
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
    signal: SignalInput,
}

pub async fn similar_albums(
    svc: &RecommendService,
    album_id: &str,
    limit: usize,
) -> UnifiedAlbumsResponse {
    let seed = match resolve_seed_album(svc, album_id).await {
        Some(a) => a,
        None => {
            return UnifiedAlbumsResponse {
                items: Vec::new(),
                signals: Vec::new(),
            };
        }
    };

    let seed_key = album_dedupe_key(&seed);
    let mut signals_used: Vec<&'static str> = Vec::new();
    let mut cands: HashMap<String, AlbumCand> = HashMap::new();

    let engine = svc.engine();
    let local_idx = svc.local_index();

    // 1. Resolve tacet-rec query if engine is loaded
    let rec_seed = engine
        .as_deref()
        .and_then(|eng| build_album_rec_query(eng, &seed));
    if rec_seed.is_some() {
        signals_used.push("recommender");
    }

    // 2. Local tacet-rec scoring via score_table_rows
    if let (Some(eng), Some(lidx), Some(rq)) =
        (engine.as_deref(), local_idx.as_deref(), rec_seed.as_ref())
    {
        collect_local_rec_albums(&svc.catalog, eng, lidx, rq, &seed.id, &seed_key, &mut cands);
    }

    // 3. Local Sonic album centroids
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

    // 4. Pattern 1 only: Qobuz /album/suggest (0-2 Qobuz calls cold, 0 warm) reranked by tacet-rec + Sonic
    if let Some(qb) = svc.connected_qobuz() {
        let qobuz_items = fetch_qobuz_similar_albums(&svc.catalog, qb, &seed, limit * 2).await;
        if !qobuz_items.is_empty() {
            signals_used.push("qobuz");
            merge_qobuz_albums(
                qobuz_items,
                engine.as_deref(),
                rec_seed.as_ref(),
                &seed.id,
                &seed_key,
                &mut cands,
            );
        }
    }

    let items = rank_and_cap_albums(cands, &seed.artist, limit);
    UnifiedAlbumsResponse {
        items,
        signals: signals_used,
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
        let (ref alb_id, _, cand_conf) = lidx.album_row_list[i];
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
        let conf = rq.conf * cand_conf;
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.rec = Some((z, conf));
                if e.album.source != SOURCE_LOCAL && alb.source == SOURCE_LOCAL {
                    e.album = alb.clone();
                }
            })
            .or_insert_with(|| AlbumCand {
                album: alb,
                signal: SignalInput {
                    rec: Some((z, conf)),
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
    let sonic_conf = (all_matches.len() as f32 / 25.0).clamp(0.25, 0.80);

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
                e.signal.sonic = Some((z, sonic_conf));
                if e.album.source != SOURCE_LOCAL && alb.source == SOURCE_LOCAL {
                    e.album = alb.clone();
                }
            })
            .or_insert_with(|| AlbumCand {
                album: alb,
                signal: SignalInput {
                    sonic: Some((z, sonic_conf)),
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
    engine: Option<&RecommenderEngine>,
    rec_seed: Option<&RecQuerySeed>,
    seed_id: &str,
    seed_key: &str,
    cands: &mut HashMap<String, AlbumCand>,
) {
    // Batch-score all resolvable Qobuz candidates via score_table_rows:
    // direct album match (MBID/UPC) first, then shared-space artist match fallback.
    let mut rec_z_by_idx: HashMap<usize, (f32, f32)> = HashMap::new();
    if let (Some(eng), Some(rq)) = (engine, rec_seed) {
        let mut alb_pos = Vec::new();
        let mut alb_rows = Vec::new();
        let mut alb_conf = Vec::new();
        let mut art_pos = Vec::new();
        let mut art_rows = Vec::new();
        let mut art_conf = Vec::new();
        for (i, alb) in items.iter().enumerate() {
            if let Some((_, row, conf)) = resolve_album_row(eng, alb) {
                alb_pos.push(i);
                alb_rows.push(row);
                alb_conf.push(conf);
            } else if let Some((_, row, conf)) = resolve_artist_row(eng, &alb.artist, "") {
                art_pos.push(i);
                art_rows.push(row);
                art_conf.push(conf * 0.70);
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
                let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
                rec_z_by_idx.insert(pos, (z, rq.conf * alb_conf[k]));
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
                let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
                rec_z_by_idx.insert(pos, (z, rq.conf * art_conf[k]));
            }
        }
    }

    for (rank, alb) in items.into_iter().enumerate() {
        if alb.id == seed_id {
            continue;
        }
        let key = album_dedupe_key(&alb);
        if key == seed_key || key == "|" {
            continue;
        }
        let rec_opt = rec_z_by_idx.get(&rank).copied();
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.qobuz_rank = Some(e.signal.qobuz_rank.map_or(rank, |prev| prev.min(rank)));
                if e.signal.rec.is_none() {
                    e.signal.rec = rec_opt;
                }
                if e.album.artwork_url.is_empty() && !alb.artwork_url.is_empty() {
                    e.album.artwork_url = alb.artwork_url.clone();
                }
            })
            .or_insert_with(|| AlbumCand {
                album: alb,
                signal: SignalInput {
                    rec: rec_opt,
                    qobuz_rank: Some(rank),
                    ..Default::default()
                },
            });
    }
}

fn rank_and_cap_albums(
    cands: HashMap<String, AlbumCand>,
    seed_artist: &str,
    limit: usize,
) -> Vec<Album> {
    let seed_ak = norm_key(seed_artist);
    let mut scored: Vec<(Album, f32)> = cands
        .into_values()
        .map(|c| {
            let f = fuse_signals(&c.signal, FusionWeights::ENTITY);
            (c.album, f.score)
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
    // Only backfill with same-artist albums if the shelf would otherwise be sparse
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
    signal: SignalInput,
}

pub async fn similar_artists(
    svc: &RecommendService,
    artist_name: &str,
    qobuz_artist_id: Option<i64>,
    limit: usize,
) -> UnifiedArtistsResponse {
    let seed_name = artist_name.trim().to_string();
    let mut signals_used: Vec<&'static str> = Vec::new();
    let mut cands: HashMap<String, ArtistCand> = HashMap::new();

    // Local artist metadata map for enriching in_library / album_count / artwork_url
    let local_artists = build_local_artist_meta(&svc.catalog);
    let seed_norm = norm_key(&seed_name);
    let seed_meta = local_artists.get(&seed_norm);
    let seed_mbid = seed_meta.map(|m| m.mb_artist_id.as_str()).unwrap_or("");
    let seed_genre = seed_meta.map(|m| m.genre.as_str()).unwrap_or("");

    let engine = svc.engine();
    let local_idx = svc.local_index();

    let rec_seed = engine
        .as_deref()
        .and_then(|eng| build_artist_rec_query(eng, &seed_name, seed_mbid, seed_genre));
    if rec_seed.is_some() {
        signals_used.push("recommender");
    }

    // 1. Local tacet-rec scoring
    if let (Some(eng), Some(lidx), Some(rq)) =
        (engine.as_deref(), local_idx.as_deref(), rec_seed.as_ref())
    {
        collect_local_rec_artists(eng, lidx, rq, &seed_name, &local_artists, &mut cands);
    }

    // 2. Local Sonic artist centroids
    if collect_sonic_artists(
        &svc.catalog,
        &svc.sonic,
        engine.as_deref(),
        &seed_name,
        &local_artists,
        limit * 3,
        &mut cands,
    ) {
        signals_used.push("sonic");
    }

    // 3. Pattern 1 only: Qobuz /artist/getSimilarArtists (0-1 Qobuz calls cold, 0 warm) reranked by tacet-rec + Sonic
    if let Some(qb) = svc.connected_qobuz()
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
            rec_seed.as_ref(),
            &seed_name,
            &local_artists,
            &mut cands,
        );
    }

    let mut ranked: Vec<UnifiedArtistItem> = cands
        .into_values()
        .map(|c| {
            let f = fuse_signals(&c.signal, FusionWeights::ENTITY);
            UnifiedArtistItem {
                name: c.name,
                qobuz_id: c.qobuz_id,
                artwork_url: c.artwork_url,
                in_library: c.in_library,
                album_count: c.album_count,
                track_count: c.track_count,
                score: f.score,
                sources: f.sources,
            }
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked.truncate(limit);

    UnifiedArtistsResponse {
        items: ranked,
        signals: signals_used,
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
        let (ref name, _, cand_conf) = lidx.artist_row_list[i];
        if is_self_artist(Some(engine), seed_name, name) {
            continue;
        }
        let key = norm_key(name);
        if key.is_empty() {
            continue;
        }
        let meta = local_artists.get(&key);
        let conf = rq.conf * cand_conf;
        cands
            .entry(key)
            .and_modify(|e| e.signal.rec = Some((z, conf)))
            .or_insert_with(|| ArtistCand {
                name: meta.map_or_else(|| name.clone(), |m| m.display_name.clone()),
                qobuz_id: None,
                artwork_url: meta.map_or_default(|m| m.artwork_url.clone()),
                in_library: true,
                album_count: meta.map_or(0, |m| m.album_count),
                track_count: meta.map_or(0, |m| m.track_count),
                signal: SignalInput {
                    rec: Some((z, conf)),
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
    let sonic_conf = (all_matches.len() as f32 / 25.0).clamp(0.25, 0.80);

    for (key, sim) in all_matches.into_iter().take(top_k.max(24)) {
        let name = display_names.get(&key).cloned().unwrap_or_default();
        if key == seed_key || is_self_artist(engine, seed_name, &name) {
            continue;
        }
        let meta = local_artists.get(&key);
        let z = z_score(sim, bg_mean, bg_std);
        cands
            .entry(key)
            .and_modify(|e| e.signal.sonic = Some((z, sonic_conf)))
            .or_insert_with(|| ArtistCand {
                name: meta.map_or(name, |m| m.display_name.clone()),
                qobuz_id: None,
                artwork_url: meta.map_or_default(|m| m.artwork_url.clone()),
                in_library: true,
                album_count: meta.map_or(0, |m| m.album_count),
                track_count: meta.map_or(0, |m| m.track_count),
                signal: SignalInput {
                    sonic: Some((z, sonic_conf)),
                    ..Default::default()
                },
            });
    }
    true
}

fn merge_qobuz_artists(
    items: Vec<crate::qobuz::Artist>,
    engine: Option<&RecommenderEngine>,
    rec_seed: Option<&RecQuerySeed>,
    seed_name: &str,
    local_artists: &HashMap<String, LocalArtistMeta>,
    cands: &mut HashMap<String, ArtistCand>,
) {
    let mut rec_z_by_idx: HashMap<usize, (f32, f32)> = HashMap::new();
    if let (Some(eng), Some(rq)) = (engine, rec_seed) {
        let mut pos = Vec::new();
        let mut rows = Vec::new();
        let mut confs = Vec::new();
        for (i, art) in items.iter().enumerate() {
            if let Some((_, row, conf)) = resolve_artist_row(eng, &art.name, "") {
                pos.push(i);
                rows.push(row);
                confs.push(conf);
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
                let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
                rec_z_by_idx.insert(p, (z, rq.conf * confs[k]));
            }
        }
    }

    for (rank, art) in items.into_iter().enumerate() {
        if is_self_artist(engine, seed_name, &art.name) {
            continue;
        }
        let key = norm_key(&art.name);
        if key.is_empty() {
            continue;
        }
        let meta = local_artists.get(&key);
        let rec_opt = rec_z_by_idx.get(&rank).copied();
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
                if e.signal.rec.is_none() {
                    e.signal.rec = rec_opt;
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
                signal: SignalInput {
                    rec: rec_opt,
                    qobuz_rank: Some(rank),
                    ..Default::default()
                },
            });
    }
}

// ---------------------------------------------------------------------------
// Unified Similar Tracks (Queue Related Tab)
// ---------------------------------------------------------------------------

struct TrackCand {
    track: Track,
    signal: SignalInput,
}

pub async fn similar_tracks(
    svc: &RecommendService,
    track_id: &str,
    limit: usize,
) -> UnifiedTracksResponse {
    let seed = match resolve_seed_track(svc, track_id).await {
        Some(t) => t,
        None => {
            return UnifiedTracksResponse {
                items: Vec::new(),
                signals: Vec::new(),
            };
        }
    };

    let seed_key = track_dedupe_key(&seed);
    let mut signals_used: Vec<&'static str> = Vec::new();
    let mut cands: HashMap<String, TrackCand> = HashMap::new();

    let engine = svc.engine();
    let local_idx = svc.local_index();

    let rec_seed = engine
        .as_deref()
        .and_then(|eng| build_track_rec_query(eng, &seed));
    if rec_seed.is_some() {
        signals_used.push("recommender");
    }

    // 1. Local tacet-rec tracks
    if let (Some(eng), Some(lidx), Some(rq)) =
        (engine.as_deref(), local_idx.as_deref(), rec_seed.as_ref())
    {
        collect_local_rec_tracks(&svc.catalog, eng, lidx, rq, &seed.id, &seed_key, &mut cands);
    }

    // 2. Local Sonic tracks
    if collect_sonic_tracks(
        &svc.catalog,
        &svc.sonic,
        &seed.id,
        &seed_key,
        limit * 4,
        &mut cands,
    ) {
        signals_used.push("sonic");
    }

    // 3. Pattern 1 only: Qobuz Track Radio (0-2 Qobuz calls) reranked by tacet-rec + Sonic
    if let Some(qb) = svc.connected_qobuz()
        && let Some(qtid) = resolve_qobuz_track_id(qb, &seed).await
        && let Ok(Ok(tracks)) = tokio::time::timeout(QOBUZ_HOT_TIMEOUT, qb.radio_track(qtid)).await
        && !tracks.is_empty()
    {
        signals_used.push("qobuz");
        let preferred = svc.catalog.prefer_local_tracks(tracks);
        merge_qobuz_tracks(
            preferred,
            engine.as_deref(),
            rec_seed.as_ref(),
            &seed.id,
            &seed_key,
            &mut cands,
        );
    }

    let items = rank_and_cap_tracks(cands, &seed.artist, limit);
    UnifiedTracksResponse {
        items,
        signals: signals_used,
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
        let (ref tid, _, cand_conf) = lidx.track_row_list[i];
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
        let conf = rq.conf * cand_conf;
        cands
            .entry(key)
            .and_modify(|e| e.signal.rec = Some((z, conf)))
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: SignalInput {
                    rec: Some((z, conf)),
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
                e.signal.sonic = Some((z, 1.0));
                if e.track.source != SOURCE_LOCAL && tr.source == SOURCE_LOCAL {
                    e.track = tr.clone();
                }
            })
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: SignalInput {
                    sonic: Some((z, 1.0)),
                    ..Default::default()
                },
            });
    }
    true
}

fn merge_qobuz_tracks(
    items: Vec<Track>,
    engine: Option<&RecommenderEngine>,
    rec_seed: Option<&RecQuerySeed>,
    seed_id: &str,
    seed_key: &str,
    cands: &mut HashMap<String, TrackCand>,
) {
    let mut rec_z_by_idx: HashMap<usize, (f32, f32)> = HashMap::new();
    if let (Some(eng), Some(rq)) = (engine, rec_seed) {
        let mut trk_pos = Vec::new();
        let mut trk_rows = Vec::new();
        let mut trk_confs = Vec::new();
        let mut art_pos = Vec::new();
        let mut art_rows = Vec::new();
        let mut art_confs = Vec::new();
        for (i, tr) in items.iter().enumerate() {
            if let Some((_, row, conf)) = resolve_track_row(eng, tr) {
                trk_pos.push(i);
                trk_rows.push(row);
                trk_confs.push(conf);
            } else if let Some((_, row, conf)) = resolve_artist_row(eng, &tr.artist, "") {
                art_pos.push(i);
                art_rows.push(row);
                art_confs.push(conf * 0.65);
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
                let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
                rec_z_by_idx.insert(p, (z, rq.conf * trk_confs[k]));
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
                let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
                rec_z_by_idx.insert(p, (z, rq.conf * art_confs[k]));
            }
        }
    }

    for (rank, tr) in items.into_iter().enumerate() {
        if tr.id == seed_id {
            continue;
        }
        let key = track_dedupe_key(&tr);
        if key == seed_key || key == "|" {
            continue;
        }
        let rec_opt = rec_z_by_idx.get(&rank).copied();
        cands
            .entry(key)
            .and_modify(|e| {
                e.signal.qobuz_rank = Some(e.signal.qobuz_rank.map_or(rank, |p| p.min(rank)));
                if e.signal.rec.is_none() {
                    e.signal.rec = rec_opt;
                }
            })
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: SignalInput {
                    rec: rec_opt,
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
    for (tr, z, conf) in items {
        let key = track_dedupe_key(&tr);
        if key == seed_key || key == "|" {
            continue;
        }
        cands
            .entry(key)
            .and_modify(|e| {
                if e.signal.rec.is_none() {
                    e.signal.rec = Some((z, conf));
                }
            })
            .or_insert_with(|| TrackCand {
                track: tr,
                signal: SignalInput {
                    rec: Some((z, conf)),
                    ..Default::default()
                },
            });
    }
}

fn rank_and_cap_tracks(
    cands: HashMap<String, TrackCand>,
    seed_artist: &str,
    limit: usize,
) -> Vec<UnifiedTrackItem> {
    let seed_artist_key = norm_key(seed_artist);
    let mut scored: Vec<(Track, f32, Vec<&'static str>)> = cands
        .into_values()
        .map(|c| {
            let f = fuse_signals(&c.signal, FusionWeights::TRACK);
            (c.track, f.score, f.sources)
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

    let items = rank_and_cap_tracks(cands, "", limit);
    Ok(UnifiedTracksResponse {
        items,
        signals: vec!["recommender"],
    })
}
