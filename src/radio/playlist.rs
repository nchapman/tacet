//! Model-assisted playlist continuation and local playlist naming.
//!
//! - `suggest_for_playlist`: gathers candidates from `SonicIndex` (multi-track acoustic
//!   centroid), Qobuz (multi-track `dynamic_suggest` + bounded `/radio/track` anchors),
//!   and local metadata fallback, then reranks the unified pool with `tacet-rec`'s
//!   multi-seed neural query + whole-library `TasteProfile` while strictly excluding
//!   tracks already in the playlist (by ID, ISRC, and normalized artist+title).
//! - `suggest_playlist_names`: pure, instant, 100% local heuristic namer that inspects
//!   artist dominance, genres, and release decades to propose concise, human-sounding
//!   playlist titles.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use rand::SeedableRng;
use serde::Serialize;
use tacet_rec::{RecommenderEngine, SeedSpec, SeedType};

use crate::library::{
    Catalog, RecentCooldowns, SOURCE_TYPE_LOCAL, Track, TrackFilter, normalize_isrc,
};
use crate::qobuz::{Client as QobuzClient, DynamicSuggestSeed};
use crate::recommend::RecommendService;
use crate::recommend::fusion::norm_key;
use crate::recommend::local_index::{
    resolve_artist_row, resolve_genre_fallback, resolve_track_row,
};
use crate::recommend::unified::RecQuerySeed;
use crate::sonic::SonicIndex;

use super::rank::{OpenerRule, RankContext, rank_candidates_with_signals, source_base_weight};
use super::sources::recommender::rescore_candidates_with_recommender;
use super::types::{Candidate, CandidateSource, RadioScope};

