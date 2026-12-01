//! Embedded `tacet-rec` reranker for Radio.
//!
//! Radio gathers local candidates from `SonicIndex` and remote candidates from Qobuz Pattern 1,
//! then uses `tacet-rec` solely as the uniform reranker (exact recording first, shared-space
//! artist fallback for tracks without MBIDs/ISRCs).

use tacet_rec::{EntityTable, RecommenderEngine, RerankOptions};

use crate::library::Catalog;
use crate::recommend::RecommendService;
use crate::recommend::fusion::{discount_artist_fallback_z, z_score};
use crate::recommend::local_index::{resolve_artist_row, resolve_track_row};
use crate::recommend::profile::rerank_options_with_profile;
use crate::recommend::unified::{
    RecQuerySeed, build_album_rec_query, build_artist_rec_query, build_track_rec_query,
};

use super::super::seed::ResolvedSeed;
use super::super::types::Candidate;

/// Damping applied to unmapped fallback candidates (Sonic / Qobuz / local fallback) when
/// `tacet-rec` is actively scoring the rest of the radio pool.
const FALLBACK_DAMPING_WHEN_REC_ACTIVE: f32 = 0.5;

/// Resolves the `tacet-rec` query vector for a radio seed so gathered candidates can be reranked.
pub(crate) fn resolve_radio_rec_query(
    seed: &ResolvedSeed,
    recommend: &RecommendService,
) -> Option<RecQuerySeed> {
    let engine = recommend.engine()?;
    build_seed_query(&engine, seed, &recommend.catalog)
}

fn build_seed_query(
    engine: &RecommenderEngine,
    seed: &ResolvedSeed,
    catalog: &Catalog,
) -> Option<RecQuerySeed> {
    if let Some(ref tr) = seed.seed_track
        && let Some(rq) = build_track_rec_query(engine, tr)
    {
        return Some(rq);
    }
    if seed.kind == "album" {
        if let Some(ref alb) = seed.seed_album
            && let Some(rq) = build_album_rec_query(engine, alb)
        {
            return Some(rq);
        }
        if let Some(first) = seed.seed_tracks.first()
            && let Some(alb) = catalog.album(&first.album_id)
            && let Some(rq) = build_album_rec_query(engine, &alb)
        {
            return Some(rq);
        }
    }
    build_artist_rec_query(engine, &seed.artist_name, &seed.mb_artist_id, &seed.genre)
}

/// Maps a fixed-background `tacet-rec` z-score onto Radio's relevance scale without
/// clamping high-sigma matches (`z = 0 -> 0.45`, `z = 5 -> 0.85`, `z = 15 -> 1.65`).
pub(crate) fn rec_z_to_radio_score(z: f32) -> f32 {
    0.45 + 0.08 * z.max(-4.0)
}

/// Uniformly reranks all gathered radio candidates using `tacet-rec` with default
/// whole-library `TasteProfile` personalization.
pub(crate) fn rescore_candidates_with_recommender(
    candidates: &mut [Candidate],
    recommend: &RecommendService,
    rq: &RecQuerySeed,
) {
    let profile = recommend.taste_profile();
    let rerank_opts = rerank_options_with_profile(profile.as_deref());
    rescore_candidates_with_options(candidates, recommend, rq, &rerank_opts);
}

/// Uniformly reranks candidates using `tacet-rec` and caller-supplied `RerankOptions`.
pub(crate) fn rescore_candidates_with_options(
    candidates: &mut [Candidate],
    recommend: &RecommendService,
    rq: &RecQuerySeed,
    rerank_opts: &RerankOptions,
) {
    let Some(engine) = recommend.engine() else {
        return;
    };
    let mut trk_pos = Vec::new();
    let mut trk_rows = Vec::new();
    let mut art_pos = Vec::new();
    let mut art_rows = Vec::new();
    let mut unmapped_pos = Vec::new();

    for (i, c) in candidates.iter().enumerate() {
        if let Some((_, row, _)) = resolve_track_row(&engine, &c.track) {
            trk_pos.push(i);
            trk_rows.push(row);
        } else if let Some((_, row, _)) =
            resolve_artist_row(&engine, &c.track.artist, &c.track.mb_artist_id)
        {
            art_pos.push(i);
            art_rows.push(row);
        } else {
            unmapped_pos.push(i);
        }
    }

    if !trk_rows.is_empty() {
        let batch =
            engine.score_table_rows(EntityTable::Recording, &trk_rows, &rq.query, rerank_opts);
        for (k, &pos) in trk_pos.iter().enumerate() {
            let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
            candidates[pos].score = rec_z_to_radio_score(z);
        }
    }

    if !art_rows.is_empty() {
        let batch = engine.score_table_rows(EntityTable::Artist, &art_rows, &rq.query, rerank_opts);
        for (k, &pos) in art_pos.iter().enumerate() {
            let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
            candidates[pos].score = rec_z_to_radio_score(discount_artist_fallback_z(z));
        }
    }

    for pos in unmapped_pos {
        candidates[pos].score *= FALLBACK_DAMPING_WHEN_REC_ACTIVE;
    }
}
