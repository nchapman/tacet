//! Whole-library multi-interest `TasteProfile` builder and cache.
//!
//! Resolves every available primary album in the unified `Catalog` (local library + synced
//! Qobuz favorites) into `tacet-rec` seeds and runs `RecommenderEngine::build_profile`
//! (weighted spherical k-means with per-artist damping and noise pruning). The resulting
//! `TasteProfile` is cached in memory per `(catalog_generation, model_version)` and passed
//! into `score_table_rows` for adaptively-gated personalization across Similar Albums,
//! Similar Artists, Similar Tracks, and Radio.

use std::sync::Arc;

use serde::Serialize;
use tacet_rec::{
    BuildProfileOptions, EntityTable, RecommenderEngine, RerankOptions, SeedSpec, SeedType,
    TasteProfile,
};

use crate::library::{Album, AlbumFilter, Catalog};

use super::local_candidates::score_local_index;
use super::local_index::{resolve_album_row, resolve_artist_row, resolve_track_row};

/// Default personalization weight passed to `tacet-rec` (`0.0..=0.6`, adaptively gated).
pub const DEFAULT_PERSONALIZATION: f32 = 0.25;

/// Lightweight summary of one discovered taste cluster for status / Settings display.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TasteClusterSummary {
    pub weight: f32,
    pub item_count: usize,
    pub top_genres: Vec<String>,
}

/// Lightweight summary of the cached `TasteProfile` (excludes raw 512-d vectors).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TasteProfileSummary {
    pub item_count: usize,
    pub clusters: Vec<TasteClusterSummary>,
}

/// Cached `TasteProfile` bound to a specific catalog generation and recommender bundle version.
pub struct CachedTasteProfile {
    pub generation: u64,
    pub model_version: String,
    pub profile: Arc<TasteProfile>,
    pub summary: TasteProfileSummary,
}

/// Builds `RerankOptions` carrying the optional cached `TasteProfile` at default strength.
pub fn rerank_options_with_profile(profile: Option<&TasteProfile>) -> RerankOptions {
    RerankOptions {
        profile: profile.cloned(),
        personalization: DEFAULT_PERSONALIZATION,
        ..Default::default()
    }
}

/// Builds a multi-interest `TasteProfile` from the user's entire unified library
/// (local albums + synced Qobuz favorites, deduplicated by `is_primary = 1`).
pub fn build_library_taste_profile(
    catalog: &Catalog,
    engine: &RecommenderEngine,
) -> Option<CachedTasteProfile> {
    let generation = catalog.catalog_generation();
    let albums = catalog
        .query_albums(&AlbumFilter {
            group_versions: true,
            limit: 100_000,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();

    let mut seeds: Vec<SeedSpec> = Vec::with_capacity(albums.len());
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
            continue;
        }
        if let Some((aid, _, _)) = resolve_artist_row(engine, &alb.artist, &alb.mb_artist_id) {
            seeds.push(SeedSpec {
                entity_type: SeedType::Artist,
                value: aid,
                weight: 0.8,
            });
            continue;
        }
        // Compilations / Various Artists or unmatched albums: fall back to individual tracks.
        if let Some(full) = catalog.album(&alb.id) {
            for tr in &full.tracks {
                if !tr.available {
                    continue;
                }
                if let Some((tid, _, _)) = resolve_track_row(engine, tr) {
                    seeds.push(SeedSpec {
                        entity_type: SeedType::Recording,
                        value: tid,
                        weight: 0.7,
                    });
                } else if let Some((aid, _, _)) =
                    resolve_artist_row(engine, &tr.artist, &tr.mb_artist_id)
                {
                    seeds.push(SeedSpec {
                        entity_type: SeedType::Artist,
                        value: aid,
                        weight: 0.6,
                    });
                }
            }
        }
    }

    if seeds.is_empty() {
        return None;
    }

    let built = engine
        .build_profile(&seeds, &BuildProfileOptions::default())
        .ok()?;
    if built.profile.centers.is_empty() {
        return None;
    }

    let summary = TasteProfileSummary {
        item_count: built.profile.item_count,
        clusters: built
            .profile
            .centers
            .iter()
            .map(|c| TasteClusterSummary {
                weight: c.weight,
                item_count: c.item_count,
                top_genres: c.top_genres.clone(),
            })
            .collect(),
    };

    Some(CachedTasteProfile {
        generation,
        model_version: engine.model_version.clone(),
        profile: Arc::new(built.profile),
        summary,
    })
}

