//! Daily generator: auto-picks the day's mix seed artists from taste data.
//!
//! - Mix 1 roots the day in the current rotation: a date-seeded pick among the top
//!   recently-played artists (exploitation).
//! - Mixes 2..N are detours: taste-profile centers chosen far from the recent-listening
//!   centroid anchor each one, and the nearest library artist to each center is drawn
//!   date-seeded from its top neighborhood (exploration).
//!
//! Artist embeddings reuse the canonical album path: an artist's vector is the average of
//! their embedded albums, L2-normalized so ranking reflects direction, not album count.
//! Deterministic per local date; no artist repeats within a day.

use crate::library::Catalog;
use crate::recommend::RecommendService;
use rand::RngExt;
use rand::SeedableRng;
use tacet_rec::RecommenderEngine;

/// Number of mixes generated per day.
pub const DAILY_MIX_COUNT: usize = 3;
/// Candidates considered per exploration direction before the seeded draw.
const MIX_TOP_WINDOW: usize = 8;

/// One day's generated mix seed.
pub struct DailyMixSeed {
    /// 1-based position in the day's shelf.
    pub mix_number: usize,
    pub artist_name: String,
    pub artwork_url: String,
}

/// A library artist with the averaged embedding of their embedded albums.
struct ArtistEmbedding {
    /// Display name taken from the artist's first embedded album.
    name: String,
    /// Lowercased normalized key used for grouping and dedupe.
    key: String,
    /// Running sum of this artist's embedded album vectors; normalized to the
    /// per-album average before the pool is used for ranking.
    embedding: Vec<f32>,
    /// How many embedded albums contributed to `embedding`.
    count: usize,
    artwork_url: String,
}

/// Generate today's mix seeds.
pub fn generate(
    catalog: &Catalog,
    engine: &RecommenderEngine,
    svc: &RecommendService,
    today: chrono::NaiveDate,
) -> Vec<DailyMixSeed> {
    let date = today.format("%Y-%m-%d").to_string();
    let mut rng = rand::rngs::StdRng::seed_from_u64(
        crate::dailypicks::daily_rng_seed(&date)
            .wrapping_mul(53)
            .wrapping_add(11),
    );
    let seeds = crate::dailypicks::collect_pick_seeds(catalog);
    let pool = artist_pool(engine, catalog);
    if pool.is_empty() {
        return Vec::new();
    }

    let mut out: Vec<DailyMixSeed> = Vec::new();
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
        out.push(DailyMixSeed {
            mix_number: out.len() + 1,
            artwork_url: pool
                .iter()
                .find(|a| a.key == key)
                .map(|a| a.artwork_url.clone())
                .unwrap_or_default(),
            artist_name: name,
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
        if out.len() >= DAILY_MIX_COUNT {
            break;
        }
        let Some(pick) = draw_nearest_artist(&pool, &center, &used_keys, &mut rng) else {
            continue;
        };
        out.push(DailyMixSeed {
            mix_number: out.len() + 1,
            artist_name: pick.name,
            artwork_url: pick.artwork_url,
        });
        used_keys.push(pick.key);
    }

    out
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
            Some(a) => {
                add_into(&mut a.embedding, &emb);
                a.count += 1;
            }
            None => by_key.push(ArtistEmbedding {
                name: alb.artist.trim().to_string(),
                key,
                embedding: emb,
                count: 1,
                artwork_url: alb.artwork_url,
            }),
        }
    }
    // Average over each artist's albums and L2-normalize, so ranking reflects
    // direction (taste), not how many albums the artist has embedded.
    for a in by_key.iter_mut() {
        let n = a.count.max(1) as f32;
        for v in a.embedding.iter_mut() {
            *v /= n;
        }
        let norm: f32 = a.embedding.iter().map(|v| v * v).sum::<f32>().sqrt();
        if norm > 0.0 {
            for v in a.embedding.iter_mut() {
                *v /= norm;
            }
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
        count: 1,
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
