//! Daily Mixes — a small shelf of artist-seeded radio mixes that rotates every day.
//!
//! The loop: pick seed artists from taste data, then let the existing radio engine build
//! each mix on demand from the artist seed (local library + Qobuz candidates).
//!
//! - Mix 1 roots the day in the current rotation: a date-seeded pick among the top
//!   recently-played artists (exploitation).
//! - Mixes 2..N are detours: taste-profile centers chosen far from the recent-listening
//!   centroid anchor each one, and the nearest library artist to each center is drawn
//!   date-seeded from its top neighborhood (exploration).
//!
//! Artist embeddings reuse the canonical album path: an artist's vector is the average of
//! their embedded library albums. Deterministic per local date; mixes never repeat an
//! artist within a day.

use std::sync::Arc;

use chrono::{Local, NaiveDate};
use serde::Serialize;
use tokio::sync::Mutex;

use crate::library::Catalog;
use crate::recommend::RecommendService;
use rand::RngExt;
use rand::SeedableRng;
use tacet_rec::RecommenderEngine;

/// Number of mixes built per day.
pub const DAILY_MIX_COUNT: usize = 3;
/// Candidates considered per exploration direction before the seeded draw.
const MIX_TOP_WINDOW: usize = 8;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyMix {
    pub mix_number: usize,
    pub artist_name: String,
    pub artwork_url: String,
    pub reason: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyMixesResponse {
    pub date: String,
    pub mixes: Vec<DailyMix>,
}

/// A library artist with the averaged embedding of their embedded albums.
struct ArtistEmbedding {
    /// Display name taken from the artist's first embedded album.
    name: String,
    /// Lowercased normalized key used for grouping and dedupe.
    key: String,
    embedding: Vec<f32>,
    artwork_url: String,
}

/// Build one day's mixes. Returns mixes in presentation order.
pub fn build_daily_mixes(
    catalog: &Catalog,
    engine: Option<&RecommenderEngine>,
    svc: &RecommendService,
    today: NaiveDate,
) -> DailyMixesResponse {
    let date = today.format("%Y-%m-%d").to_string();
    let Some(engine) = engine else {
        return DailyMixesResponse {
            date,
            mixes: Vec::new(),
        };
    };

    let mut rng = rand::rngs::StdRng::seed_from_u64(
        crate::dailypicks::daily_rng_seed(&date)
            .wrapping_mul(53)
            .wrapping_add(11),
    );
    let seeds = crate::dailypicks::collect_pick_seeds(catalog);
    let pool = artist_pool(engine, catalog);
    if pool.is_empty() {
        return DailyMixesResponse {
            date,
            mixes: Vec::new(),
        };
    }

    let mut mixes: Vec<DailyMix> = Vec::new();
    let mut used_keys: Vec<String> = Vec::new();

    // Mix 1: current rotation — seeded pick among the top recently-played artists.
    let mut recent: Vec<(String, String)> = Vec::new(); // (key, display name), recency order
    for (track, _) in &seeds.seed_tracks {
        let name = track.artist.trim();
        if name.is_empty() {
            continue;
        }
        let key = norm_artist_key(name);
        if !key.is_empty() && !recent.iter().any(|(k, _)| *k == key) {
            recent.push((key, name.to_string()));
        }
        if recent.len() >= MIX_TOP_WINDOW {
            break;
        }
    }
    if !recent.is_empty() {
        let idx = rng.random_range(0..recent.len());
        let (key, name) = recent[idx].clone();
        mixes.push(DailyMix {
            mix_number: mixes.len() + 1,
            artwork_url: pool
                .iter()
                .find(|a| a.key == key)
                .map(|a| a.artwork_url.clone())
                .unwrap_or_default(),
            artist_name: name,
            reason: "Rooted in what you've been playing lately".to_string(),
        });
        used_keys.push(key);
    }

    // Detours: taste centers far from the recent centroid anchor exploration mixes.
    let profile = svc.taste_profile();
    let mut centers: Vec<Vec<f32>> = Vec::new();
    if let Some(rc) = crate::dailypicks::recent_listening_centroid(engine, &seeds.seed_tracks)
        .filter(|v| v.iter().any(|x| *x != 0.0))
    {
        centers.extend(
            profile
                .as_deref()
                .map(|p| {
                    crate::dailypicks::select_spread_centroids(
                        &p.centers,
                        DAILY_MIX_COUNT - 1,
                        Some(&rc),
                    )
                })
                .unwrap_or_default(),
        );
    } else {
        centers.extend(
            profile
                .as_deref()
                .map(|p| {
                    crate::dailypicks::select_spread_centroids(&p.centers, DAILY_MIX_COUNT, None)
                })
                .unwrap_or_default(),
        );
    }

    for center in centers {
        if mixes.len() >= DAILY_MIX_COUNT {
            break;
        }
        let Some(pick) = draw_nearest_artist(&pool, &center, &used_keys, &mut rng) else {
            continue;
        };
        mixes.push(DailyMix {
            mix_number: mixes.len() + 1,
            artist_name: pick.name,
            artwork_url: pick.artwork_url,
            reason: "A detour into a different corner of your taste".to_string(),
        });
        used_keys.push(pick.key);
    }

    DailyMixesResponse { date, mixes }
}

/// Average embedding per library artist over their embedded albums, artwork from the first
/// embedded album, ordered by album id for deterministic iteration.
fn artist_pool(engine: &RecommenderEngine, catalog: &Catalog) -> Vec<ArtistEmbedding> {
    let (albums, _) = catalog
        .query_albums(&crate::library::AlbumFilter {
            group_versions: true,
            limit: 10_000,
            ..Default::default()
        })
        .unwrap_or_default();

    let mut by_key: Vec<ArtistEmbedding> = Vec::new();
    for alb in albums {
        if !alb.available {
            continue;
        }
        let key = norm_artist_key(&alb.artist);
        if key.is_empty() {
            continue;
        }
        let Some(emb) = crate::dailypicks::album_embedding_of(engine, catalog, &alb) else {
            continue;
        };
        match by_key.iter_mut().find(|a| a.key == key) {
            Some(a) => add_into(&mut a.embedding, &emb),
            None => by_key.push(ArtistEmbedding {
                name: alb.artist.trim().to_string(),
                key,
                embedding: emb,
                artwork_url: alb.artwork_url,
            }),
        }
    }
    by_key
}

/// Draw one artist near `center`: seeded pick within the top window, skipping artists used
/// earlier in the day. Returns None when no unused artist shares the embedding dimension.
fn draw_nearest_artist<R: rand::Rng>(
    pool: &[ArtistEmbedding],
    center: &[f32],
    used_keys: &[String],
    rng: &mut R,
) -> Option<ArtistEmbedding> {
    let norm = center
        .iter()
        .map(|v| v * v)
        .sum::<f32>()
        .sqrt()
        .max(f32::EPSILON);
    let mut near: Vec<(f32, usize)> = pool
        .iter()
        .enumerate()
        .filter(|(_, a)| a.embedding.len() == center.len() && !used_keys.contains(&a.key))
        .map(|(i, a)| {
            let dot: f32 = a
                .embedding
                .iter()
                .zip(center.iter())
                .map(|(x, y)| x * y)
                .sum();
            (dot / norm, i)
        })
        .collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    near.truncate(MIX_TOP_WINDOW);
    if near.is_empty() {
        return None;
    }
    let i = rng.random_range(0..near.len());
    let artist = &pool[near[i].1];
    Some(ArtistEmbedding {
        name: artist.name.clone(),
        key: artist.key.clone(),
        embedding: Vec::new(),
        artwork_url: artist.artwork_url.clone(),
    })
}

/// Accumulate `b` into `acc`, growing `acc` when it is still empty. Dimension mismatches
/// are ignored so partially-resolved pools do not corrupt the average.
fn add_into(acc: &mut Vec<f32>, b: &[f32]) {
    if acc.is_empty() {
        *acc = b.to_vec();
        return;
    }
    if acc.len() == b.len() {
        for (slot, v) in acc.iter_mut().zip(b) {
            *slot += v;
        }
    }
}

fn norm_artist_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Caches one build per `(date, engine_ready)`: once the day's shelf is built with a loaded
/// engine, rescans and enrichment must not reshuffle it — a local date always serves the
/// same mixes. Pre-engine empty builds are replaced as soon as the engine is ready.
pub struct DailyMixesService {
    recommend: Arc<RecommendService>,
    cache: Mutex<Option<CachedMixes>>,
}

struct CachedMixes {
    date: String,
    engine_ready: bool,
    resp: Arc<DailyMixesResponse>,
}

impl DailyMixesService {
    pub fn new(recommend: Arc<RecommendService>) -> Self {
        Self {
            recommend,
            cache: Mutex::new(None),
        }
    }

    pub async fn mixes(&self) -> Arc<DailyMixesResponse> {
        // Local calendar: mixes rotate at local midnight, like daily picks.
        let today = Local::now().date_naive();
        let date = today.format("%Y-%m-%d").to_string();
        let engine_ready = self.recommend.engine().is_some();

        if let Some(hit) = self.cache.lock().await.as_ref()
            && hit.date == date
            && hit.engine_ready == engine_ready
        {
            return Arc::clone(&hit.resp);
        }

        let resp = Arc::new(build_daily_mixes(
            &self.recommend.catalog,
            self.recommend.engine().as_deref(),
            &self.recommend,
            today,
        ));
        *self.cache.lock().await = Some(CachedMixes {
            date,
            engine_ready,
            resp: Arc::clone(&resp),
        });
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_artist_key_trims_and_lowercases() {
        assert_eq!(norm_artist_key("  Bon Iver "), "bon iver");
        assert_eq!(norm_artist_key(""), "");
    }

    #[test]
    fn add_into_skips_dimension_mismatch_and_grows_empty() {
        let mut acc: Vec<f32> = Vec::new();
        add_into(&mut acc, &[1.0, 2.0]);
        assert_eq!(acc, vec![1.0, 2.0]);
        add_into(&mut acc, &[0.5, 0.5]);
        assert_eq!(acc, vec![1.5, 2.5]);
        add_into(&mut acc, &[1.0]);
        assert_eq!(acc, vec![1.5, 2.5]);
    }
}