/// Non-building snapshot for daily shelves. A changed generation can still
/// serve an existing edition but cannot be used to build a new one.
pub(crate) struct ReleaseProfile {
    pub engine: Arc<RecommenderEngine>,
    pub profile: Arc<TasteProfile>,
    pub generation: u64,
    pub variant: super::BundleVariant,
    pub operation: u64,
}

impl super::RecommendService {
    pub(crate) fn release_profile(&self) -> Option<ReleaseProfile> {
        use std::sync::atomic::Ordering::SeqCst;
        let operation = self.op_seq.load(SeqCst);
        let (variant, engine) = {
            let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.last_error.is_some() {
                return None;
            }
            (meta.variant, self.engine()?)
        };
        let cache = self.taste_profile.read().unwrap_or_else(|e| e.into_inner());
        let state = cache.as_ref()?;
        let built = state.built.as_ref()?;
        if !self.enabled()
            || self.loading.load(SeqCst)
            || self.downloading.load(SeqCst)
            || self.op_seq.load(SeqCst) != operation
            || engine.model_version.is_empty()
            || engine.model_version != built.model_version
            || built.profile.centers.is_empty()
        {
            return None;
        }
        Some(ReleaseProfile {
            engine,
            variant,
            operation,
            generation: state.generation,
            profile: built.profile.clone(),
        })
    }
}

/// Reranks a list of albums in place against the user's multi-interest `TasteProfile`
/// using `resolve_profile_query` + `score_table_rows`.
///
/// Exact `ReleaseGroup` matches score directly; albums not yet in the `ReleaseGroup` table
/// (e.g. brand-new releases) fall back to their `Artist` row with a `0.82x` discount.
/// Completely unmapped items keep their original order below matched items.
/// Personalized z-scores for candidate albums against the cached `TasteProfile`
/// (album embedding first, artist embedding as fallback). Entries whose artist
/// and album cannot both resolve to the index stay `NEG_INFINITY`.
pub fn score_albums_by_profile(
    albums: &[Album],
    engine: &RecommenderEngine,
    profile: &TasteProfile,
) -> Vec<f32> {
    let Ok(Some(rq)) = engine.resolve_profile_query(profile, &[]) else {
        return vec![f32::NEG_INFINITY; albums.len()];
    };
    score_albums_for_query(albums, engine, &rq)
}

/// Daily builds resolve the query before fetching any pages. An unavailable
/// query is not equivalent to a successful evaluation with no mapped albums.
pub(crate) fn score_albums_for_query(
    albums: &[Album],
    engine: &RecommenderEngine,
    rq: &tacet_rec::ResolvedQuery,
) -> Vec<f32> {
    let mut scores = vec![f32::NEG_INFINITY; albums.len()];

    let mut alb_pos = Vec::new();
    let mut alb_rows = Vec::new();
    let mut art_pos = Vec::new();
    let mut art_rows = Vec::new();
    for (i, alb) in albums.iter().enumerate() {
        if let Some((_, row, _)) = resolve_album_row(engine, alb) {
            alb_pos.push(i);
            alb_rows.push(row);
        } else if let Some((_, row, _)) = resolve_artist_row(engine, &alb.artist, &alb.mb_artist_id)
        {
            art_pos.push(i);
            art_rows.push(row);
        }
    }
    if alb_rows.is_empty() && art_rows.is_empty() {
        return scores;
    }

    let opts = RerankOptions::default();
    score_local_index(
        engine,
        EntityTable::ReleaseGroup,
        &alb_rows,
        &alb_pos,
        &art_rows,
        &art_pos,
        rq,
        &opts,
        &mut scores,
    );
    scores
}

