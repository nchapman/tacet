//! Personalized "For You" album shelf for Home (`GET /api/v1/recommendations/for-you`).
//!
//! Supports two candidate-generation strategies behind one simple cached endpoint so we can
//! compare how each feels live:
//! - `catalog` (default): `tacet-rec` `recommend_release_groups` driven purely by the user's
//!   multi-interest `TasteProfile`, excluding owned library albums and hydrated lazily to
//!   Qobuz via `rec_qobuz_map`.
//! - `qobuz`: pure Pattern-1 Qobuz `/album/suggest` seeded from 1 representative library
//!   album per taste cluster (up to 5 clusters), then reranked by `TasteProfile`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use serde::Serialize;
use tacet_rec::{RecommenderEngine, ReleaseGroupRecommendOptions, TasteProfile};

use crate::library::{Album, AlbumFilter, Catalog};

use super::RecommendService;
use super::fusion::norm_key;
use super::local_index::resolve_album_row;
use super::profile::rerank_albums_by_profile;
use super::resolver::{AlbumLookupReq, hydrate_albums, resolve_cached_qobuz_album_id};

const MAX_CLUSTER_SEEDS: usize = 5;
const QOBUZ_SUGGEST_TIMEOUT: Duration = Duration::from_secs(3);
const MIN_ALBUM_TRACKS: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ForYouSource {
    /// Deep catalog discovery via `tacet-rec` `recommend_release_groups(profile)`.
    #[default]
    Catalog,
    /// Pattern-1 Qobuz `/album/suggest` from representative library cluster seeds, reranked by profile.
    Qobuz,
}

