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
    BuildProfileOptions, RecommenderEngine, RerankOptions, SeedSpec, SeedType, TasteProfile,
};

use crate::library::{AlbumFilter, Catalog};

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