pub fn rerank_albums_by_profile(
    albums: &mut [Album],
    engine: &RecommenderEngine,
    profile: &TasteProfile,
) {
    if albums.len() <= 1 {
        return;
    }
    let scores = score_albums_by_profile(albums, engine, profile);
    if scores.iter().all(|s| !s.is_finite()) {
        return;
    }

    let mut order: Vec<(usize, f32)> = scores
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            // Unmapped items sit gently below matched items in their original editorial order.
            let rank_val = if s.is_finite() {
                s
            } else {
                -2.0 - 0.01 * (i as f32)
            };
            (i, rank_val)
        })
        .collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let orig = albums.to_vec();
    for (dst, (src_idx, _)) in albums.iter_mut().zip(order) {
        *dst = orig[src_idx].clone();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::library::{SOURCE_LOCAL, SOURCE_TYPE_LOCAL, Track};
    use std::path::Path;
    use tacet_rec::{LoadOptions, OnnxLifecycle, ProfileCenter};

    // ------------------------------------------------------------------
    // Minimal synthetic `tacet-rec` bundle fixture (shared with the radio
    // recommender tests). Builds a tiny 4-dim f32 bundle on disk so the real
    // `RecommenderEngine` load path runs without the multi-GB production model.
    // ------------------------------------------------------------------

    pub(crate) const FIXTURE_MODEL_VERSION: &str = "fixture-v1";
    const DIM: usize = 4;

    fn unit(axis: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; DIM];
        v[axis] = 1.0;
        v
    }

    fn write_npy_f32(path: impl AsRef<Path>, rows: &[Vec<f32>]) {
        let path = path.as_ref();
        let n_rows = rows.len();
        let n_cols = if n_rows == 0 { DIM } else { rows[0].len() };
        let dict =
            format!("{{'descr': '<f4', 'fortran_order': False, 'shape': ({n_rows}, {n_cols}), }}");
        // Pad the header so the data section starts on a 64-byte boundary.
        let mut header = dict.into_bytes();
        while (10 + header.len() + 1) % 64 != 0 {
            header.push(b' ');
        }
        header.push(b'\n');
        let mut out = Vec::new();
        out.extend_from_slice(b"\x93NUMPY");
        out.push(1);
        out.push(0);
        out.extend_from_slice(&(header.len() as u16).to_le_bytes());
        out.extend_from_slice(&header);
        for row in rows {
            for &x in row {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        std::fs::write(path, out).unwrap();
    }

    fn write_npy_f32_1d(path: impl AsRef<Path>, vals: &[f32]) {
        write_npy_f32(path, &[vals.to_vec()]);
    }

    /// Serialized empty USearch dense index (0 vectors) accepted by `Index::view`.
    fn empty_usearch_bytes(dim: usize) -> Vec<u8> {
        let mut out = Vec::new();
        // Matrix dimensions: 0 rows, ceil(dim/8) bytes per b1 vector.
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(dim as u32).div_ceil(8).to_le_bytes());
        // 64-byte dense header.
        let mut head = [0u8; 64];
        head[..7].copy_from_slice(b"usearch");
        head[7..9].copy_from_slice(&2u16.to_le_bytes()); // major
        head[9..11].copy_from_slice(&26u16.to_le_bytes()); // minor
        head[11..13].copy_from_slice(&6u16.to_le_bytes()); // patch
        head[13] = b'b'; // hamming metric
        head[14] = 1; // b1x8 scalar
        head[15] = 14; // u64 key
        head[16] = 15; // u32 compressed slot
        head[33..41].copy_from_slice(&(dim as u64).to_le_bytes());
        out.extend_from_slice(&head);
        // 40-byte graph header with size = 0 (empty index).
        out.extend_from_slice(&[0u8; 40]);
        out
    }

    fn write_fixture_metadata(dir: &Path) {
        let conn = rusqlite::Connection::open(dir.join("metadata.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE aliases(ns TEXT, external_id TEXT, canonical_id TEXT);
             CREATE TABLE artist_names(name_key TEXT, artist_id TEXT);
             INSERT INTO aliases VALUES('track','Artist A - Song A','trk-a');
             INSERT INTO aliases VALUES('track','Artist B - Song B','trk-b');
             INSERT INTO aliases VALUES('album','Artist A - Album A','alb-a');
             INSERT INTO aliases VALUES('album','Artist B - Album B','alb-b');
             INSERT INTO artist_names VALUES('artist a','art-a');
             INSERT INTO artist_names VALUES('artist b','art-b');",
        )
        .unwrap();
    }

    /// Loads a real `RecommenderEngine` from a tiny synthetic bundle. The returned
    /// `TempDir` must be kept alive for the lifetime of the engine (mmap'd files).
    pub(crate) fn fixture_engine() -> (RecommenderEngine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(
            p.join("model_meta.json"),
            format!("{{\"model_version\":\"{FIXTURE_MODEL_VERSION}\",\"storage_format\":\"f32\"}}"),
        )
        .unwrap();
        std::fs::write(p.join("track_ids.json"), "[\"trk-a\",\"trk-b\"]").unwrap();
        std::fs::write(p.join("album_ids.json"), "[\"alb-a\",\"alb-b\"]").unwrap();
        std::fs::write(p.join("album_lp_ids.json"), "[\"alb-a\",\"alb-b\"]").unwrap();
        std::fs::write(p.join("artist_ids.json"), "[\"art-a\",\"art-b\"]").unwrap();
        std::fs::write(p.join("genre_ids.json"), "[\"Jazz\",\"Electronic\"]").unwrap();
        write_npy_f32_1d(p.join("rht_signs.npy"), &[1.0; DIM]);
        write_npy_f32(p.join("track_embeddings.npy"), &[unit(0), unit(1)]);
        write_npy_f32(p.join("album_embeddings.npy"), &[unit(0), unit(1)]);
        write_npy_f32(p.join("artist_embeddings.npy"), &[unit(0), unit(1)]);
        write_npy_f32(p.join("genre_embeddings.npy"), &[unit(0), unit(1)]);
        for name in [
            "tracks_b1.usearch",
            "albums_lp_b1.usearch",
            "artists_b1.usearch",
        ] {
            std::fs::write(p.join(name), empty_usearch_bytes(DIM)).unwrap();
        }
        write_fixture_metadata(p);
        let opts = LoadOptions {
            low_memory: true,
            build_search_index: Some(false),
            sqlite_mmap_bytes: Some(0),
            onnx_lifecycle: Some(OnnxLifecycle::Ephemeral),
        };
        let engine = RecommenderEngine::load_with_options(p, &opts).expect("load fixture bundle");
        (engine, dir)
    }

    pub(crate) fn fixture_profile_toward(axis: usize, engine: &RecommenderEngine) -> TasteProfile {
        let seeds = [SeedSpec {
            entity_type: SeedType::ReleaseGroup,
            value: if axis == 0 {
                "alb-a".into()
            } else {
                "alb-b".into()
            },
            weight: 1.0,
        }];
        engine
            .build_profile(&seeds, &BuildProfileOptions::default())
            .unwrap()
            .profile
    }

    // ------------------------------------------------------------------
    // Catalog seeding helpers
    // ------------------------------------------------------------------

    fn local_album(id: &str, artist: &str, title: &str) -> Album {
        Album {
            id: id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            artist: artist.into(),
            title: title.into(),
            available: true,
            ..Default::default()
        }
    }

    fn local_track(id: &str, album_id: &str, artist: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            album_id: album_id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            artist: artist.into(),
            title: title.into(),
            available: true,
            ..Default::default()
        }
    }

    fn seed_album(cat: &Catalog, alb: &Album, tracks: &[Track]) {
        cat.store().upsert_album_with_tracks(alb, tracks).unwrap();
    }

    // ------------------------------------------------------------------
    // rerank_options_with_profile
    // ------------------------------------------------------------------

    #[test]
    fn rerank_options_without_profile_uses_default_strength() {
        let opts = rerank_options_with_profile(None);
        assert!(opts.profile.is_none());
        assert_eq!(opts.personalization, DEFAULT_PERSONALIZATION);
    }

    #[test]
    fn rerank_options_with_profile_clones_profile_at_default_strength() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        let opts = rerank_options_with_profile(Some(&profile));
        let carried = opts.profile.expect("profile carried");
        assert_eq!(carried.model_version, profile.model_version);
        assert_eq!(carried.centers.len(), profile.centers.len());
        assert_eq!(opts.personalization, DEFAULT_PERSONALIZATION);
    }

    // ------------------------------------------------------------------
    // build_library_taste_profile
    // ------------------------------------------------------------------

    #[test]
    fn build_profile_empty_library_returns_none() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        assert!(build_library_taste_profile(&cat, &engine).is_none());
    }

    #[test]
    fn build_profile_unmapped_library_returns_none() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        seed_album(&cat, &local_album("local:x", "Nobody", "Nothing"), &[]);
        assert!(build_library_taste_profile(&cat, &engine).is_none());
    }

    #[test]
    fn build_profile_skips_unavailable_albums() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut alb = local_album("local:a", "Artist A", "Album A");
        alb.mb_release_group_id = "alb-a".into();
        alb.available = false;
        seed_album(&cat, &alb, &[]);
        assert!(build_library_taste_profile(&cat, &engine).is_none());
    }

    #[test]
    fn build_profile_maps_release_groups_and_stamps_generation() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut a = local_album("local:a", "Artist A", "Album A");
        a.mb_release_group_id = "alb-a".into();
        let mut b = local_album("local:b", "Artist B", "Album B");
        b.mb_release_group_id = "alb-b".into();
        seed_album(&cat, &a, &[]);
        seed_album(&cat, &b, &[]);

        let built = build_library_taste_profile(&cat, &engine).expect("profile built");
        assert_eq!(built.generation, cat.catalog_generation());
        assert_eq!(built.model_version, FIXTURE_MODEL_VERSION);
        assert_eq!(built.summary.item_count, 2);
        assert!(!built.summary.clusters.is_empty());
        let weight_sum: f32 = built.summary.clusters.iter().map(|c| c.weight).sum();
        assert!((weight_sum - 1.0).abs() < 1e-3);
    }

    #[test]
    fn build_profile_falls_back_to_artist_when_album_unmapped() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        // No release-group MBID / barcode / title match, but the artist name resolves.
        seed_album(
            &cat,
            &local_album("local:a", "Artist A", "Unknown Title"),
            &[],
        );
        let built = build_library_taste_profile(&cat, &engine).expect("profile built");
        assert_eq!(built.summary.item_count, 1);
    }

    #[test]
    fn build_profile_falls_back_to_tracks_for_compilations() {
        let (engine, _dir) = fixture_engine();
        let cat = Catalog::new_in_memory(vec![]);
        let mut comp = local_album("local:comp", "Various Artists", "Hits");
        comp.mb_release_group_id = String::new();
        let mut t1 = local_track("local:t1", "local:comp", "Artist A", "Song A");
        t1.mb_recording_id = "trk-a".into();
        // t2 has no recording match but its artist resolves (artist fallback weight).
        let t2 = local_track("local:t2", "local:comp", "Artist B", "Mystery Song");
        seed_album(&cat, &comp, &[t1, t2]);
        let built = build_library_taste_profile(&cat, &engine).expect("profile built");
        assert_eq!(built.summary.item_count, 2);
    }

    // ------------------------------------------------------------------
    // rerank_albums_by_profile
    // ------------------------------------------------------------------

    fn mapped_album(id: &str, rg: &str) -> Album {
        let mut a = local_album(id, "Artist", "Title");
        a.mb_release_group_id = rg.into();
        a
    }

    #[test]
    fn rerank_orders_exact_matches_by_profile_affinity() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        let mut albums = vec![mapped_album("b", "alb-b"), mapped_album("a", "alb-a")];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        assert_eq!(albums[0].id, "a");
        assert_eq!(albums[1].id, "b");
    }

    #[test]
    fn rerank_exact_release_group_beats_discounted_artist_fallback() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        // Both point at the same e0 embedding, but the artist-only fallback is discounted.
        let mut artist_only = local_album("artist", "Artist A", "Unmapped Title");
        artist_only.mb_artist_id = "art-a".into();
        let exact = mapped_album("exact", "alb-a");
        let mut albums = vec![artist_only, exact];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        assert_eq!(albums[0].id, "exact");
        assert_eq!(albums[1].id, "artist");
    }

    #[test]
    fn rerank_artist_only_fallback_orders_by_discounted_affinity() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        // Neither album maps to a release-group row; both fall back to their artist row.
        let mut a = local_album("a", "Artist A", "Unmapped Title A");
        a.mb_artist_id = "art-a".into();
        let mut b = local_album("b", "Artist B", "Unmapped Title B");
        b.mb_artist_id = "art-b".into();
        let mut albums = vec![b, a];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        assert_eq!(albums[0].id, "a");
        assert_eq!(albums[1].id, "b");
    }

    #[test]
    fn rerank_keeps_unmapped_items_below_matched_in_original_order() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        let mut albums = vec![
            local_album("u1", "Nobody", "Nothing"),
            mapped_album("b", "alb-b"),
            local_album("u2", "Nobody", "Nothing Else"),
            mapped_album("a", "alb-a"),
        ];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        let ids: Vec<&str> = albums.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "u1", "u2"]);
    }

    #[test]
    fn rerank_single_or_empty_list_is_noop() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        let mut empty: Vec<Album> = vec![];
        rerank_albums_by_profile(&mut empty, &engine, &profile);
        assert!(empty.is_empty());
        let mut one = vec![mapped_album("a", "alb-a")];
        rerank_albums_by_profile(&mut one, &engine, &profile);
        assert_eq!(one[0].id, "a");
    }

    #[test]
    fn rerank_all_unmapped_is_noop() {
        let (engine, _dir) = fixture_engine();
        let profile = fixture_profile_toward(0, &engine);
        let mut albums = vec![
            local_album("u1", "Nobody", "Nothing"),
            local_album("u2", "Nobody", "More"),
        ];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        assert_eq!(albums[0].id, "u1");
        assert_eq!(albums[1].id, "u2");
    }

    #[test]
    fn rerank_mismatched_profile_model_version_is_noop() {
        let (engine, _dir) = fixture_engine();
        let mut profile = fixture_profile_toward(0, &engine);
        profile.model_version = "some-other-model".into();
        let mut albums = vec![mapped_album("b", "alb-b"), mapped_album("a", "alb-a")];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        assert_eq!(albums[0].id, "b");
        assert_eq!(albums[1].id, "a");
    }

    #[test]
    fn rerank_empty_profile_centers_is_noop() {
        let (engine, _dir) = fixture_engine();
        let profile = TasteProfile {
            model_version: FIXTURE_MODEL_VERSION.into(),
            dim: DIM,
            centers: Vec::<ProfileCenter>::new(),
            item_count: 0,
        };
        let mut albums = vec![mapped_album("b", "alb-b"), mapped_album("a", "alb-a")];
        rerank_albums_by_profile(&mut albums, &engine, &profile);
        assert_eq!(albums[0].id, "b");
    }
}
