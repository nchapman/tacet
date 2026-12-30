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
use crate::recommend::fusion::norm_key;
use crate::recommend::local_candidates::{score_local_index, top_k_positions};
use crate::recommend::local_index::{
    resolve_artist_row, resolve_genre_fallback, resolve_track_row, strip_edition_suffix,
};
use crate::recommend::resolver::resolve_cached_qobuz_track;
use crate::recommend::unified::RecQuerySeed;

use super::rank::{
    OpenerRule, RankContext, artist_spacing_key, rank_candidates_with_signals, source_base_weight,
};
use super::sources::recommender::{rec_z_to_radio_score, rescore_candidates_with_options};
use super::types::{Candidate, CandidateSource, RadioScope};
use super::{COOLDOWN_WINDOW_SECS, FEEDBACK_WINDOW_SECS};

pub(crate) const PLAYLIST_SUGGEST_DEFAULT_LIMIT: usize = 12;
pub(crate) const PLAYLIST_SUGGEST_MAX_LIMIT: usize = 30;
const PLAYLIST_QOBUZ_RESOLVE_TIMEOUT: Duration = Duration::from_secs(4);
const PLAYLIST_QOBUZ_FETCH_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_REC_SEED_TRACKS: usize = 120;
const MAX_PLAYLIST_CLUSTERS: usize = 4;
const MAX_QOBUZ_RADIO_ANCHORS: usize = 3;
const MAX_QOBUZ_DYNAMIC_SEEDS: usize = 4;
const MAX_LISTENED_QOBUZ_IDS: usize = 150;

/// Soft penalty applied to candidates whose artist is already in the playlist (~2.5σ on
/// `rec_z_to_radio_score`), so fresh artists rise ahead of same-artist tracks while still
/// allowing same-artist tracks to fill in on small libraries.
const PLAYLIST_EXISTING_ARTIST_PENALTY: f32 = 0.20;

/// Additional soft penalty (~1.5σ, total ~4σ) for tracks from the exact same album as a
/// track already in the playlist.
const PLAYLIST_EXISTING_ALBUM_PENALTY: f32 = 0.12;
const PLAYLIST_PERSONALIZATION: f32 = 0.12;
const PLAYLIST_NOVELTY: f32 = 0.20;
const PLAYLIST_LSE_TEMP: f32 = 4.0;

