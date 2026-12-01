//! Model-assisted playlist continuation.
//!
//! `suggest_for_playlist` gathers local candidates by scoring the local library directly
//! against `tacet-rec`'s multi-seed playlist embedding (falling back to artist/genre
//! metadata when `tacet-rec` is unavailable), merges Qobuz suggestions (multi-track
//! `dynamic_suggest` + bounded `/radio/track` anchors) when `scope=all`, and ranks the
//! unified pool with `tacet-rec` + whole-library `TasteProfile` while strictly excluding
//! tracks already in the playlist (by ID, ISRC, and normalized artist+title).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use rand::SeedableRng;
use serde::Serialize;
use tacet_rec::{
    BuildProfileOptions, EntityTable, RecommenderEngine, RerankOptions, SeedSpec, SeedType,
};

use crate::library::{
    Catalog, RecentCooldowns, SOURCE_TYPE_LOCAL, Track, TrackFilter, normalize_isrc,
};
use crate::qobuz::{Client as QobuzClient, DynamicSuggestSeed};
use crate::recommend::RecommendService;
use crate::recommend::fusion::{discount_artist_fallback_z, norm_key, z_score};
use crate::recommend::local_index::{
    resolve_artist_row, resolve_genre_fallback, resolve_track_row,
};
use crate::recommend::resolver::resolve_cached_qobuz_track;
use crate::recommend::unified::RecQuerySeed;

use super::rank::{OpenerRule, RankContext, rank_candidates_with_signals, source_base_weight};
use super::sources::recommender::{rec_z_to_radio_score, rescore_candidates_with_options};
use super::types::{Candidate, CandidateSource, RadioScope};

const PLAYLIST_SUGGEST_DEFAULT_LIMIT: usize = 12;
const PLAYLIST_SUGGEST_MAX_LIMIT: usize = 30;
const PLAYLIST_QOBUZ_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REC_SEED_TRACKS: usize = 120;
const MAX_PLAYLIST_CLUSTERS: usize = 4;
const MAX_QOBUZ_RADIO_ANCHORS: usize = 3;
const MAX_QOBUZ_DYNAMIC_SEEDS: usize = 4;
const PLAYLIST_PERSONALIZATION: f32 = 0.12;
const PLAYLIST_NOVELTY: f32 = 0.20;
const PLAYLIST_LSE_TEMP: f32 = 4.0;
const COOLDOWN_WINDOW_SECS: i64 = 6 * 3600;
const FEEDBACK_WINDOW_SECS: i64 = 90 * 24 * 3600;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSuggestions {
    pub tracks: Vec<Track>,
    pub source_counts: BTreeMap<String, usize>,
    pub signals_used: Vec<String>,
}

struct PlaylistAnalysis {
    query: RecQuerySeed,
    /// Representative medoid tracks — one per discovered embedding cluster, ordered by
    /// descending cluster weight.
    medoids: Vec<Track>,
}

