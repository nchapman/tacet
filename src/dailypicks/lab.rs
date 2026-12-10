//! EXPERIMENT (TACET_PICK_LAB): compare daily-pick selection strategies over one shared
//! pool of Qobuz arrivals per simulated day. Fetches anchors + similar-album pools once
//! per day, then applies each strategy to the same pool so the rows are directly
//! comparable. Prints rows with diversity math and writes a markdown report.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, Utc};
use rand::RngExt;
use rand::SeedableRng;
use tacet_rec::RecommenderEngine;

use crate::library::{Album, Catalog};
use crate::recommend::RecommendService;

use super::{
    MAX_ANCHOR_CENTROIDS, REPRESENTATIVES_PER_CENTER, collect_pick_seeds, daily_rng_seed,
    recent_listening_centroid, sample_taste_anchors, select_spread_centroids,
};

const SIM_DAYS: usize = 5;
const ROW_LEN: usize = 6;
const PER_DIRECTION: usize = ROW_LEN / MAX_ANCHOR_CENTROIDS; // 2
/// Pool window each strategy draws from per direction (seeded variants sample inside it).
const TOP_WINDOW: usize = 6;
/// Report output path.
const OUT_PATH: &str = "/tmp/pick_lab.md";

/// One candidate arrival: album plus which direction (anchor centroid) produced it.
#[derive(Clone)]
struct Arrival {
    album: Album,

    /// Zero-based rank within the direction's Qobuz similarity order.
    rank: usize,
}

/// All Qobuz arrivals for one simulated day, grouped by direction.
struct DayPools {
    date: String,
    pools: Vec<Vec<Arrival>>,
}