/// Scope of candidate sources for playlist continuation suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistSuggestScope {
    /// Blend local library and Qobuz catalog candidates on the same `tacet-rec` scale.
    All,
    /// Only suggest tracks from the local library.
    Local,
    /// Only suggest tracks from Qobuz.
    Qobuz,
}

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
    if max_n == 0 || tracks.is_empty() {
        return Vec::new();
    }
    if tracks.len() <= max_n {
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
    let mut used_track_ids: HashSet<String> = HashSet::new();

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
                        if used_track_ids.contains(&tr.id) {
                            return false;
                        }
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
                    used_track_ids.insert(tr.id.clone());
                    medoids.push((*tr).clone());
                    progress = true;
                }
            }
        }
    }

    if medoids.is_empty() {
        for tr in evenly_sample_tracks(tracks, MAX_QOBUZ_DYNAMIC_SEEDS * 2) {
            if !used_track_ids.insert(tr.id.clone()) {
                continue;
            }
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

    // For tiny playlists (<= 6 resolved seeds), keep every distinct-artist track directly as a
    // seed and use `resolve_query` so `lse_temp` scores against every track individually instead
    // of collapsing a 2–4 track mix (e.g. Adele + 2Pac + Al Green) into a single cluster.
    let profile_opt = if seeds.len() > 6 {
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
        let tk = norm_key(strip_edition_suffix(&tr.title));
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
    score_local_index(
        &engine,
        EntityTable::Recording,
        &row_index.trk_rows,
        &row_index.trk_pos,
        &row_index.art_rows,
        &row_index.art_pos,
        &rq.query,
        rerank_opts,
        &mut scores,
    );
    // Partial selection avoids an O(N log N) full sort on 50k–100k track libraries.
    let ranked_pos = top_k_positions(&scores, (limit * 16).max(512));

    // Keep diverse local artists, drop tracks already in the playlist or duplicate song titles
    // (e.g. EP + LP editions), and only hydrate the winning `limit` tracks from SQLite.
    let mut artist_counts: HashMap<&str, usize> = HashMap::new();
    let mut seen_titles: HashSet<(&str, &str)> = HashSet::new();
    let mut out = Vec::with_capacity(limit.min(ranked_pos.len()));
    for (pos, z) in ranked_pos {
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
            score: rec_z_to_radio_score(z),
            source: CandidateSource::Recommender,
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

    // Stage 1: resolve each representative cluster medoid to a Qobuz seed in parallel,
    // collecting partial results if any single lookup times out.
    let mut resolve_set = tokio::task::JoinSet::new();
    for (index, tr) in seed_tracks.iter().take(MAX_QOBUZ_DYNAMIC_SEEDS).enumerate() {
        let cat = Arc::clone(catalog);
        let qb = Arc::clone(qobuz);
        let track = tr.clone();
        resolve_set
            .spawn(async move { (index, resolve_cached_qobuz_track(&cat, &qb, &track).await) });
    }

    // A cold search can finish after a later, already-resolved medoid.
    // Preserve seed priority in both the request body and the anchor cap.
    let mut resolved = [const { None }; MAX_QOBUZ_DYNAMIC_SEEDS];
    let deadline = tokio::time::Instant::now() + PLAYLIST_QOBUZ_RESOLVE_TIMEOUT;
    while let Ok(Some(res)) = tokio::time::timeout_at(deadline, resolve_set.join_next()).await {
        if let Ok((index, seed)) = res {
            resolved[index] = seed;
        }
    }
    resolve_set.abort_all();

    let mut dynamic_seeds: Vec<DynamicSuggestSeed> = Vec::new();
    let mut radio_anchors: Vec<i64> = Vec::new();
    let mut seen_tids: HashSet<i64> = HashSet::new();
    for ds in resolved.into_iter().flatten() {
        if ds.track_id > 0 && seen_tids.insert(ds.track_id) {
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

    // Stage 2: run `dynamic_suggest` and all `radio_track` calls concurrently, collecting
    // partial results so a single slow call never discards the rest of the batch.
    let base_dyn = source_base_weight(CandidateSource::QobuzDynamic);
    let mut fetch_set: tokio::task::JoinSet<Vec<Candidate>> = tokio::task::JoinSet::new();

    if !dynamic_seeds.is_empty() {
        let qb = Arc::clone(qobuz);
        let listened = listened_qobuz_ids.to_vec();
        let req_limit = limit.min(30) as i32;
        fetch_set.spawn(async move {
            let Ok(found) = qb
                .dynamic_suggest(&dynamic_seeds, &listened, req_limit)
                .await
            else {
                return Vec::new();
            };
            let n = found.len().max(1) as f32;
            found
                .into_iter()
                .enumerate()
                .map(|(i, tr)| {
                    let decay = 1.0 - (i as f32 / (n * 3.0));
                    Candidate {
                        track: tr,
                        score: base_dyn * decay,
                        source: CandidateSource::QobuzDynamic,
                    }
                })
                .collect()
        });
    }

    for tid in radio_anchors {
        let qb = Arc::clone(qobuz);
        fetch_set.spawn(async move {
            let Ok(found) = qb.radio_track(tid).await else {
                return Vec::new();
            };
            let n = found.len().max(1) as f32;
            found
                .into_iter()
                .take(limit)
                .enumerate()
                .map(|(i, tr)| {
                    let decay = 1.0 - (i as f32 / (n * 3.0));
                    Candidate {
                        track: tr,
                        score: base_dyn * 0.96 * decay,
                        source: CandidateSource::QobuzDynamic,
                    }
                })
                .collect()
        });
    }

    let mut out = Vec::new();
    let fetch_deadline = tokio::time::Instant::now() + PLAYLIST_QOBUZ_FETCH_TIMEOUT;
    while let Ok(Some(res)) = tokio::time::timeout_at(fetch_deadline, fetch_set.join_next()).await {
        if let Ok(batch) = res {
            out.extend(batch);
        }
    }
    fetch_set.abort_all();
    out
}

/// Enforce at most 1 track per artist (using `artist_spacing_key` so ensemble variants like
/// "Bill Evans" and "Bill Evans Trio" share a slot), falling back to a 2nd pass only if fewer
/// than `limit` distinct artists exist in the ranked list.
fn curate_one_per_artist(tracks: Vec<Track>, limit: usize) -> Vec<Track> {
    let mut primary: Vec<Track> = Vec::with_capacity(limit.min(tracks.len()));
    let mut overflow: Vec<Track> = Vec::new();
    let mut seen_artists: HashSet<String> = HashSet::new();

    for tr in tracks {
        let ak = artist_spacing_key(&tr.artist);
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

fn tally_source_counts(
    tracks: &[Track],
    source_by_id: &HashMap<String, CandidateSource>,
) -> BTreeMap<String, usize> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for tr in tracks {
        let key = source_by_id.get(&tr.id).map(|s| s.as_str()).unwrap_or(
            if tr.source_type == SOURCE_TYPE_LOCAL {
                "local_fallback"
            } else {
                "qobuz_dynamic"
            },
        );
        *counts.entry(key.to_string()).or_insert(0) += 1;
    }
    counts
}

/// Generate model-assisted track suggestions to continue an existing playlist.
#[expect(clippy::too_many_lines)]
pub async fn suggest_for_playlist(
    catalog: &Arc<Catalog>,
    qobuz: Option<&Arc<QobuzClient>>,
    recommend: Option<&Arc<RecommendService>>,
    playlist_tracks: &[Track],
    limit: usize,
    scope: PlaylistSuggestScope,
    extra_exclude_ids: &[String],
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
    // provider edition/remaster) and Refresh-excluded tracks are never suggested again.
    let mut exclude_ids: HashSet<String> =
        HashSet::with_capacity(playlist_tracks.len() + extra_exclude_ids.len());
    for id in extra_exclude_ids {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            exclude_ids.insert(trimmed.to_string());
        }
    }
    let mut exclude_isrcs: HashSet<String> = HashSet::new();
    let mut exclude_artist_title: HashSet<(String, String)> = HashSet::new();
    let mut playlist_artists: HashSet<String> = HashSet::new();
    let mut playlist_albums: HashSet<(String, String)> = HashSet::new();
    for tr in playlist_tracks {
        exclude_ids.insert(tr.id.clone());
        let isrc = normalize_isrc(&tr.isrc);
        if !isrc.is_empty() {
            exclude_isrcs.insert(isrc);
        }
        let ak = norm_key(&tr.artist);
        let tk = norm_key(strip_edition_suffix(&tr.title));
        if !ak.is_empty() && !tk.is_empty() {
            exclude_artist_title.insert((ak, tk));
        }
        let ask = artist_spacing_key(&tr.artist);
        if !ask.is_empty() {
            let albk = norm_key(strip_edition_suffix(&tr.album));
            if !albk.is_empty() {
                playlist_albums.insert((ask.clone(), albk));
            }
            playlist_artists.insert(ask);
        }
    }

    let exclude = Arc::new(PlaylistExclusions {
        ids: exclude_ids,
        isrcs: exclude_isrcs,
        artist_title: exclude_artist_title,
    });

    let now = Utc::now().timestamp();
    let fetch_limit = (limit * 3).max(36);

    // Offload synchronous SQLite + `tacet-rec` clustering/local-scoring to the blocking pool
    // so Tokio async worker threads are never stalled on large libraries.
    let cat_for_prep = Arc::clone(catalog);
    let rec_for_prep = recommend.cloned();
    let pl_tracks_owned = playlist_tracks.to_vec();
    let exclude_for_prep = Arc::clone(&exclude);
    let prep = tokio::task::spawn_blocking(move || {
        let cooldowns: RecentCooldowns = cat_for_prep
            .recent_cooldowns(now - COOLDOWN_WINDOW_SECS)
            .unwrap_or_default();
        let feedback = cat_for_prep
            .track_feedback_since(now - FEEDBACK_WINDOW_SECS)
            .unwrap_or_else(|_| HashMap::new());
        let rec_engine_opt = rec_for_prep.as_ref().and_then(|svc| svc.engine());
        let analysis = rec_engine_opt
            .as_ref()
            .and_then(|engine| analyze_playlist_clusters(engine, &pl_tracks_owned));
        let rerank_opts = rec_for_prep.as_deref().map(playlist_rerank_options);

        let local_cands = if scope == PlaylistSuggestScope::Qobuz {
            Vec::new()
        } else if let (Some(svc), Some(an), Some(opts)) =
            (rec_for_prep.as_deref(), &analysis, &rerank_opts)
        {
            rec_local_playlist_candidates(
                &cat_for_prep,
                svc,
                &an.query,
                opts,
                &exclude_for_prep,
                fetch_limit * 2,
            )
        } else {
            let fallback_scope = if scope == PlaylistSuggestScope::Local {
                RadioScope::Local
            } else {
                RadioScope::All
            };
            fallback_playlist_candidates(
                &pl_tracks_owned,
                &cat_for_prep,
                fallback_scope,
                fetch_limit,
            )
        };

        (cooldowns, feedback, analysis, rerank_opts, local_cands)
    })
    .await;

    let Ok((cooldowns, feedback, analysis, rerank_opts, local_cands)) = prep else {
        return PlaylistSuggestions {
            tracks: Vec::new(),
            source_counts: BTreeMap::new(),
            signals_used: Vec::new(),
        };
    };

    // Prioritize recent cooldowns + sampled playlist Qobuz IDs, deduplicated and capped so
    // huge playlists never send an oversized `listened_tracks_ids` array to Qobuz.
    let mut listened_qobuz_ids = super::listened_ids(&cooldowns);
    listened_qobuz_ids.truncate(MAX_LISTENED_QOBUZ_IDS);
    let mut seen: HashSet<_> = listened_qobuz_ids.iter().copied().collect();
    for tr in evenly_sample_tracks(playlist_tracks, MAX_LISTENED_QOBUZ_IDS) {
        if listened_qobuz_ids.len() == MAX_LISTENED_QOBUZ_IDS {
            break;
        }
        if tr.qobuz_track_id > 0 && seen.insert(tr.qobuz_track_id) {
            listened_qobuz_ids.push(tr.qobuz_track_id);
        }
    }

    let mut signals_used: Vec<String> = Vec::new();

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

    let mut qobuz_cands = if scope != PlaylistSuggestScope::Local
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
        c.retain(|cand| {
            !exclude.contains_track(&cand.track)
                && (scope != PlaylistSuggestScope::Qobuz
                    || cand.track.source_type != SOURCE_TYPE_LOCAL)
        });
        if !c.is_empty() {
            signals_used.push("qobuz".to_string());
        }
        c
    } else {
        Vec::new()
    };

    // Upgrade remote suggestions to local editions (ISRC-first) so tracks the user owns play
    // locally with their play history, matching Radio and the Similar shelves. Skipped for the
    // Qobuz-only scope, which must stay pure remote.
    if scope != PlaylistSuggestScope::Qobuz && !qobuz_cands.is_empty() {
        let remote_tracks: Vec<Track> = qobuz_cands.iter().map(|c| c.track.clone()).collect();
        let preferred = catalog.prefer_local_tracks(remote_tracks);
        for (c, tr) in qobuz_cands.iter_mut().zip(preferred) {
            c.track = tr;
        }
    }

    let has_local_candidates = !local_cands.is_empty();

    // Offload Qobuz rescoring + final ranking to the blocking pool as well.
    let rec_for_rank = recommend.cloned();
    let exclude_for_rank = Arc::clone(&exclude);
    let ranked_res = tokio::task::spawn_blocking(move || {
        let mut rec_active = false;
        if let (Some(svc), Some(an), Some(opts)) =
            (rec_for_rank.as_deref(), &analysis, &rerank_opts)
        {
            if !qobuz_cands.is_empty() {
                rescore_candidates_with_options(&mut qobuz_cands, svc, &an.query, opts);
            }
            if !local_cands.is_empty() || !qobuz_cands.is_empty() {
                rec_active = true;
            }
        }

        let mut candidates = Vec::with_capacity(local_cands.len() + qobuz_cands.len());
        candidates.extend(local_cands);
        candidates.extend(qobuz_cands);
        candidates.retain(|c| !exclude_for_rank.contains_track(&c.track));

        // Softly demote candidates from artists/albums already represented in the playlist so
        // fresh artists surface first (while still allowing same-artist fill on small libraries).
        for c in &mut candidates {
            let ask = artist_spacing_key(&c.track.artist);
            if !ask.is_empty() && playlist_artists.contains(&ask) {
                c.score -= PLAYLIST_EXISTING_ARTIST_PENALTY;
                let albk = norm_key(strip_edition_suffix(&c.track.album));
                if !albk.is_empty() && playlist_albums.contains(&(ask, albk)) {
                    c.score -= PLAYLIST_EXISTING_ALBUM_PENALTY;
                }
            }
        }

        if candidates.is_empty() {
            return (Vec::new(), BTreeMap::new(), rec_active);
        }

        let source_by_id: HashMap<String, CandidateSource> = candidates
            .iter()
            .map(|c| (c.track.id.clone(), c.source))
            .collect();

        let rank_scope = if scope == PlaylistSuggestScope::Local {
            RadioScope::Local
        } else {
            RadioScope::All
        };
        let ctx = RankContext {
            seed_track: None,
            opener_rule: OpenerRule::None,
            exclude_track_ids: &exclude_for_rank.ids,
            scope: rank_scope,
            limit: limit * 2,
            cooldowns: &cooldowns,
            feedback: &feedback,
            now_unix: now,
            jitter: 0.03,
        };
        let mut rng = rand::rngs::StdRng::from_rng(&mut rand::rng());
        // Pass `None` for rec_engine so playlist suggestions don't apply Radio's
        // track-to-track transition chaining (which locks onto a single sub-vibe cluster).
        let ranked = rank_candidates_with_signals(candidates, &ctx, None, &mut rng);
        let curated = curate_one_per_artist(ranked.tracks, limit);
        let source_counts = tally_source_counts(&curated, &source_by_id);
        (curated, source_counts, rec_active)
    })
    .await;

    let Ok((tracks, source_counts, rec_active)) = ranked_res else {
        return PlaylistSuggestions {
            tracks: Vec::new(),
            source_counts: BTreeMap::new(),
            signals_used,
        };
    };
    if rec_active {
        signals_used.insert(0, "recommender".to_string());
    }
    if has_local_candidates {
        signals_used.push("local".to_string());
    }

    PlaylistSuggestions {
        tracks,
        source_counts,
        signals_used,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(id: &str, artist: &str, album: &str, title: &str, isrc: &str) -> Track {
        Track {
            id: id.to_string(),
            source: "local".to_string(),
            source_type: SOURCE_TYPE_LOCAL.to_string(),
            provider: "local".to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            title: title.to_string(),
            isrc: isrc.to_string(),
            genre: "Indie Folk".to_string(),
            available: true,
            ..Default::default()
        }
    }

    #[test]
    fn exclusions_match_by_id_isrc_and_edition_stripped_title() {
        let excl = PlaylistExclusions {
            ids: HashSet::from(["local:1".to_string()]),
            isrcs: HashSet::from(["USABC1900001".to_string()]),
            artist_title: HashSet::from([(
                norm_key("Andy Shauf"),
                norm_key(strip_edition_suffix("Neon Skyline")),
            )]),
        };

        assert!(excl.contains_track(&mk_track("local:1", "Other", "Alb", "Other", "")));
        assert!(excl.contains_track(&mk_track(
            "qobuz:99",
            "Other",
            "Alb",
            "Other",
            "us-abc-19-00001"
        )));
        assert!(excl.contains_track(&mk_track(
            "qobuz:100",
            "Andy Shauf",
            "Deluxe",
            "Neon Skyline (2024 Remaster)",
            ""
        )));
        assert!(!excl.contains_track(&mk_track(
            "qobuz:101",
            "Andy Shauf",
            "The Party",
            "The Magician",
            ""
        )));
    }

    #[test]
    fn evenly_sample_tracks_handles_zero_short_and_full_span() {
        let tracks: Vec<Track> = (0..10)
            .map(|i| mk_track(&format!("local:{i}"), "Artist", "Alb", &format!("T{i}"), ""))
            .collect();

        assert!(evenly_sample_tracks(&tracks, 0).is_empty());
        assert!(evenly_sample_tracks(&[], 4).is_empty());

        let all = evenly_sample_tracks(&tracks[..3], 5);
        assert_eq!(all.len(), 3);

        let sampled = evenly_sample_tracks(&tracks, 4);
        assert_eq!(sampled.len(), 4);
        assert_eq!(sampled[0].id, "local:0");
        assert_eq!(sampled[3].id, "local:9");
    }

    #[test]
    fn curate_one_per_artist_spaces_ensemble_variants_and_falls_back_on_overflow() {
        let tracks = vec![
            mk_track("local:1", "Bill Evans", "Alb1", "Peace Piece", ""),
            mk_track("local:2", "Bill Evans Trio", "Alb2", "Waltz for Debby", ""),
            mk_track("local:3", "Miles Davis", "Alb3", "So What", ""),
            mk_track("local:4", "Bill Evans", "Alb4", "Blue in Green", ""),
        ];

        // Distinct artists first (Bill Evans Trio shares spacing key with Bill Evans),
        // then overflow fills remaining slots up to limit.
        let curated = curate_one_per_artist(tracks, 3);
        let ids: Vec<&str> = curated.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["local:1", "local:3", "local:2"]);
    }

    #[tokio::test]
    async fn playlist_reuses_candidates_when_seed_lookups_finish_in_different_orders() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        use serde_json::{Value, json};
        use std::sync::Mutex;

        // Only the first medoid needs a provider lookup on the cold build.
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let received = bodies.clone();
        let provider = Router::new()
            .route(
                "/catalog/search",
                get(|| async {
                    Json(json!({"tracks":{"items":[{
                        "id":91, "title":"Song A", "isrc":"USAA11234567",
                        "performer":{"id":5,"name":"Artist A"},
                        "album":{"id":"alb1","genre":{"id":3},"label":{"id":4}}
                    }]}}))
                }),
            )
            .route(
                "/radio/track",
                get(|| async { Json(json!({"tracks":{"items":[]}})) }),
            )
            .route(
                "/dynamic/suggest",
                post(move |Json(body): Json<Value>| async move {
                    received.lock().unwrap().push(body);
                    Json(json!({"tracks":{"items":[{"id":999}]}}))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let qb = QobuzClient::new(crate::qobuz::Config {
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            app_id: "test".into(),
            auth_token: "token".into(),
            ..Default::default()
        });
        let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
        let cat = Catalog::new_in_memory(vec![]);
        let tracks = [
            mk_track("local:a", "Artist A", "Album A", "Song A", "USAA11234567"),
            Track {
                qobuz_track_id: 7,
                qobuz_artist_id: 8,
                qobuz_genre_id: 9,
                qobuz_label_id: 10,
                ..Default::default()
            },
        ];
        for _ in 0..2 {
            let candidates = qobuz_playlist_candidates(&tracks, &cat, &qb, &[], 12).await;
            assert_eq!(candidates.len(), 1);
        }
        let posted = bodies.lock().unwrap();
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0]["track_to_analyse"][0]["track_id"], 91);
        assert_eq!(posted[0]["track_to_analyse"][1]["track_id"], 7);
        server.abort();
    }

    #[tokio::test]
    async fn suggest_for_playlist_demotes_existing_artist_and_album_and_handles_empty() {
        let cat = Catalog::new_in_memory(vec![]);
        let mut seed = mk_track(
            "local:seed",
            "Andy Shauf",
            "The Neon Skyline",
            "Neon Skyline",
            "",
        );
        seed.album_id = "local:a1".to_string();
        let mut same_album = mk_track(
            "local:same_alb",
            "Andy Shauf",
            "The Neon Skyline",
            "Clove Cigarette",
            "",
        );
        same_album.album_id = "local:a1".to_string();
        let mut fresh_artist = mk_track(
            "local:fresh",
            "Alexi Murdoch",
            "Time Without Consequence",
            "Orange Sky",
            "",
        );
        fresh_artist.album_id = "local:a2".to_string();

        let alb1 = crate::library::Album {
            id: "local:a1".to_string(),
            source: "local".to_string(),
            source_type: SOURCE_TYPE_LOCAL.to_string(),
            provider: "local".to_string(),
            title: "The Neon Skyline".to_string(),
            artist: "Andy Shauf".to_string(),
            genre: "Indie Folk".to_string(),
            available: true,
            ..Default::default()
        };
        let alb2 = crate::library::Album {
            id: "local:a2".to_string(),
            title: "Time Without Consequence".to_string(),
            artist: "Alexi Murdoch".to_string(),
            ..alb1.clone()
        };
        cat.store()
            .upsert_album_with_tracks(&alb1, &[seed.clone(), same_album])
            .unwrap();
        cat.store()
            .upsert_album_with_tracks(&alb2, &[fresh_artist])
            .unwrap();

        // Empty playlist returns empty suggestions.
        let empty =
            suggest_for_playlist(&cat, None, None, &[], 6, PlaylistSuggestScope::Local, &[]).await;
        assert!(empty.tracks.is_empty());

        // Fresh artist ranks ahead of another track from the exact same album, while the
        // same-album track still fills in when the library is small.
        let sugg = suggest_for_playlist(
            &cat,
            None,
            None,
            &[seed],
            6,
            PlaylistSuggestScope::Local,
            &[],
        )
        .await;
        let ids: Vec<&str> = sugg.tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["local:fresh", "local:same_alb"]);
    }
}
