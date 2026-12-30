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

use crate::dailypicks::{self, edition::HomeSession};
use crate::library::{Album, Catalog};
use crate::recommend::RecommendService;
use rand::RngExt;
use rand::SeedableRng;
use tacet_rec::RecommenderEngine;

/// Maximum number of mixes generated per day.
pub const DAILY_MIX_COUNT: usize = 6;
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
    let Some(session) = HomeSession::capture(svc) else {
        return vec![];
    };
    let Ok(albums) = dailypicks::grouped_albums(catalog) else {
        return vec![];
    };
    let embedded: Vec<_> = albums
        .into_iter()
        .filter(|a| a.available)
        .filter_map(|album| {
            let emb = dailypicks::album_embedding_of(engine, catalog, &album)?;
            Some((album, emb))
        })
        .collect();
    let result = select(
        catalog,
        engine,
        svc,
        today,
        &session,
        artist_pool(&embedded),
    );
    result.filter(|_| session.current(svc)).unwrap_or_default()
}

pub(super) async fn complete(
    svc: &RecommendService,
    session: &HomeSession,
) -> Option<Vec<DailyMixSeed>> {
    let engine = svc.engine()?;
    let embedded = dailypicks::embedded_albums(&engine, &svc.catalog)
        .await
        .ok()?;
    select(
        &svc.catalog,
        &engine,
        svc,
        session.date,
        session,
        artist_pool(&embedded),
    )
}

fn select(
    catalog: &Catalog,
    engine: &RecommenderEngine,
    svc: &RecommendService,
    today: chrono::NaiveDate,
    session: &HomeSession,
    pool: Vec<ArtistEmbedding>,
) -> Option<Vec<DailyMixSeed>> {
    let date = today.format("%Y-%m-%d").to_string();
    let mut rng = rand::rngs::StdRng::seed_from_u64(
        crate::dailypicks::daily_rng_seed(&date)
            .wrapping_mul(53)
            .wrapping_add(11),
    );
    let seeds = dailypicks::collect_pick_seeds(catalog, !session.authenticated).ok()?;
    if pool.is_empty() {
        return Some(Vec::new());
    }

    let mut out: Vec<DailyMixSeed> = Vec::new();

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
    }

    // Detours: taste centers far from the recent centroid anchor exploration mixes.
    let profile = svc.taste_profile();
    let recent_center = crate::dailypicks::recent_listening_centroid(engine, &seeds.seed_tracks)
        .filter(|v| v.iter().any(|x| *x != 0.0));
    if let Some(profile) = profile.as_deref() {
        let centers = crate::dailypicks::select_spread_centroids(
            &profile.centers,
            DAILY_MIX_COUNT - out.len(),
            recent_center.as_deref(),
        );
        append_detours(&mut out, &pool, &centers, &mut rng);
    }
    Some(out)
}

fn append_detours<R: rand::Rng>(
    out: &mut Vec<DailyMixSeed>,
    pool: &[ArtistEmbedding],
    centers: &[Vec<f32>],
    rng: &mut R,
) {
    let mut used_keys: Vec<_> = out
        .iter()
        .map(|s| norm_artist_key(&s.artist_name))
        .collect();
    // Visit every direction before revisiting any, preserving the initial seeded draws.
    while out.len() < DAILY_MIX_COUNT {
        let before = out.len();
        for center in centers {
            let Some(pick) = draw_nearest_artist(pool, center, &used_keys, rng) else {
                continue;
            };
            used_keys.push(pick.key);
            out.push(DailyMixSeed {
                mix_number: out.len() + 1,
                artist_name: pick.name,
                artwork_url: pick.artwork_url,
            });
            if out.len() == DAILY_MIX_COUNT {
                return;
            }
        }
        if out.len() == before {
            break;
        }
    }
}

/// Average embedding per library artist over their embedded albums, artwork from the first
/// embedded album, ordered by album id for deterministic iteration.
fn artist_pool(embedded: &[(Album, Vec<f32>)]) -> Vec<ArtistEmbedding> {
    // Use a map only for lookup; the vector preserves first-seen order, which
    // breaks ties in the date-seeded nearest-artist draw.
    let mut positions = std::collections::HashMap::<String, usize>::new();
    let mut by_key: Vec<ArtistEmbedding> = Vec::new();
    for (alb, emb) in embedded {
        let key = norm_artist_key(&alb.artist);
        if key.is_empty() {
            continue;
        }
        if let Some(&index) = positions.get(&key) {
            let a = &mut by_key[index];
            add_into(&mut a.embedding, emb);
            a.count += 1;
        } else {
            positions.insert(key.clone(), by_key.len());
            by_key.push(ArtistEmbedding {
                name: alb.artist.trim().to_string(),
                key,
                embedding: emb.clone(),
                count: 1,
                artwork_url: alb.artwork_url.clone(),
            });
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

    fn detour_shelf(pool_size: usize, centers: &[Vec<f32>]) -> Vec<DailyMixSeed> {
        let pool: Vec<_> = (0..pool_size)
            .map(|i| ArtistEmbedding {
                name: format!("Artist {i}"),
                key: format!("artist {i}"),
                embedding: vec![1.0; 1 + i % 2],
                count: 1,
                artwork_url: String::new(),
            })
            .collect();
        let mut out = vec![DailyMixSeed {
            mix_number: 1,
            artist_name: "Artist 0".into(),
            artwork_url: String::new(),
        }];
        append_detours(
            &mut out,
            &pool,
            centers,
            &mut rand::rngs::StdRng::seed_from_u64(42),
        );
        out
    }

    #[test]
    fn revisits_centers_in_order_to_fill_six_distinct_mixes() {
        let centers = [vec![1.0], vec![1.0, 1.0]];
        let shelf = detour_shelf(16, &centers);
        assert_eq!(shelf.len(), 6);
        let mut names = std::collections::HashSet::new();
        for (i, mix_seed) in shelf.iter().enumerate() {
            assert_eq!(mix_seed.mix_number, i + 1);
            assert!(names.insert(&mix_seed.artist_name));
            if i > 0 {
                let artist: usize = mix_seed
                    .artist_name
                    .strip_prefix("Artist ")
                    .unwrap()
                    .parse()
                    .unwrap();
                assert_eq!(artist % 2, (i - 1) % 2);
            }
        }
        let replay = detour_shelf(16, &centers);
        assert!(
            shelf
                .iter()
                .zip(replay)
                .all(|(a, b)| a.artist_name == b.artist_name)
        );
    }

    #[test]
    fn exhausted_or_missing_centers_do_not_pad_the_shelf() {
        let shelf = detour_shelf(4, &[vec![1.0]]);
        assert_eq!(
            shelf
                .iter()
                .map(|s| s.artist_name.as_str())
                .collect::<Vec<_>>(),
            ["Artist 0", "Artist 2"]
        );
        assert_eq!(detour_shelf(4, &[]).len(), 1);
    }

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
