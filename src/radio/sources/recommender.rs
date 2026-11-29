//! Embedded `tacet-rec` candidate generator and uniform reranker for Radio.
//!
//! Mirrors the simple `Gather → Rerank` pattern used by Similar Albums / Artists / Tracks:
//! 1. Gather local `tacet-rec` candidates (zero network calls) alongside Sonic, local
//!    fallback, and Qobuz Pattern 1 radio candidates.
//! 2. Rerank the entire candidate pool uniformly with `tacet-rec` (exact recording first,
//!    shared-space artist fallback for tracks without MBIDs/ISRCs), leaving unmapped
//!    candidates on a dampened fallback score.

use std::collections::HashSet;

use tacet_rec::{EntityTable, RecommenderEngine, RerankOptions};

use crate::library::Catalog;
use crate::recommend::RecommendService;
use crate::recommend::fusion::z_score;
use crate::recommend::local_index::{resolve_artist_row, resolve_track_row};
use crate::recommend::unified::{
    RecQuerySeed, build_album_rec_query, build_artist_rec_query, build_track_rec_query,
};

use super::super::seed::ResolvedSeed;
use super::super::types::{Candidate, CandidateSource};

/// Damping applied to unmapped fallback candidates (Sonic / Qobuz / local fallback) when
/// `tacet-rec` is actively scoring the rest of the radio pool.
const FALLBACK_DAMPING_WHEN_REC_ACTIVE: f32 = 0.5;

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
    if seed.kind == "album"
        && let Some(first) = seed.seed_tracks.first()
        && let Some(alb) = catalog.album(&first.album_id)
        && let Some(rq) = build_album_rec_query(engine, &alb)
    {
        return Some(rq);
    }
    build_artist_rec_query(engine, &seed.artist_name, &seed.mb_artist_id, &seed.genre)
}

/// Maps a fixed-background `tacet-rec` z-score onto Radio's relevance scale without
/// clamping high-sigma matches (`z = 0 -> 0.45`, `z = 5 -> 0.85`, `z = 15 -> 1.65`).
fn rec_z_to_radio_score(z: f32) -> f32 {
    0.45 + 0.08 * z.max(-4.0)
}

/// Generates local radio candidates from embedded `tacet-rec` (purely in-memory, zero
/// network calls) and returns the resolved seed query for reranking the full pool.
pub(crate) fn candidates_from_recommender(
    seed: &ResolvedSeed,
    recommend: &RecommendService,
    limit: usize,
) -> (Vec<Candidate>, Option<RecQuerySeed>) {
    let Some(engine) = recommend.engine() else {
        return (Vec::new(), None);
    };
    let Some(rq) = build_seed_query(&engine, seed, &recommend.catalog) else {
        return (Vec::new(), None);
    };

    let Some(lidx) = recommend.local_index() else {
        return (Vec::new(), Some(rq));
    };
    if lidx.track_row_list.is_empty() {
        return (Vec::new(), Some(rq));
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

    let mut out = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for (i, z) in scored.into_iter().take((limit * 2).max(40)) {
        let (ref tid, _, _) = lidx.track_row_list[i];
        if seed.exclude_track_ids.contains(tid) || !seen_ids.insert(tid.clone()) {
            continue;
        }
        let Some(tr) = recommend.catalog.track(tid) else {
            continue;
        };
        out.push(Candidate {
            track: tr,
            score: rec_z_to_radio_score(z),
            source: CandidateSource::Recommender,
        });
    }

    (out, Some(rq))
}

/// Uniformly reranks all non-`Recommender` radio candidates (Qobuz, Sonic, local fallback)
/// using `tacet-rec` as the primary oracle (exact recording first, shared-space artist
/// fallback otherwise). Unmapped candidates keep a dampened fallback score.
pub(crate) fn rescore_candidates_with_recommender(
    candidates: &mut [Candidate],
    engine: &RecommenderEngine,
    rq: &RecQuerySeed,
) {
    let mut trk_pos = Vec::new();
    let mut trk_rows = Vec::new();
    let mut art_pos = Vec::new();
    let mut art_rows = Vec::new();
    let mut unmapped_pos = Vec::new();

    for (i, c) in candidates.iter().enumerate() {
        if c.source == CandidateSource::Recommender {
            continue;
        }
        if let Some((_, row, _)) = resolve_track_row(engine, &c.track) {
            trk_pos.push(i);
            trk_rows.push(row);
        } else if let Some((_, row, _)) = resolve_artist_row(engine, &c.track.artist, "") {
            art_pos.push(i);
            art_rows.push(row);
        } else {
            unmapped_pos.push(i);
        }
    }

    if !trk_rows.is_empty() {
        let batch = engine.score_table_rows(
            EntityTable::Recording,
            &trk_rows,
            &rq.query,
            &RerankOptions::default(),
        );
        for (k, &pos) in trk_pos.iter().enumerate() {
            let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
            candidates[pos].score = rec_z_to_radio_score(z);
        }
    }

    if !art_rows.is_empty() {
        let batch = engine.score_table_rows(
            EntityTable::Artist,
            &art_rows,
            &rq.query,
            &RerankOptions::default(),
        );
        for (k, &pos) in art_pos.iter().enumerate() {
            let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
            candidates[pos].score = rec_z_to_radio_score(z);
        }
    }

    for pos in unmapped_pos {
        candidates[pos].score *= FALLBACK_DAMPING_WHEN_REC_ACTIVE;
    }
}