const PLAYLIST_SUGGEST_DEFAULT_LIMIT: usize = 12;
const PLAYLIST_SUGGEST_MAX_LIMIT: usize = 30;
const PLAYLIST_QOBUZ_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_REC_SEED_TRACKS: usize = 40;
const MAX_QOBUZ_RADIO_ANCHORS: usize = 2;
const MAX_QOBUZ_DYNAMIC_SEEDS: usize = 4;
const COOLDOWN_WINDOW_SECS: i64 = 6 * 3600;
const FEEDBACK_WINDOW_SECS: i64 = 90 * 24 * 3600;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSuggestions {
    pub tracks: Vec<Track>,
    pub source_counts: BTreeMap<String, usize>,
    pub signals_used: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistNameSuggestion {
    pub name: String,
    pub alternatives: Vec<String>,
}

/// Build a multi-track `tacet-rec` centroid query from up to `MAX_REC_SEED_TRACKS` playlist tracks.
fn build_playlist_rec_query(engine: &RecommenderEngine, tracks: &[Track]) -> Option<RecQuerySeed> {
    let mut seeds: Vec<SeedSpec> = Vec::new();
    let mut seen_values: HashSet<(u8, String)> = HashSet::new();

    for tr in tracks.iter().take(MAX_REC_SEED_TRACKS) {
        if let Some((mbid, _, _)) = resolve_track_row(engine, tr) {
            if seen_values.insert((0, mbid.clone())) {
                seeds.push(SeedSpec {
                    entity_type: SeedType::Recording,
                    value: mbid,
                    weight: 1.0,
                });
            }
        } else if let Some((mbid, _, _)) = resolve_artist_row(engine, &tr.artist, &tr.mb_artist_id)
        {
            if seen_values.insert((1, mbid.clone())) {
                seeds.push(SeedSpec {
                    entity_type: SeedType::Artist,
                    value: mbid,
                    weight: 0.6,
                });
            }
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
    engine
        .resolve_query(&seeds, &[])
        .map(|query| RecQuerySeed { query })
}

fn sonic_playlist_candidates(
    tracks: &[Track],
    exclude_ids: &HashSet<String>,
    catalog: &Catalog,
    sonic_index: &SonicIndex,
    limit: usize,
) -> Vec<Candidate> {
    if sonic_index.is_empty() || limit == 0 {
        return Vec::new();
    }
    let seed_ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
    let Some(centroid) = sonic_index.centroid_for_tracks(&seed_ids) else {
        return Vec::new();
    };
    let base = source_base_weight(CandidateSource::Sonic);
    sonic_index
        .similar_to_vector(&centroid, exclude_ids, limit)
        .into_iter()
        .filter(|(_, sim)| *sim > 0.25)
        .filter_map(|(track_id, sim)| {
            let track = catalog.track(&track_id)?;
            if !track.available {
                return None;
            }
            Some(Candidate {
                track,
                score: base * sim.clamp(0.0, 1.0),
                source: CandidateSource::Sonic,
            })
        })
        .collect()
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
    tracks: &[Track],
    qobuz: &Arc<QobuzClient>,
    listened_qobuz_ids: &[i64],
    limit: usize,
) -> Vec<Candidate> {
    if !qobuz.is_connected() || limit == 0 {
        return Vec::new();
    }

    // Pick diverse Qobuz anchor tracks (distinct artists, preferring most recently added / tail
    // and opener so suggestions fit the playlist's overall arc).
    let mut seen_artists: HashSet<String> = HashSet::new();
    let mut radio_anchors: Vec<i64> = Vec::new();
    let mut dynamic_seeds: Vec<DynamicSuggestSeed> = Vec::new();

    for tr in tracks.iter().rev() {
        if tr.qobuz_track_id <= 0 {
            continue;
        }
        let artist_key = norm_key(&tr.artist);
        if !artist_key.is_empty() && !seen_artists.insert(artist_key) {
            continue;
        }
        if radio_anchors.len() < MAX_QOBUZ_RADIO_ANCHORS {
            radio_anchors.push(tr.qobuz_track_id);
        }
        if dynamic_seeds.len() < MAX_QOBUZ_DYNAMIC_SEEDS
            && tr.qobuz_artist_id > 0
            && tr.qobuz_genre_id > 0
            && tr.qobuz_label_id > 0
        {
            dynamic_seeds.push(DynamicSuggestSeed {
                track_id: tr.qobuz_track_id,
                artist_id: tr.qobuz_artist_id,
                genre_id: tr.qobuz_genre_id,
                label_id: tr.qobuz_label_id,
            });
        }
        if radio_anchors.len() >= MAX_QOBUZ_RADIO_ANCHORS
            && dynamic_seeds.len() >= MAX_QOBUZ_DYNAMIC_SEEDS
        {
            break;
        }
    }

    if radio_anchors.is_empty() && dynamic_seeds.is_empty() {
        return Vec::new();
    }

    let fut = async {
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

/// Generate model-assisted track suggestions to continue an existing playlist.
#[allow(clippy::too_many_lines)]
pub async fn suggest_for_playlist(
    catalog: &Arc<Catalog>,
    qobuz: Option<&Arc<QobuzClient>>,
    sonic_index: &Arc<SonicIndex>,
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

    let sonic_cands = sonic_playlist_candidates(
        playlist_tracks,
        &exclude_ids,
        catalog,
        sonic_index,
        fetch_limit,
    );
    if !sonic_cands.is_empty() {
        signals_used.push("sonic".to_string());
    }

    let qobuz_cands = if scope == RadioScope::All
        && let Some(qb) = qobuz
        && qb.is_connected()
    {
        let c =
            qobuz_playlist_candidates(playlist_tracks, qb, &listened_qobuz_ids, fetch_limit).await;
        if !c.is_empty() {
            signals_used.push("qobuz".to_string());
        }
        c
    } else {
        Vec::new()
    };

    let fallback_cands = fallback_playlist_candidates(playlist_tracks, catalog, scope, fetch_limit);

    let mut candidates =
        Vec::with_capacity(sonic_cands.len() + qobuz_cands.len() + fallback_cands.len());
    candidates.extend(sonic_cands);
    candidates.extend(qobuz_cands);
    candidates.extend(fallback_cands);

    let rec_engine_opt = recommend.and_then(|svc| svc.engine());
    let rec_query = rec_engine_opt
        .as_ref()
        .and_then(|engine| build_playlist_rec_query(engine, playlist_tracks));

    // When the playlist has few/no direct Sonic or metadata matches in the local library
    // (common for Qobuz playlists when viewing Local-only suggestions), pull a bounded pool
    // of local library tracks so `tacet-rec` can rank them against the playlist's neural vibe.
    if candidates.len() < limit
        && rec_query.is_some()
        && let Ok((local_pool, _)) = catalog.query_tracks(&TrackFilter {
            source_type: SOURCE_TYPE_LOCAL.to_string(),
            limit: 300,
            ..Default::default()
        })
    {
        let base = source_base_weight(CandidateSource::LocalFallback) * 0.85;
        for tr in local_pool {
            candidates.push(Candidate {
                track: tr,
                score: base,
                source: CandidateSource::LocalFallback,
            });
        }
    }

    // Exclude cross-provider duplicates of tracks already in the playlist before reranking.
    candidates.retain(|c| {
        if exclude_ids.contains(&c.track.id) {
            return false;
        }
        let isrc = normalize_isrc(&c.track.isrc);
        if !isrc.is_empty() && exclude_isrcs.contains(&isrc) {
            return false;
        }
        let ak = norm_key(&c.track.artist);
        let tk = norm_key(&c.track.title);
        if !ak.is_empty() && !tk.is_empty() && exclude_artist_title.contains(&(ak, tk)) {
            return false;
        }
        true
    });

    if candidates.is_empty() {
        return PlaylistSuggestions {
            tracks: Vec::new(),
            source_counts: BTreeMap::new(),
            signals_used,
        };
    }

    // Uniform neural reranking using the playlist's multi-seed centroid in `tacet-rec`.
    if let (Some(svc), Some(rq)) = (recommend, rec_query.as_ref()) {
        rescore_candidates_with_recommender(&mut candidates, svc, rq);
        signals_used.insert(0, "recommender".to_string());
    }

    let ctx = RankContext {
        seed_track: None,
        opener_rule: OpenerRule::None,
        exclude_track_ids: &exclude_ids,
        scope,
        limit,
        cooldowns: &cooldowns,
        feedback: &feedback,
        now_unix: now,
        jitter: 0.03,
    };
    let mut rng = rand::rngs::StdRng::from_os_rng();
    let ranked = rank_candidates_with_signals(
        candidates,
        &ctx,
        Some(sonic_index.as_ref()),
        rec_engine_opt.as_deref(),
        &mut rng,
    );

    PlaylistSuggestions {
        tracks: ranked.tracks,
        source_counts: ranked.source_counts,
        signals_used,
    }
}

fn clean_genre_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Strip overly generic or noisy parentheticals and pick the primary genre token.
    let primary = trimmed
        .split(['/', ';', ','])
        .next()
        .unwrap_or(trimmed)
        .trim();
    if primary.eq_ignore_ascii_case("other")
        || primary.eq_ignore_ascii_case("unknown")
        || primary.eq_ignore_ascii_case("misc")
    {
        return String::new();
    }
    primary.to_string()
}

fn format_decade(decade: i32) -> String {
    if (1950..2000).contains(&decade) {
        format!("{}s", decade % 100)
    } else {
        format!("{decade}s")
    }
}

/// Pure, instant local playlist namer. Inspects track artists, genres, and release years
/// to produce a crisp primary name plus 2–3 distinct alternatives.
#[allow(clippy::too_many_lines)]
pub fn suggest_playlist_names(tracks: &[Track]) -> PlaylistNameSuggestion {
    if tracks.is_empty() {
        return PlaylistNameSuggestion {
            name: "New Playlist".to_string(),
            alternatives: vec!["Listening Session".to_string(), "Favorites".to_string()],
        };
    }

    let total = tracks.len();
    let mut artist_counts: HashMap<String, (String, usize)> = HashMap::new();
    let mut genre_counts: HashMap<String, (String, usize)> = HashMap::new();
    let mut decade_counts: HashMap<i32, usize> = HashMap::new();
    let mut album_counts: HashMap<String, (String, usize)> = HashMap::new();

    for tr in tracks {
        let a = tr.artist.trim();
        if !a.is_empty() {
            let k = a.to_lowercase();
            artist_counts
                .entry(k)
                .and_modify(|e| e.1 += 1)
                .or_insert_with(|| (a.to_string(), 1));
        }
        let g = clean_genre_label(&tr.genre);
        if !g.is_empty() {
            let k = g.to_lowercase();
            genre_counts
                .entry(k)
                .and_modify(|e| e.1 += 1)
                .or_insert_with(|| (g, 1));
        }
        if (1920..=2035).contains(&tr.year) {
            let dec = (tr.year / 10) * 10;
            *decade_counts.entry(dec).or_insert(0) += 1;
        }
        let alb = tr.album.trim();
        if !alb.is_empty() {
            let k = alb.to_lowercase();
            album_counts
                .entry(k)
                .and_modify(|e| e.1 += 1)
                .or_insert_with(|| (alb.to_string(), 1));
        }
    }

    let mut artists: Vec<(String, usize)> = artist_counts.into_values().collect();
    artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut genres: Vec<(String, usize)> = genre_counts.into_values().collect();
    genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut decades: Vec<(i32, usize)> = decade_counts.into_iter().collect();
    decades.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));

    let mut albums: Vec<(String, usize)> = album_counts.into_values().collect();
    albums.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut candidates: Vec<String> = Vec::new();
    let mut push_unique = |s: String| {
        let trimmed = s.trim();
        if !trimmed.is_empty()
            && !candidates
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            candidates.push(trimmed.to_string());
        }
    };

    // 1. Single album dominance (e.g. saved an album queue)
    if let Some((alb, cnt)) = albums.first()
        && *cnt * 100 / total >= 80
        && total >= 3
        && let Some((art, _)) = artists.first()
    {
        push_unique(format!("{art} — {alb}"));
        push_unique(format!("{alb} Session"));
    }

    // 2. Single artist dominance (>= 65% of tracks)
    if let Some((art, cnt)) = artists.first()
        && *cnt * 100 / total >= 65
    {
        push_unique(format!("{art} Essentials"));
        push_unique(format!("{art} Mix"));
        if let Some((g, _)) = genres.first() {
            push_unique(format!("{art} & {g}"));
        }
    }

    // 3. Dominant genre + era (e.g. "60s Jazz", "90s Rock")
    if let Some((g1, g1_cnt)) = genres.first() {
        let g1_share = g1_cnt * 100 / total;
        if let Some((dec, d_cnt)) = decades.first()
            && *d_cnt * 100 / total >= 50
            && g1_share >= 40
        {
            push_unique(format!("{} {g1}", format_decade(*dec)));
        }
        if let Some((g2, g2_cnt)) = genres.get(1)
            && *g2_cnt * 100 / total >= 20
        {
            push_unique(format!("{g1} & {g2}"));
        }
        if g1_share >= 45 {
            push_unique(format!("{g1} Mix"));
            push_unique(format!("{g1} Session"));
        }
    }

    // 4. Two or more standout artists
    if artists.len() >= 2 {
        let a1 = &artists[0].0;
        let a2 = &artists[1].0;
        if artists.len() == 2 {
            push_unique(format!("{a1} & {a2}"));
        } else {
            push_unique(format!("{a1}, {a2} & More"));
        }
    }

    // 5. Era-only fallback (e.g. "70s Favorites")
    if let Some((dec, d_cnt)) = decades.first()
        && *d_cnt * 100 / total >= 55
    {
        push_unique(format!("{} Favorites", format_decade(*dec)));
    }

    // 6. Always ensure clean fallbacks
    if let Some((a1, _)) = artists.first() {
        push_unique(format!("{a1} Radio"));
    }
    push_unique("Listening Session".to_string());
    push_unique("Mixed Favorites".to_string());

    let name = candidates.remove(0);
    candidates.truncate(3);
    PlaylistNameSuggestion {
        name,
        alternatives: candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(id: &str, artist: &str, album: &str, genre: &str, year: i32) -> Track {
        Track {
            id: id.into(),
            title: format!("Track {id}"),
            artist: artist.into(),
            album: album.into(),
            genre: genre.into(),
            year,
            available: true,
            ..Default::default()
        }
    }

    #[test]
    fn suggest_names_handles_single_artist_genre_era_and_mixed() {
        let miles = vec![
            mk_track("1", "Miles Davis", "Kind of Blue", "Jazz", 1959),
            mk_track("2", "Miles Davis", "Milestones", "Jazz", 1958),
            mk_track("3", "Miles Davis", "In a Silent Way", "Jazz", 1969),
        ];
        let s1 = suggest_playlist_names(&miles);
        assert_eq!(s1.name, "Miles Davis Essentials");
        assert!(!s1.alternatives.is_empty());

        let sixties_jazz = vec![
            mk_track("1", "Miles Davis", "A", "Jazz", 1964),
            mk_track("2", "John Coltrane", "B", "Jazz", 1965),
            mk_track("3", "Bill Evans", "C", "Jazz", 1961),
            mk_track("4", "Herbie Hancock", "D", "Jazz", 1965),
        ];
        let s2 = suggest_playlist_names(&sixties_jazz);
        assert_eq!(s2.name, "60s Jazz");

        let dual = vec![
            mk_track("1", "Tycho", "A", "Ambient", 2014),
            mk_track("2", "Boards of Canada", "B", "Electronic", 2002),
            mk_track("3", "Brian Eno", "C", "Ambient", 1978),
            mk_track("4", "Aphex Twin", "D", "Electronic", 1994),
        ];
        let s3 = suggest_playlist_names(&dual);
        assert_eq!(s3.name, "Ambient & Electronic");
    }
}