pub async fn run(
    catalog: &Arc<Catalog>,
    svc: Arc<RecommendService>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Wait for the recommender engine to finish loading.
    let engine = match tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            if let Some(e) = svc.engine() {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    {
        Ok(e) => e,
        Err(_) => return Err("recommender engine did not become ready in 180s".into()),
    };
    println!("engine ready; simulating {} days…", SIM_DAYS);

    let seeds = collect_pick_seeds(catalog);
    let hard_excluded = seeds.suppressed_album_ids.clone();

    // Albums shown in earlier simulated days feed the seen-window of later days.
    let mut seen: HashSet<String> = HashSet::new();

    let mut out = String::new();
    out.push_str("# Daily Picks selection-strategy lab\n\n");
    out.push_str(&format!("- row length: {}\n\n", ROW_LEN));

    for day in 0..SIM_DAYS {
        let date = Utc::now().date_naive() + chrono::Duration::days(day as i64 + 1);
        let pools =
            build_day_pools(catalog, &engine, &svc, &seeds, &date, &hard_excluded, &seen).await?;

        out.push_str(&format!("\n## {}\n\n", pools.date));
        for (dir, pool) in pools.pools.iter().enumerate() {
            let label = if dir == 0 { "near-now" } else { "far" };
            out.push_str(&format!(
                "**direction {dir} ({label})** — {} fresh arrivals: ",
                pool.len()
            ));
            let names: Vec<String> = pool
                .iter()
                .take(TOP_WINDOW)
                .map(|a| format!("{} — {}", a.album.artist, a.album.title))
                .collect();
            out.push_str(&names.join("; "));
            out.push_str("\n\n");
        }

        let rows = all_strategies(catalog, &engine, &pools, &pools.date);
        for (name, row) in &rows {
            out.push_str(&format_strategy_row(catalog, name, row, &engine));
        }

        // Later days must not re-show what earlier days surfaced.
        for (_, row) in rows {
            for alb in row.albums {
                seen.insert(alb.id);
            }
        }
    }

    std::fs::write(OUT_PATH, &out)?;
    println!("report written to {OUT_PATH}");
    Ok(())
}

/// Anchors + Qobuz similar-album pools for one simulated day.
#[allow(clippy::too_many_lines)]
async fn build_day_pools(
    catalog: &Arc<Catalog>,
    engine: &RecommenderEngine,
    svc: &RecommendService,
    seeds: &super::PickSeeds,
    date: &NaiveDate,
    hard_excluded: &HashSet<String>,
    seen: &HashSet<String>,
) -> Result<DayPools, Box<dyn std::error::Error>> {
    let date_s = date.format("%Y-%m-%d").to_string();

    // Same centroid construction as production: recent-listening centroid first, then
    // far-out library clusters.
    let recent = recent_listening_centroid(engine, &seeds.seed_tracks);
    let profile = svc.taste_profile();
    let mut centroids: Vec<Vec<f32>> = Vec::new();
    if let Some(rc) = recent.filter(|v| v.iter().any(|x| *x != 0.0)) {
        centroids.push(rc.clone());
        centroids.extend(
            profile
                .as_deref()
                .map(|p| select_spread_centroids(&p.centers, MAX_ANCHOR_CENTROIDS - 1, Some(&rc)))
                .unwrap_or_default(),
        );
    }
    if centroids.is_empty() {
        centroids = profile
            .as_deref()
            .map(|p| select_spread_centroids(&p.centers, MAX_ANCHOR_CENTROIDS, None))
            .unwrap_or_default();
    }
    if centroids.is_empty() {
        return Err("no centroids available".into());
    }

    // Sample anchors per centroid (excluding plays and previously shown picks).
    let mut anchor_excluded = hard_excluded.clone();
    anchor_excluded.extend(seen.iter().cloned());
    let mut rng =
        rand::rngs::StdRng::seed_from_u64(daily_rng_seed(&date_s).wrapping_mul(31).wrapping_add(7));
    let anchors = sample_taste_anchors(catalog, engine, &centroids, &mut rng, &anchor_excluded);
    println!(
        "day {}: {} centroids, profile centers: {}, anchors: {:?}",
        date_s,
        centroids.len(),
        svc.taste_profile().map(|p| p.centers.len()).unwrap_or(0),
        anchors
    );
    // DIAGNOSTIC: neighborhood sizes per centroid.
    {
        let (albums, _) = catalog
            .query_albums(&crate::library::AlbumFilter {
                group_versions: true,
                limit: 10_000,
                ..Default::default()
            })
            .unwrap_or_default();
        let mut embedded: Vec<(String, Vec<f32>)> = Vec::new();
        for alb in &albums {
            if !alb.available {
                continue;
            }
            if let Some(emb) = super::album_embedding_of(engine, catalog, alb) {
                embedded.push((alb.id.clone(), emb));
            }
        }
        println!(
            "  library: {} albums, embedded+available: {}",
            albums.len(),
            embedded.len()
        );
        {
            // Album coverage via track-level embedding resolution.
            let mut alb_tracks_resolved = 0usize;
            let mut alb_tracks_total = 0usize;
            for alb in &albums {
                if !alb.available {
                    continue;
                }
                let (trs, _) = catalog
                    .query_tracks(&crate::library::TrackFilter {
                        album_id: alb.id.clone(),
                        limit: 100,
                        ..Default::default()
                    })
                    .unwrap_or_default();
                let mut n = 0usize;
                for t in trs {
                    alb_tracks_total += 1;
                    let mbid = t.mb_recording_id.trim();
                    let isrc = crate::library::normalize_isrc(&t.isrc);
                    let hit = (!mbid.is_empty() && engine.resolve_track_index(mbid).is_some())
                        || (!isrc.is_empty() && engine.resolve_track_index(&isrc).is_some());
                    if hit {
                        n += 1;
                    }
                }
                if n > 0 {
                    alb_tracks_resolved += 1;
                }
            }
            println!(
                "  tracks: {alb_tracks_resolved}/{} albums have >=1 resolvable track ({} tracks total)",
                alb_tracks_resolved, alb_tracks_total
            );
        }
        for (ci, c) in centroids.iter().enumerate() {
            let norm = c
                .iter()
                .map(|v| v * v)
                .sum::<f32>()
                .sqrt()
                .max(f32::EPSILON);
            let mut near: Vec<(f32, String)> = embedded
                .iter()
                .filter(|(_, e)| e.len() == c.len())
                .map(|(id, e)| {
                    let dot: f32 = e.iter().zip(c.iter()).map(|(x, y)| x * y).sum();
                    (dot / norm, id.clone())
                })
                .collect();
            near.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let top: Vec<String> = near
                .iter()
                .take(6)
                .map(|(s, id)| format!("{id}({s:.2})"))
                .collect();
            println!(
                "  centroid {ci}: dim_match={} top: {}",
                near.len() == embedded.len(),
                top.join(", ")
            );
        }
    }

    // Fetch similar albums per anchor group; first direction wins dedupe conflicts.
    let qb = svc
        .connected_qobuz()
        .ok_or("qobuz not connected — lab requires it")?;
    let mut pools: Vec<Vec<Arrival>> = Vec::new();
    let mut claimed: HashSet<String> = anchor_excluded.clone();
    let mut anchor_iter = anchors.into_iter();
    for _dir in 0..MAX_ANCHOR_CENTROIDS {
        let mut dir_pool: Vec<Arrival> = Vec::new();
        // Two anchors per direction like production (REPRESENTATIVES_PER_CENTER).
        let dir_anchors: Vec<String> = anchor_iter
            .by_ref()
            .take(REPRESENTATIVES_PER_CENTER)
            .collect();
        for anchor_id in dir_anchors {
            let Some(anchor) = catalog.album(&anchor_id) else {
                continue;
            };
            let qid = crate::recommend::resolver::resolve_cached_qobuz_album_id(
                &svc.catalog,
                qb,
                &anchor,
            )
            .await;
            println!("  anchor {anchor_id} qobuz_id={qid:?}");
            if qid.is_empty() {
                continue;
            }
            let items =
                match tokio::time::timeout(super::QOBUZ_HOT_TIMEOUT, qb.similar_albums(&qid, 12))
                    .await
                {
                    Ok(Ok(items)) => catalog.prefer_local_albums(items),
                    _ => continue,
                };
            for alb in items {
                if !alb.available
                    || (alb.track_count > 0 && alb.track_count < super::MIN_ALBUM_TRACKS)
                    || !claimed.insert(alb.id.clone())
                {
                    continue;
                }
                let key = crate::recommend::dedup::album_dedupe_key(&alb);
                if key == "|" {
                    continue;
                }
                dir_pool.push(Arrival {
                    album: alb,
                    rank: dir_pool.len(),
                });
            }
        }
        pools.push(dir_pool);
    }
    Ok(DayPools {
        date: date_s,
        pools,
    })
}

/// Every strategy over the same pools.
fn all_strategies(
    catalog: &Arc<Catalog>,
    engine: &RecommenderEngine,
    pools: &DayPools,
    date: &str,
) -> Vec<(&'static str, StrategyRow)> {
    vec![
        (
            "quota-top",
            StrategyRow {
                albums: quota_row(pools, None),
            },
        ),
        (
            "quota-seeded",
            StrategyRow {
                albums: quota_row(pools, Some(daily_rng_seed(date).wrapping_mul(17))),
            },
        ),
        (
            "mmr-0.3",
            StrategyRow {
                albums: mmr_row(catalog, engine, pools, 0.3, date),
            },
        ),
        (
            "mmr-0.6",
            StrategyRow {
                albums: mmr_row(catalog, engine, pools, 0.6, date),
            },
        ),
        (
            "mmr-1.0",
            StrategyRow {
                albums: mmr_row(catalog, engine, pools, 1.0, date),
            },
        ),
    ]
}

struct StrategyRow {
    albums: Vec<Album>,
}

/// Quota strategy: PER_DIRECTION best-ranked per direction (optionally seeded draw from
/// the top window), interleaved round-robin.
fn quota_row(pools: &DayPools, seed: Option<u64>) -> Vec<Album> {
    let mut picks: Vec<Vec<Album>> = Vec::new();
    for (dir, pool) in pools.pools.iter().enumerate() {
        let window: Vec<Album> = pool
            .iter()
            .take(TOP_WINDOW)
            .map(|a| a.album.clone())
            .collect();
        let mut chosen = Vec::new();
        match seed {
            None => {
                for a in window.into_iter().take(PER_DIRECTION) {
                    chosen.push(a);
                }
            }
            Some(s) => {
                // Per-direction seed so each direction draws independently.
                let mut rng = rand::rngs::StdRng::seed_from_u64(s.wrapping_add(dir as u64 * 101));
                let mut w = window;
                while chosen.len() < PER_DIRECTION && !w.is_empty() {
                    let i = rng.random_range(0..w.len());
                    chosen.push(w.remove(i));
                }
            }
        }
        picks.push(chosen);
    }
    // Round-robin interleave across directions.
    let mut out = Vec::new();
    let mut i = 0;
    while out.len() < ROW_LEN {
        let mut progressed = false;
        for p in &picks {
            if let Some(a) = p.get(i)
                && out.len() < ROW_LEN
                && !out.iter().any(|o: &Album| o.id == a.id)
            {
                out.push(a.clone());
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
        i += 1;
    }
    out
}

/// MMR strategy: greedily pick argmax(relevance − λ · max similarity to already-picked),
/// relevance = 1/(rank+1) within direction.
fn mmr_row(
    catalog: &Arc<Catalog>,
    engine: &RecommenderEngine,
    pools: &DayPools,
    lambda: f32,
    date: &str,
) -> Vec<Album> {
    let all: Vec<Arrival> = pools.pools.iter().flatten().cloned().collect();
    let emb = |a: &Album| -> Option<Vec<f32>> { super::album_embedding_of(engine, catalog, a) };
    let embs: HashMap<String, Vec<f32>> = all
        .iter()
        .filter_map(|a| emb(&a.album).map(|e| (a.album.id.clone(), e)))
        .collect();

    let relevance = |a: &Arrival| -> f64 { 1.0 / (a.rank as f64 + 1.0) };
    let sim = |x: &Album, y: &Album| -> f32 {
        match (embs.get(&x.id), embs.get(&y.id)) {
            (Some(a), Some(b)) if a.len() == b.len() => {
                let dot: f32 = a.iter().zip(b).map(|(p, q)| p * q).sum();
                let na: f32 = a
                    .iter()
                    .map(|v| v * v)
                    .sum::<f32>()
                    .sqrt()
                    .max(f32::EPSILON);
                let nb: f32 = b
                    .iter()
                    .map(|v| v * v)
                    .sum::<f32>()
                    .sqrt()
                    .max(f32::EPSILON);
                dot / (na * nb)
            }
            _ => 0.0,
        }
    };

    let mut chosen: Vec<Arrival> = Vec::new();
    let mut remaining: Vec<Arrival> = all.clone();
    while chosen.len() < ROW_LEN && !remaining.is_empty() {
        // Deterministic shuffle keyed on date so ties don't always favor pool order.
        let best = {
            let mut best: Option<(f64, usize)> = None;
            for (i, cand) in remaining.iter().enumerate() {
                let max_sim = chosen
                    .iter()
                    .map(|c| sim(&cand.album, &c.album) as f64)
                    .fold(0.0f64, f64::max);
                let score = relevance(cand) - f64::from(lambda) * max_sim;
                if best.is_none() || score > best.unwrap().0 {
                    best = Some((score, i));
                }
            }
            best
        };
        let Some((_, i)) = best else { break };
        let pick = remaining.remove(i);
        chosen.push(pick);
    }
    // Keep row order stable across runs by seeding a light shuffle.
    let mut rng = rand::rngs::StdRng::seed_from_u64(daily_rng_seed(date));
    let mut out = chosen.into_iter().map(|a| a.album).collect::<Vec<_>>();
    for i in (1..out.len()).rev() {
        let j = rng.random_range(0..=i);
        out.swap(i, j);
    }
    out
}

/// Formats one strategy row with diversity metrics; appends to the report buffer.
fn format_strategy_row(
    catalog: &Arc<Catalog>,
    name: &str,
    row: &StrategyRow,
    engine: &RecommenderEngine,
) -> String {
    let mut s = format!("### {name}\n\n");
    for a in &row.albums {
        s.push_str(&format!("- {} — {}\n", a.artist, a.title));
    }
    // Mean pairwise cosine similarity among embedded albums (lower = more diverse).
    let embs: Vec<Vec<f32>> = row
        .albums
        .iter()
        .filter_map(|a| super::album_embedding_of(engine, catalog, a))
        .collect();
    let mut sims: Vec<f32> = Vec::new();
    for i in 0..embs.len() {
        for j in i + 1..embs.len() {
            let dot: f32 = embs[i].iter().zip(&embs[j]).map(|(p, q)| p * q).sum();
            let na: f32 = embs[i]
                .iter()
                .map(|v| v * v)
                .sum::<f32>()
                .sqrt()
                .max(f32::EPSILON);
            let nb: f32 = embs[j]
                .iter()
                .map(|v| v * v)
                .sum::<f32>()
                .sqrt()
                .max(f32::EPSILON);
            sims.push(dot / (na * nb));
        }
    }
    let owned = row.albums.iter().filter(|a| a.available).count();
    if sims.is_empty() {
        s.push_str(&format!(
            "\nembedded: {}/{}, local: {}/{}\n\n",
            embs.len(),
            row.albums.len(),
            owned,
            row.albums.len()
        ));
    } else {
        let mean_sim = sims.iter().sum::<f32>() / sims.len() as f32;
        let min_sim = sims.iter().cloned().fold(f32::MAX, f32::min);
        s.push_str(&format!(
            "\nmean pairwise cos: **{mean_sim:.3}**, min: {min_sim:.3}, embedded: {}/{}, local: {owned}/{}\n\n",
            embs.len(),
            row.albums.len(),
            row.albums.len()
        ));
    }
    s
}
