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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Album, Track};
    use crate::recommend::profile::tests::{fixture_engine, fixture_profile_toward};
    use crate::sonic::SonicIndex;
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    use crate::radio::types::CandidateSource;

    fn empty_seed(kind: &'static str) -> ResolvedSeed {
        ResolvedSeed {
            kind,
            label: String::new(),
            seed_track: None,
            seed_album: None,
            seed_tracks: Vec::new(),
            exclude_track_ids: HashSet::new(),
            artist_name: String::new(),
            qobuz_album_id: String::new(),
            qobuz_artist_id: 0,
            mb_artist_id: String::new(),
            genre: String::new(),
            year: 0,
        }
    }

    fn mapped_track() -> Track {
        Track {
            id: "local:t1".into(),
            mb_recording_id: "trk-a".into(),
            artist: "Artist A".into(),
            title: "Song A".into(),
            ..Default::default()
        }
    }

    fn mapped_album() -> Album {
        Album {
            id: "local:a1".into(),
            mb_release_group_id: "alb-a".into(),
            artist: "Artist A".into(),
            title: "Album A".into(),
            ..Default::default()
        }
    }

    fn offline_service() -> Arc<RecommendService> {
        let cat = Catalog::new_in_memory(vec![]);
        RecommendService::new(
            cat,
            None,
            Arc::new(SonicIndex::new()),
            PathBuf::from("/nonexistent-rec-dir"),
            CancellationToken::new(),
        )
    }

    // ------------------------------------------------------------------
    // rec_z_to_radio_score (pure mapping)
    // ------------------------------------------------------------------

    #[test]
    fn rec_z_maps_onto_radio_relevance_scale() {
        assert!((rec_z_to_radio_score(0.0) - 0.45).abs() < 1e-6);
        assert!((rec_z_to_radio_score(5.0) - 0.85).abs() < 1e-6);
        assert!((rec_z_to_radio_score(15.0) - 1.65).abs() < 1e-6);
    }

    #[test]
    fn rec_z_clamps_very_negative_scores() {
        // z is floored at -4 so the score never drops below 0.13.
        assert!((rec_z_to_radio_score(-10.0) - 0.13).abs() < 1e-6);
        assert!((rec_z_to_radio_score(-4.0) - 0.13).abs() < 1e-6);
    }

    // ------------------------------------------------------------------
    // build_seed_query
    // ------------------------------------------------------------------

    #[test]
    fn seed_query_prefers_seed_track_recording() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("track");
        seed.seed_track = Some(mapped_track());
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "recording");
    }

    #[test]
    fn seed_query_track_wins_even_for_album_kind() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("album");
        seed.seed_track = Some(mapped_track());
        seed.seed_album = Some(mapped_album());
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "recording");
    }

    #[test]
    fn seed_query_album_uses_seed_album_release_group() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("album");
        seed.seed_album = Some(mapped_album());
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "release_group");
    }

    #[test]
    fn seed_query_album_falls_back_to_first_tracks_album() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let alb = mapped_album();
        cat.store().upsert_album_with_tracks(&alb, &[]).unwrap();
        let mut seed = empty_seed("album");
        let mut tr = mapped_track();
        tr.album_id = "local:a1".into();
        seed.seed_tracks = vec![tr];
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "release_group");
    }

    #[test]
    fn seed_query_album_falls_back_to_artist() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("album");
        seed.artist_name = "Artist A".into();
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "artist");
    }

    #[test]
    fn seed_query_artist_seed_resolves_artist() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("artist");
        seed.artist_name = "Artist A".into();
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "artist");
    }

    #[test]
    fn seed_query_falls_back_to_genre_when_artist_unmapped() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("artist");
        seed.artist_name = "Nobody Known".into();
        seed.genre = "Jazz".into();
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");
        assert_eq!(rq.query.basis(), "genre");
    }

    #[test]
    fn seed_query_unresolvable_returns_none() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("artist");
        seed.artist_name = "Nobody Known".into();
        seed.genre = "Unknown Genre".into();
        assert!(build_seed_query(&engine, &seed, &cat).is_none());
    }

    // ------------------------------------------------------------------
    // RecommendService-bound guards (engine absent)
    // ------------------------------------------------------------------

    #[test]
    fn resolve_radio_rec_query_without_engine_returns_none() {
        let svc = offline_service();
        let mut seed = empty_seed("track");
        seed.seed_track = Some(mapped_track());
        assert!(resolve_radio_rec_query(&seed, &svc).is_none());
    }

    #[test]
    fn rescore_without_engine_leaves_candidate_scores_unchanged() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = empty_seed("track");
        seed.seed_track = Some(mapped_track());
        let rq = build_seed_query(&engine, &seed, &cat).expect("query");

        let svc = offline_service();
        let mut candidates = vec![
            Candidate {
                track: mapped_track(),
                score: 0.9,
                source: CandidateSource::Sonic,
            },
            Candidate {
                track: Track {
                    id: "local:unmapped".into(),
                    artist: "Nobody".into(),
                    title: "Nothing".into(),
                    ..Default::default()
                },
                score: 0.4,
                source: CandidateSource::LocalFallback,
            },
        ];
        rescore_candidates_with_recommender(&mut candidates, &svc, &rq);
        assert!((candidates[0].score - 0.9).abs() < 1e-6);
        assert!((candidates[1].score - 0.4).abs() < 1e-6);

        let opts = rerank_options_with_profile(None);
        rescore_candidates_with_options(&mut candidates, &svc, &rq, &opts);
        assert!((candidates[0].score - 0.9).abs() < 1e-6);
        assert!((candidates[1].score - 0.4).abs() < 1e-6);
    }

    #[test]
    fn rerank_options_with_profile_carries_cached_profile() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        let opts = rerank_options_with_profile(Some(&profile));
        assert!(opts.profile.is_some());
        assert_eq!(
            opts.personalization,
            crate::recommend::profile::DEFAULT_PERSONALIZATION
        );
    }
}
