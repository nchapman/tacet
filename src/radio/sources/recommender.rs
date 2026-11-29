//! Embedded `tacet-rec` candidate generator and unified Bayesian rescorer for Radio.

use std::collections::{HashMap, HashSet};

use tacet_rec::{EntityTable, RecommenderEngine, RecordingRecommendOptions, RerankOptions};

use crate::library::Catalog;
use crate::recommend::RecommendService;
use crate::recommend::fusion::{norm_key, z_score};
use crate::recommend::local_index::{CONF_TIER0_MBID, resolve_track_row};
use crate::recommend::resolver::{TrackLookupReq, hydrate_tracks};
use crate::recommend::unified::{
    RecQuerySeed, build_album_rec_query, build_artist_rec_query, build_track_rec_query,
};

use super::super::seed::ResolvedSeed;
use super::super::types::{Candidate, CandidateSource, RadioScope};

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

/// Maps a fixed-background `tacet-rec` z-score + confidence onto Radio's `[0.15, 1.15]` scale.
fn rec_z_to_radio_score(z: f32, conf: f32) -> f32 {
    let eff_z = z * (conf / (conf + 0.15));
    (0.55 + 0.18 * eff_z).clamp(0.15, 1.15)
}

/// Generates radio candidates from embedded `tacet-rec` (local library via `score_table_rows`,
/// plus Pattern 2 catalog discovery lazily hydrated via Qobuz when `scope == All`).
pub(crate) async fn candidates_from_recommender(
    seed: &ResolvedSeed,
    recommend: &RecommendService,
    scope: RadioScope,
    limit: usize,
) -> (Vec<Candidate>, Option<RecQuerySeed>) {
    let Some(engine) = recommend.engine() else {
        return (Vec::new(), None);
    };
    let Some(rq) = build_seed_query(&engine, seed, &recommend.catalog) else {
        return (Vec::new(), None);
    };

    let mut out = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    collect_local_radio_tracks(
        &engine,
        recommend,
        seed,
        &rq,
        limit,
        &mut seen_ids,
        &mut out,
    );

    if scope == RadioScope::All {
        collect_pattern2_radio_tracks(
            &engine,
            recommend,
            seed,
            &rq,
            limit,
            &mut seen_ids,
            &mut out,
        )
        .await;
    }

    (out, Some(rq))
}

fn collect_local_radio_tracks(
    engine: &RecommenderEngine,
    recommend: &RecommendService,
    seed: &ResolvedSeed,
    rq: &RecQuerySeed,
    limit: usize,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<Candidate>,
) {
    let Some(lidx) = recommend.local_index() else {
        return;
    };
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
        .map(|(i, &s)| {
            let z = z_score(s, batch.bg_mean, batch.bg_std);
            let conf = rq.conf * lidx.track_row_list[i].2;
            (i, rec_z_to_radio_score(z, conf))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    for (i, score) in scored.into_iter().take(limit.max(40)) {
        let tid = &lidx.track_row_list[i].0;
        if seed.exclude_track_ids.contains(tid) || !seen_ids.insert(tid.clone()) {
            continue;
        }
        if let Some(tr) = recommend.catalog.track(tid) {
            out.push(Candidate {
                track: tr,
                score,
                source: CandidateSource::Recommender,
            });
        }
    }
}

async fn collect_pattern2_radio_tracks(
    engine: &RecommenderEngine,
    recommend: &RecommendService,
    seed: &ResolvedSeed,
    rq: &RecQuerySeed,
    limit: usize,
    seen_ids: &mut HashSet<String>,
    out: &mut Vec<Candidate>,
) {
    let Some(qobuz) = recommend.connected_qobuz() else {
        return;
    };
    let opts = RecordingRecommendOptions {
        limit: (limit / 2).clamp(12, 24),
        diversity: 0.30,
        ..Default::default()
    };
    let Ok(resp) = engine.recommend_recordings(&rq.seeds, &rq.cold, &opts) else {
        return;
    };
    let lidx = recommend.local_index();
    let resolved_rows: Vec<(usize, usize)> = resp
        .recordings
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            engine
                .resolve_track_index(&r.recording_mbid)
                .map(|(_, idx)| (i, idx))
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
    let mut score_by_mbid: HashMap<String, f32> = HashMap::new();
    for (idx, r) in resp.recordings.iter().enumerate() {
        if let Some(ref li) = lidx
            && let Some(row) = row_by_pos.get(&idx)
            && li.row_to_tracks.contains_key(row)
        {
            continue;
        }
        let artist = r.artists.first().map(|a| a.name.as_str()).unwrap_or("");
        if artist.is_empty() || norm_key(&r.title).is_empty() {
            continue;
        }
        let z = z_by_pos.get(&idx).copied().unwrap_or(1.5);
        score_by_mbid.insert(
            r.recording_mbid.clone(),
            rec_z_to_radio_score(z, rq.conf * CONF_TIER0_MBID),
        );
        reqs.push(TrackLookupReq {
            mbid: r.recording_mbid.clone(),
            artist: artist.to_string(),
            title: r.title.clone(),
            isrc: r.isrc.clone().unwrap_or_default(),
        });
    }

    let hydrated = hydrate_tracks(
        &recommend.catalog,
        qobuz,
        &recommend.qobuz_resolve_sem,
        reqs,
        12,
    )
    .await;
    for (mbid, tr) in hydrated {
        if seed.exclude_track_ids.contains(&tr.id) || !seen_ids.insert(tr.id.clone()) {
            continue;
        }
        let score = score_by_mbid.get(&mbid).copied().unwrap_or(0.85);
        out.push(Candidate {
            track: tr,
            score,
            source: CandidateSource::Recommender,
        });
    }
}

/// Applies symmetric `tacet-rec` consensus rescoring to candidates generated by other sources
/// (Qobuz `/radio/*`, `/dynamic/suggest`, `SonicIndex`, local fallback) so multi-signal
/// agreement rises cleanly to the top.
pub(crate) fn rescore_candidates_with_recommender(
    candidates: &mut [Candidate],
    engine: &RecommenderEngine,
    rq: &RecQuerySeed,
) {
    let mut positions = Vec::new();
    let mut rows = Vec::new();
    let mut confs = Vec::new();
    for (i, c) in candidates.iter().enumerate() {
        if c.source == CandidateSource::Recommender {
            continue;
        }
        if let Some((_, row, conf)) = resolve_track_row(engine, &c.track) {
            positions.push(i);
            rows.push(row);
            confs.push(conf);
        }
    }
    if rows.is_empty() {
        return;
    }
    let batch = engine.score_table_rows(
        EntityTable::Recording,
        &rows,
        &rq.query,
        &RerankOptions::default(),
    );
    for (k, &pos) in positions.iter().enumerate() {
        let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
        let conf = rq.conf * confs[k];
        let rec_score = rec_z_to_radio_score(z, conf);
        let c = &mut candidates[pos];
        // Blend original source score with tacet-rec score, plus a symmetric agreement bonus
        let blended = 0.55 * c.score + 0.45 * rec_score;
        let consensus = if z > 0.5 && c.score > 0.6 {
            (0.06 * z.min(2.5) * conf).min(0.14)
        } else {
            0.0
        };
        c.score = blended + consensus;
    }
}