impl ForYouSource {
    pub fn parse(raw: Option<&str>) -> Result<Self, &'static str> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("catalog") => Ok(Self::Catalog),
            Some("qobuz") => Ok(Self::Qobuz),
            _ => Err("source must be one of: catalog, qobuz"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Qobuz => "qobuz",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForYouResponse {
    pub items: Vec<Album>,
    pub source: &'static str,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_sources: Vec<&'static str>,
}

pub(crate) struct CachedForYou {
    pub generation: u64,
    pub model_version: String,
    pub items: Vec<Album>,
}

fn album_key(a: &Album) -> String {
    format!("{}|{}", norm_key(&a.artist), norm_key(&a.title))
}

fn library_album_keys(catalog: &Catalog) -> (Vec<Album>, HashSet<String>) {
    let albums = catalog
        .query_albums(&AlbumFilter {
            limit: 100_000,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();
    let mut keys = HashSet::with_capacity(albums.len());
    for a in &albums {
        if a.available {
            keys.insert(album_key(a));
        }
    }
    (albums, keys)
}

pub(crate) async fn for_you_albums(
    svc: &RecommendService,
    source: ForYouSource,
    limit: usize,
) -> ForYouResponse {
    let limit = limit.clamp(1, 30);
    let Some(qobuz) = svc.connected_qobuz() else {
        return ForYouResponse {
            items: Vec::new(),
            source: source.as_str(),
            available_sources: Vec::new(),
        };
    };
    let Some(engine) = svc.engine() else {
        return ForYouResponse {
            items: Vec::new(),
            source: source.as_str(),
            available_sources: Vec::new(),
        };
    };
    let Some((profile, library_rgids)) = svc.taste_profile_with_rgids() else {
        return ForYouResponse {
            items: Vec::new(),
            source: source.as_str(),
            available_sources: Vec::new(),
        };
    };

    let available_sources = vec!["catalog", "qobuz"];
    let cur_gen = svc.catalog.catalog_generation();

    if let Some(cached) = svc.cached_for_you(source, cur_gen, &engine.model_version) {
        return ForYouResponse {
            items: cached.into_iter().take(limit).collect(),
            source: source.as_str(),
            available_sources,
        };
    }

    let built = match source {
        ForYouSource::Catalog => {
            build_catalog_for_you(svc, qobuz, &engine, &profile, &library_rgids, 18).await
        }
        ForYouSource::Qobuz => build_qobuz_for_you(svc, qobuz, &engine, &profile, 18).await,
    };

    if !built.is_empty() {
        svc.put_cached_for_you(source, cur_gen, engine.model_version.clone(), built.clone());
    }

    ForYouResponse {
        items: built.into_iter().take(limit).collect(),
        source: source.as_str(),
        available_sources,
    }
}

async fn build_catalog_for_you(
    svc: &RecommendService,
    qobuz: &crate::qobuz::Client,
    engine: &RecommenderEngine,
    profile: &TasteProfile,
    library_rgids: &[String],
    target: usize,
) -> Vec<Album> {
    let (_, owned_keys) = library_album_keys(&svc.catalog);
    let opts = ReleaseGroupRecommendOptions {
        limit: (target * 2).max(24),
        max_per_artist: 1,
        diversity: 0.35,
        exclude_release_group_mbids: library_rgids.to_vec(),
        profile: Some(profile.clone()),
        ..Default::default()
    };
    let Ok(resp) = engine.recommend_release_groups(&[], &[], &opts) else {
        return Vec::new();
    };

    let mut reqs = Vec::with_capacity(resp.release_groups.len());
    for rg in resp.release_groups {
        let key = format!("{}|{}", norm_key(&rg.artist), norm_key(&rg.title));
        if owned_keys.contains(&key) {
            continue;
        }
        reqs.push(AlbumLookupReq {
            mbid: rg.release_group_mbid,
            artist: rg.artist,
            title: rg.title,
        });
    }

    // Hydrate with a slightly larger uncached cap on first build (results cache permanently in rec_qobuz_map).
    let hydrated = hydrate_albums(
        &svc.catalog,
        qobuz,
        &svc.qobuz_resolve_sem,
        reqs,
        target,
        target,
    )
    .await;

    let mut out = Vec::with_capacity(hydrated.len());
    let mut seen_artists = HashSet::new();
    for alb in hydrated {
        if owned_keys.contains(&album_key(&alb)) {
            continue;
        }
        let ak = norm_key(&alb.artist);
        if !ak.is_empty() && !seen_artists.insert(ak) {
            continue;
        }
        out.push(alb);
    }
    out
}

fn pick_cluster_seed_albums(
    albums: &[Album],
    engine: &RecommenderEngine,
    profile: &TasteProfile,
) -> Vec<Album> {
    let resolved: Vec<(&Album, Vec<f32>)> = albums
        .iter()
        .filter(|a| a.available)
        .filter_map(|a| {
            let (_, row, _) = resolve_album_row(engine, a)?;
            Some((a, engine.album_embedding(row)))
        })
        .collect();
    if resolved.is_empty() {
        return Vec::new();
    }

    let mut seeds = Vec::new();
    let mut used_ids = HashSet::new();
    let mut used_artists = HashSet::new();
    for center in profile.centers.iter().take(MAX_CLUSTER_SEEDS) {
        let mut best: Option<(&Album, f32)> = None;
        for (alb, vec) in &resolved {
            if used_ids.contains(&alb.id) {
                continue;
            }
            let ak = norm_key(&alb.artist);
            if !ak.is_empty() && used_artists.contains(&ak) {
                continue;
            }
            let sim: f32 = vec
                .iter()
                .zip(center.vector.iter())
                .map(|(a, b)| a * b)
                .sum();
            if best.is_none_or(|(_, bs)| sim > bs) {
                best = Some((*alb, sim));
            }
        }
        if let Some((alb, _)) = best {
            used_ids.insert(alb.id.clone());
            used_artists.insert(norm_key(&alb.artist));
            seeds.push(alb.clone());
        }
    }
    seeds
}

async fn build_qobuz_for_you(
    svc: &RecommendService,
    qobuz: &crate::qobuz::Client,
    engine: &RecommenderEngine,
    profile: &TasteProfile,
    target: usize,
) -> Vec<Album> {
    let (library_albums, owned_keys) = library_album_keys(&svc.catalog);
    let seed_albums = pick_cluster_seed_albums(&library_albums, engine, profile);
    if seed_albums.is_empty() {
        return Vec::new();
    }

    let batches: Vec<Vec<Album>> = stream::iter(seed_albums)
        .map(|seed| async move {
            let qid = resolve_cached_qobuz_album_id(&svc.catalog, qobuz, &seed).await;
            if qid.is_empty() {
                return Vec::new();
            }
            match tokio::time::timeout(QOBUZ_SUGGEST_TIMEOUT, qobuz.similar_albums(&qid, 12)).await
            {
                Ok(Ok(items)) => items,
                _ => Vec::new(),
            }
        })
        .buffer_unordered(MAX_CLUSTER_SEEDS)
        .collect()
        .await;

    let mut dedup: HashMap<String, Album> = HashMap::new();
    for batch in batches {
        for alb in batch {
            if alb.track_count > 0 && alb.track_count < MIN_ALBUM_TRACKS {
                continue;
            }
            let key = album_key(&alb);
            if key == "|" || owned_keys.contains(&key) {
                continue;
            }
            dedup.entry(key).or_insert(alb);
        }
    }

    let mut pool: Vec<Album> = dedup.into_values().collect();
    rerank_albums_by_profile(&mut pool, engine, profile);

    let mut out = Vec::with_capacity(target);
    let mut seen_artists = HashSet::new();
    for alb in pool {
        let ak = norm_key(&alb.artist);
        if !ak.is_empty() && !seen_artists.insert(ak) {
            continue;
        }
        out.push(alb);
        if out.len() >= target {
            break;
        }
    }
    out
}