fn dot_slice(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Evenly sample up to `max_n` tracks across the full span of `tracks`.
fn evenly_sample_tracks(tracks: &[Track], max_n: usize) -> Vec<&Track> {
    if tracks.len() <= max_n || max_n == 0 {
        return tracks.iter().collect();
    }
    let step = (tracks.len() - 1) as f64 / (max_n - 1).max(1) as f64;
    (0..max_n)
        .map(|i| {
            let idx = ((i as f64) * step).round() as usize;
            &tracks[idx.min(tracks.len() - 1)]
        })
        .collect()
}

fn pick_cluster_medoids(
    profile: Option<&tacet_rec::TasteProfile>,
    embedded_tracks: &[(&Track, Vec<f32>)],
    tracks: &[Track],
) -> Vec<Track> {
    let mut medoids: Vec<Track> = Vec::new();
    let mut used_artists: HashSet<String> = HashSet::new();

    if let Some(profile) = profile {
        let mut centers: Vec<_> = profile.centers.iter().collect();
        centers.sort_by(|a, b| b.weight.total_cmp(&a.weight));

        // Round-robin across clusters (largest first) so we always pick the #1 medoid per
        // cluster first, and if a cohesive playlist has fewer than MAX_QOBUZ_DYNAMIC_SEEDS
        // clusters, top up with the next most representative distinct-artist tracks.
        let mut progress = true;
        while medoids.len() < MAX_QOBUZ_DYNAMIC_SEEDS && progress {
            progress = false;
            for center in &centers {
                if medoids.len() >= MAX_QOBUZ_DYNAMIC_SEEDS {
                    break;
                }
                let best = embedded_tracks
                    .iter()
                    .filter(|(tr, _)| {
                        let ak = norm_key(&tr.artist);
                        ak.is_empty() || !used_artists.contains(&ak)
                    })
                    .max_by(|(_, va), (_, vb)| {
                        dot_slice(va, &center.vector).total_cmp(&dot_slice(vb, &center.vector))
                    });
                if let Some((tr, _)) = best {
                    let ak = norm_key(&tr.artist);
                    if !ak.is_empty() {
                        used_artists.insert(ak);
                    }
                    medoids.push((*tr).clone());
                    progress = true;
                }
            }
        }
    }

    if medoids.is_empty() {
        for tr in evenly_sample_tracks(tracks, MAX_QOBUZ_DYNAMIC_SEEDS * 2) {
            let ak = norm_key(&tr.artist);
            if !ak.is_empty() && !used_artists.insert(ak) {
                continue;
            }
            medoids.push(tr.clone());
            if medoids.len() >= MAX_QOBUZ_DYNAMIC_SEEDS {
                break;
            }
        }
    }
    medoids
}

/// Cluster the playlist in `tacet-rec`'s embedding space using weighted spherical k-means,
/// extract the most representative track (medoid) per cluster, and build a multi-cluster
/// `ResolvedQuery` so candidates matching any sub-vibe of the playlist score strongly.
fn analyze_playlist_clusters(
    engine: &RecommenderEngine,
    tracks: &[Track],
) -> Option<PlaylistAnalysis> {
    let sampled = evenly_sample_tracks(tracks, MAX_REC_SEED_TRACKS);
    let mut seeds: Vec<SeedSpec> = Vec::new();
    let mut seen_values: HashSet<(u8, String)> = HashSet::new();
    let mut embedded_tracks: Vec<(&Track, Vec<f32>)> = Vec::new();

    for tr in sampled {
        if let Some((mbid, row, _)) = resolve_track_row(engine, tr) {
            if seen_values.insert((0, mbid.clone())) {
                seeds.push(SeedSpec {
                    entity_type: SeedType::Recording,
                    value: mbid,
                    weight: 1.0,
                });
            }
            embedded_tracks.push((tr, engine.track_embedding(row)));
        } else if let Some((mbid, row, _)) =
            resolve_artist_row(engine, &tr.artist, &tr.mb_artist_id)
        {
            if seen_values.insert((1, mbid.clone())) {
                seeds.push(SeedSpec {
                    entity_type: SeedType::Artist,
                    value: mbid,
                    weight: 0.6,
                });
            }
            embedded_tracks.push((tr, engine.artist_embedding(row)));
        } else if let Some(genre) = resolve_genre_fallback(engine, &tr.genre)
            && seen_values.insert((2, genre.clone()))
        {
            seeds.push(SeedSpec {
                entity_type: SeedType::Genre,
                value: genre,
                weight: 0.3,
            });
        }
    }

    if seeds.is_empty() {
        return None;
    }

    // For tiny playlists (<= 6 tracks), keep every distinct-artist track directly as a seed
    // and use `resolve_query` so `lse_temp` scores against every track individually instead of
    // collapsing a 2–4 track mix (e.g. Adele + 2Pac + Al Green) into a single cluster.
    let profile_opt = if tracks.len() > 6 {
        engine
            .build_profile(
                &seeds,
                &BuildProfileOptions {
                    k: None,
                    max_clusters: MAX_PLAYLIST_CLUSTERS,
                },
            )
            .ok()
            .map(|resp| resp.profile)
            .filter(|p| !p.centers.is_empty())
    } else {
        None
    };

    let medoids = pick_cluster_medoids(profile_opt.as_ref(), &embedded_tracks, tracks);

    let query = profile_opt
        .as_ref()
        .and_then(|prof| engine.resolve_profile_query(prof, &[]).ok().flatten())
        .or_else(|| engine.resolve_query(&seeds, &[]))?;

    Some(PlaylistAnalysis {
        query: RecQuerySeed { query },
        medoids,
    })
}

fn playlist_rerank_options(recommend: &RecommendService) -> RerankOptions {
    let profile = recommend.taste_profile();
    RerankOptions {
        profile: profile.as_deref().cloned(),
        personalization: PLAYLIST_PERSONALIZATION,
        novelty: PLAYLIST_NOVELTY,
        lse_temp: PLAYLIST_LSE_TEMP,
        ..Default::default()
    }
}

struct PlaylistExclusions {
    ids: HashSet<String>,
    isrcs: HashSet<String>,
    artist_title: HashSet<(String, String)>,
}

impl PlaylistExclusions {
    fn contains_track(&self, tr: &Track) -> bool {
        if self.ids.contains(&tr.id) {
            return true;
        }
        let isrc = normalize_isrc(&tr.isrc);
        if !isrc.is_empty() && self.isrcs.contains(&isrc) {
            return true;
        }
        let ak = norm_key(&tr.artist);
        let tk = norm_key(&tr.title);
        !ak.is_empty() && !tk.is_empty() && self.artist_title.contains(&(ak, tk))
    }
}

/// Score all mapped local library tracks against the playlist's `tacet-rec` embedding using
/// the cached in-memory `LocalTrackRowIndex`, then hydrate only the top `limit` winning tracks
/// from SQLite (excluding tracks already in the playlist).
fn rec_local_playlist_candidates(
    catalog: &Catalog,
    recommend: &RecommendService,
    rq: &RecQuerySeed,
    rerank_opts: &RerankOptions,
    exclude: &PlaylistExclusions,
    limit: usize,
) -> Vec<Candidate> {
    if limit == 0 {
        return Vec::new();
    }
    let Some(engine) = recommend.engine() else {
        return Vec::new();
    };
    let Some(row_index) = recommend.local_track_index() else {
        return Vec::new();
    };
    if row_index.entries.is_empty() {
        return Vec::new();
    }

    let mut scores = vec![f32::NEG_INFINITY; row_index.entries.len()];

    if !row_index.trk_rows.is_empty() {
        let batch = engine.score_table_rows(
            EntityTable::Recording,
            &row_index.trk_rows,
            &rq.query,
            rerank_opts,
        );
        for (k, &pos) in row_index.trk_pos.iter().enumerate() {
            let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
            scores[pos] = rec_z_to_radio_score(z);
        }
    }
    if !row_index.art_rows.is_empty() {
        let batch = engine.score_table_rows(
            EntityTable::Artist,
            &row_index.art_rows,
            &rq.query,
            rerank_opts,
        );
        for (k, &pos) in row_index.art_pos.iter().enumerate() {
            let z = z_score(batch.scores[k], batch.bg_mean, batch.bg_std);
            scores[pos] = rec_z_to_radio_score(discount_artist_fallback_z(z));
        }
    }

    let mut ranked_pos: Vec<(usize, f32)> = scores
        .into_iter()
        .enumerate()
        .filter(|(_, s)| s.is_finite())
        .collect();
    ranked_pos.sort_by(|a, b| b.1.total_cmp(&a.1));

    // Keep diverse local artists, drop tracks already in the playlist or duplicate song titles
    // (e.g. EP + LP editions), and only hydrate the winning `limit` tracks from SQLite.
    let mut artist_counts: HashMap<&str, usize> = HashMap::new();
    let mut seen_titles: HashSet<(&str, &str)> = HashSet::new();
    let mut out = Vec::with_capacity(limit.min(ranked_pos.len()));
    for (pos, score) in ranked_pos {
        let entry = &row_index.entries[pos];
        if exclude.ids.contains(&entry.track_id) {
            continue;
        }
        if !entry.isrc.is_empty() && exclude.isrcs.contains(&entry.isrc) {
            continue;
        }
        if !entry.norm_artist.is_empty() && !entry.norm_title.is_empty() {
            if exclude
                .artist_title
                .contains(&(entry.norm_artist.clone(), entry.norm_title.clone()))
            {
                continue;
            }
            if !seen_titles.insert((entry.norm_artist.as_str(), entry.norm_title.as_str())) {
                continue;
            }
        }
        if !entry.norm_artist.is_empty() {
            let cnt = artist_counts.entry(entry.norm_artist.as_str()).or_insert(0);
            if *cnt >= 3 {
                continue;
            }
            *cnt += 1;
        }
        let Some(track) = catalog.track(&entry.track_id) else {
            continue;
        };
        if !track.available {
            continue;
        }
        out.push(Candidate {
            track,
            score,
            source: CandidateSource::LocalFallback,
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn fallback_playlist_candidates(
    tracks: &[Track],
    catalog: &Catalog,
    scope: RadioScope,
    limit: usize,
) -> Vec<Candidate> {
    if limit == 0 {
        return Vec::new();
    }
    let source_type = match scope {
        RadioScope::Local => SOURCE_TYPE_LOCAL.to_string(),
        RadioScope::All => String::new(),
    };
    let base = source_base_weight(CandidateSource::LocalFallback);
    let mut out = Vec::new();

    // Count top artists and genres in the playlist.
    let mut artist_counts: HashMap<String, usize> = HashMap::new();
    let mut genre_counts: HashMap<String, usize> = HashMap::new();
    for tr in tracks {
        let a = tr.artist.trim();
        if !a.is_empty() {
            *artist_counts.entry(a.to_string()).or_insert(0) += 1;
        }
        let g = tr.genre.trim();
        if !g.is_empty() {
            *genre_counts.entry(g.to_string()).or_insert(0) += 1;
        }
    }

    let mut top_artists: Vec<(String, usize)> = artist_counts.into_iter().collect();
    top_artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (artist, _) in top_artists.into_iter().take(4) {
        if let Ok((found, _)) = catalog.query_tracks(&TrackFilter {
            artist,
            source_type: source_type.clone(),
            limit: 8,
            ..Default::default()
        }) {
            for tr in found {
                out.push(Candidate {
                    track: tr,
                    score: base + 0.12,
                    source: CandidateSource::LocalFallback,
                });
            }
        }
    }

    let mut top_genres: Vec<(String, usize)> = genre_counts.into_iter().collect();
    top_genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (genre, _) in top_genres.into_iter().take(3) {
        if let Ok((found, _)) = catalog.query_tracks(&TrackFilter {
            genre,
            source_type: source_type.clone(),
            limit: (limit / 2).clamp(8, 24) as i32,
            ..Default::default()
        }) {
            for tr in found {
                out.push(Candidate {
                    track: tr,
                    score: base,
                    source: CandidateSource::LocalFallback,
                });
            }
        }
    }
    out
}

async fn qobuz_playlist_candidates(
    seed_tracks: &[Track],
    catalog: &Arc<Catalog>,
    qobuz: &Arc<QobuzClient>,
    listened_qobuz_ids: &[i64],
    limit: usize,
) -> Vec<Candidate> {
    if !qobuz.is_connected() || limit == 0 || seed_tracks.is_empty() {
        return Vec::new();
    }

    let fut = async {
        // Resolve each representative cluster medoid to a Qobuz DynamicSuggestSeed in parallel.
        // Tracks already carrying Qobuz IDs resolve immediately; local-only tracks are matched
        // via the cached Qobuz resolver so local playlists still get remote discovery.
        let mut resolve_handles =
            Vec::with_capacity(seed_tracks.len().min(MAX_QOBUZ_DYNAMIC_SEEDS));
        for tr in seed_tracks.iter().take(MAX_QOBUZ_DYNAMIC_SEEDS) {
            if tr.qobuz_track_id > 0
                && tr.qobuz_artist_id > 0
                && tr.qobuz_genre_id > 0
                && tr.qobuz_label_id > 0
            {
                let seed = DynamicSuggestSeed {
                    track_id: tr.qobuz_track_id,
                    artist_id: tr.qobuz_artist_id,
                    genre_id: tr.qobuz_genre_id,
                    label_id: tr.qobuz_label_id,
                };
                resolve_handles.push(tokio::spawn(async move { Some(seed) }));
            } else {
                let cat = Arc::clone(catalog);
                let qb = Arc::clone(qobuz);
                let track = tr.clone();
                resolve_handles.push(tokio::spawn(async move {
                    resolve_cached_qobuz_track(&cat, &qb, &track).await
                }));
            }
        }

        let mut dynamic_seeds: Vec<DynamicSuggestSeed> = Vec::new();
        let mut radio_anchors: Vec<i64> = Vec::new();
        let mut seen_tids: HashSet<i64> = HashSet::new();
        for h in resolve_handles {
            if let Ok(Some(ds)) = h.await
                && ds.track_id > 0
                && seen_tids.insert(ds.track_id)
            {
                if radio_anchors.len() < MAX_QOBUZ_RADIO_ANCHORS {
                    radio_anchors.push(ds.track_id);
                }
                if ds.artist_id > 0 && ds.genre_id > 0 && ds.label_id > 0 {
                    dynamic_seeds.push(ds);
                }
            }
        }

        if radio_anchors.is_empty() && dynamic_seeds.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::new();
        let base_dyn = source_base_weight(CandidateSource::QobuzDynamic);

        if !dynamic_seeds.is_empty()
            && let Ok(found) = qobuz
                .dynamic_suggest(&dynamic_seeds, listened_qobuz_ids, limit.min(30) as i32)
                .await
        {
            let n = found.len().max(1) as f32;
            for (i, tr) in found.into_iter().enumerate() {
                let decay = 1.0 - (i as f32 / (n * 3.0));
                out.push(Candidate {
                    track: tr,
                    score: base_dyn * decay,
                    source: CandidateSource::QobuzDynamic,
                });
            }
        }

        let mut handles = Vec::with_capacity(radio_anchors.len());
        for tid in radio_anchors {
            let qb = Arc::clone(qobuz);
            handles.push(tokio::spawn(async move { qb.radio_track(tid).await }));
        }
        for h in handles {
            if let Ok(Ok(found)) = h.await {
                let n = found.len().max(1) as f32;
                for (i, tr) in found.into_iter().take(limit).enumerate() {
                    let decay = 1.0 - (i as f32 / (n * 3.0));
                    out.push(Candidate {
                        track: tr,
                        score: base_dyn * 0.96 * decay,
                        source: CandidateSource::QobuzDynamic,
                    });
                }
            }
        }
        out
    };

    tokio::time::timeout(PLAYLIST_QOBUZ_TIMEOUT, fut)
        .await
        .unwrap_or_default()
}

/// Enforce at most 1 track per artist for the final suggestion drawer, falling back to a 2nd
/// pass only if fewer than `limit` distinct artists exist in the ranked list.
fn curate_one_per_artist(tracks: Vec<Track>, limit: usize) -> Vec<Track> {
    let mut primary: Vec<Track> = Vec::with_capacity(limit.min(tracks.len()));
    let mut overflow: Vec<Track> = Vec::new();
    let mut seen_artists: HashSet<String> = HashSet::new();

    for tr in tracks {
        let ak = norm_key(&tr.artist);
        if ak.is_empty() || seen_artists.insert(ak) {
            primary.push(tr);
            if primary.len() >= limit {
                return primary;
            }
        } else {
            overflow.push(tr);
        }
    }

    for tr in overflow {
        primary.push(tr);
        if primary.len() >= limit {
            break;
        }
    }
    primary
}

/// Generate model-assisted track suggestions to continue an existing playlist.
#[allow(clippy::too_many_lines)]
pub async fn suggest_for_playlist(
    catalog: &Arc<Catalog>,
    qobuz: Option<&Arc<QobuzClient>>,
    recommend: Option<&Arc<RecommendService>>,
    playlist_tracks: &[Track],
    limit: usize,
    scope: RadioScope,
) -> PlaylistSuggestions {
    let limit = if limit == 0 {
        PLAYLIST_SUGGEST_DEFAULT_LIMIT
    } else {
        limit.min(PLAYLIST_SUGGEST_MAX_LIMIT)
    };
    if playlist_tracks.is_empty() {
        return PlaylistSuggestions {
            tracks: Vec::new(),
            source_counts: BTreeMap::new(),
            signals_used: Vec::new(),
        };
    }

    // Build strict exclusion sets so tracks already in the playlist (even under a different
    // provider edition) are never suggested again.
    let mut exclude_ids: HashSet<String> = HashSet::with_capacity(playlist_tracks.len());
    let mut exclude_isrcs: HashSet<String> = HashSet::new();
    let mut exclude_artist_title: HashSet<(String, String)> = HashSet::new();
    let mut listened_qobuz_ids: Vec<i64> = Vec::new();
    for tr in playlist_tracks {
        exclude_ids.insert(tr.id.clone());
        let isrc = normalize_isrc(&tr.isrc);
        if !isrc.is_empty() {
            exclude_isrcs.insert(isrc);
        }
        let ak = norm_key(&tr.artist);
        let tk = norm_key(&tr.title);
        if !ak.is_empty() && !tk.is_empty() {
            exclude_artist_title.insert((ak, tk));
        }
        if tr.qobuz_track_id > 0 {
            listened_qobuz_ids.push(tr.qobuz_track_id);
        }
    }

    let exclude = PlaylistExclusions {
        ids: exclude_ids,
        isrcs: exclude_isrcs,
        artist_title: exclude_artist_title,
    };

    let now = Utc::now().timestamp();
    let cooldowns: RecentCooldowns = catalog
        .recent_cooldowns(now - COOLDOWN_WINDOW_SECS)
        .unwrap_or_default();
    let feedback = catalog
        .track_feedback_since(now - FEEDBACK_WINDOW_SECS)
        .unwrap_or_else(|_| HashMap::new());
    listened_qobuz_ids.extend(cooldowns.qobuz_track_ids.iter().copied());

    let fetch_limit = (limit * 3).max(36);
    let mut signals_used: Vec<String> = Vec::new();

    let rec_engine_opt = recommend.and_then(|svc| svc.engine());
    let analysis = rec_engine_opt
        .as_ref()
        .and_then(|engine| analyze_playlist_clusters(engine, playlist_tracks));
    let rerank_opts = recommend.map(|svc| playlist_rerank_options(svc));

    // When `tacet-rec` is ready, score the local library directly against the playlist's
    // multi-cluster embedding; otherwise fall back to artist/genre metadata matching.
    let local_cands =
        if let (Some(svc), Some(an), Some(opts)) = (recommend, &analysis, &rerank_opts) {
            rec_local_playlist_candidates(catalog, svc, &an.query, opts, &exclude, fetch_limit * 2)
        } else {
            fallback_playlist_candidates(playlist_tracks, catalog, scope, fetch_limit)
        };

    // Seed Qobuz discovery from the cluster medoids (one representative track per sub-vibe),
    // falling back to evenly sampled tracks across the playlist if `tacet-rec` is unavailable.
    let qobuz_seed_tracks: Vec<Track> = if let Some(ref an) = analysis {
        an.medoids.clone()
    } else {
        evenly_sample_tracks(playlist_tracks, MAX_QOBUZ_DYNAMIC_SEEDS)
            .into_iter()
            .cloned()
            .collect()
    };

    let mut qobuz_cands = if scope == RadioScope::All
        && let Some(qb) = qobuz
        && qb.is_connected()
    {
        let mut c = qobuz_playlist_candidates(
            &qobuz_seed_tracks,
            catalog,
            qb,
            &listened_qobuz_ids,
            fetch_limit,
        )
        .await;
        c.retain(|cand| !exclude.contains_track(&cand.track));
        if !c.is_empty() {
            signals_used.push("qobuz".to_string());
        }
        c
    } else {
        Vec::new()
    };

    // Score Qobuz candidates on the exact same `tacet-rec` multi-cluster scale as local candidates.
    if let (Some(svc), Some(an), Some(opts)) = (recommend, &analysis, &rerank_opts) {
        if !qobuz_cands.is_empty() {
            rescore_candidates_with_options(&mut qobuz_cands, svc, &an.query, opts);
        }
        if !local_cands.is_empty() || !qobuz_cands.is_empty() {
            signals_used.insert(0, "recommender".to_string());
        }
    }

    let mut candidates = Vec::with_capacity(local_cands.len() + qobuz_cands.len());
    candidates.extend(local_cands);
    candidates.extend(qobuz_cands);

    // Exclude cross-provider duplicates of tracks already in the playlist (for fallback path).
    candidates.retain(|c| !exclude.contains_track(&c.track));

    if candidates.is_empty() {
        return PlaylistSuggestions {
            tracks: Vec::new(),
            source_counts: BTreeMap::new(),
            signals_used,
        };
    }

    let ctx = RankContext {
        seed_track: None,
        opener_rule: OpenerRule::None,
        exclude_track_ids: &exclude.ids,
        scope,
        limit: limit * 2,
        cooldowns: &cooldowns,
        feedback: &feedback,
        now_unix: now,
        jitter: 0.03,
    };
    let mut rng = rand::rngs::StdRng::from_os_rng();
    let ranked =
        rank_candidates_with_signals(candidates, &ctx, None, rec_engine_opt.as_deref(), &mut rng);

    PlaylistSuggestions {
        tracks: curate_one_per_artist(ranked.tracks, limit),
        source_counts: ranked.source_counts,
        signals_used,
    }
}
