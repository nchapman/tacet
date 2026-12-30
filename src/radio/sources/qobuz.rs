use std::sync::Arc;
use std::time::Duration;

use crate::library::{Catalog, Track};
use crate::qobuz::{Client as QobuzClient, DynamicSuggestSeed};
use crate::recommend::resolver::{
    resolve_cached_qobuz_album_id, resolve_cached_qobuz_artist_id, resolve_cached_qobuz_track,
};

use crate::radio::rank::source_base_weight;
use crate::radio::seed::ResolvedSeed;
use crate::radio::types::{Candidate, CandidateSource};

const QOBUZ_SOURCE_TIMEOUT: Duration = Duration::from_secs(4);

/// Generates candidates from Qobuz, preferring the fast single-request `/radio/*` endpoints
/// (`GET /radio/artist`, `GET /radio/album`, `GET /radio/track`) and blending with
/// `POST /dynamic/suggest` + concurrent similar-artist/album fan-out when needed.
pub async fn candidates_from_qobuz(
    seed: &ResolvedSeed,
    catalog: &Catalog,
    qobuz: &Arc<QobuzClient>,
    listened_qobuz_ids: &[i64],
    limit: usize,
) -> Vec<Candidate> {
    if !qobuz.is_connected() || limit == 0 {
        return Vec::new();
    }

    match tokio::time::timeout(
        QOBUZ_SOURCE_TIMEOUT,
        fetch_qobuz_candidates(seed, catalog, qobuz, listened_qobuz_ids, limit),
    )
    .await
    {
        Ok(cands) => cands,
        Err(_) => {
            tracing::debug!(seed = %seed.label, "qobuz radio source timed out");
            Vec::new()
        }
    }
}

async fn fetch_qobuz_candidates(
    seed: &ResolvedSeed,
    catalog: &Catalog,
    qobuz: &Arc<QobuzClient>,
    listened_qobuz_ids: &[i64],
    limit: usize,
) -> Vec<Candidate> {
    let mut out = Vec::new();

    // 1. Primary fast path: Qobuz's dedicated single-request /radio/{artist,album,track}
    let radio_tracks = fetch_dedicated_radio(seed, catalog, qobuz).await;
    if !radio_tracks.is_empty() {
        let base = source_base_weight(CandidateSource::QobuzDynamic);
        let n = radio_tracks.len().max(1) as f32;
        for (i, track) in radio_tracks.into_iter().enumerate() {
            let decay = 1.0 - (i as f32 / (n * 3.0));
            out.push(Candidate {
                track,
                score: base * decay,
                source: CandidateSource::QobuzDynamic,
            });
        }
    }

    // 2. Fallback to POST /dynamic/suggest only when /radio/* came up thin or empty
    if out.len() < limit / 2 {
        let suggest_seeds = resolve_dynamic_seeds(seed, catalog, qobuz).await;
        if !suggest_seeds.is_empty()
            && let Ok(tracks) = qobuz
                .dynamic_suggest(&suggest_seeds, listened_qobuz_ids, (limit as i32).min(30))
                .await
        {
            let base = source_base_weight(CandidateSource::QobuzDynamic);
            let n = tracks.len().max(1) as f32;
            for (i, track) in tracks.into_iter().enumerate() {
                let decay = 1.0 - (i as f32 / (n * 2.5));
                out.push(Candidate {
                    track,
                    score: base * decay,
                    source: CandidateSource::QobuzDynamic,
                });
            }
        }
    }

    // 3. Fallback fan-out (concurrent) only when /radio/* + /dynamic/suggest came up thin
    if out.len() < limit / 2 {
        if !seed.qobuz_album_id.is_empty() && seed.kind == "album" {
            out.extend(fetch_similar_album_tracks(&seed.qobuz_album_id, qobuz).await);
        } else if seed.qobuz_artist_id > 0 {
            out.extend(fetch_similar_artist_tracks(seed.qobuz_artist_id, qobuz).await);
        }
    }

    out
}

async fn fetch_dedicated_radio(
    seed: &ResolvedSeed,
    catalog: &Catalog,
    qobuz: &Arc<QobuzClient>,
) -> Vec<Track> {
    match seed.kind {
        "artist" => {
            let existing = (seed.qobuz_artist_id > 0).then_some(seed.qobuz_artist_id);
            let aid = resolve_cached_qobuz_artist_id(catalog, qobuz, &seed.artist_name, existing)
                .await
                .unwrap_or(0);
            if aid > 0 {
                qobuz.radio_artist(aid).await.unwrap_or_default()
            } else {
                Vec::new()
            }
        }
        "album" => {
            let qid = if !seed.qobuz_album_id.is_empty() {
                seed.qobuz_album_id.clone()
            } else if let Some(first) = seed.seed_tracks.first()
                && let Some(alb) = catalog.album(&first.album_id)
            {
                resolve_cached_qobuz_album_id(catalog, qobuz, &alb).await
            } else {
                String::new()
            };
            if !qid.is_empty() {
                qobuz.radio_album(&qid).await.unwrap_or_default()
            } else {
                Vec::new()
            }
        }
        "track" => {
            let tid = if let Some(ref tr) = seed.seed_track {
                resolve_cached_qobuz_track(catalog, qobuz, tr)
                    .await
                    .map_or(0, |s| s.track_id)
            } else {
                0
            };
            if tid > 0 {
                qobuz.radio_track(tid).await.unwrap_or_default()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

async fn fetch_similar_album_tracks(album_id: &str, qobuz: &Arc<QobuzClient>) -> Vec<Candidate> {
    let Ok(sim_albums) = qobuz.similar_albums(album_id, 6).await else {
        return Vec::new();
    };
    let mut set = tokio::task::JoinSet::new();
    for (ai, alb) in sim_albums.into_iter().take(4).enumerate() {
        let q = Arc::clone(qobuz);
        set.spawn(async move {
            let raw_id = alb.id.strip_prefix("qobuz:").unwrap_or(&alb.id);
            let full = q.get_album(raw_id).await.ok()?;
            Some((ai, full.tracks))
        });
    }
    let base = source_base_weight(CandidateSource::QobuzSimilar);
    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some((ai, tracks))) = res {
            for (ti, tr) in tracks.into_iter().take(3).enumerate() {
                out.push(Candidate {
                    track: tr,
                    score: base - (ai as f32 * 0.04) - (ti as f32 * 0.02),
                    source: CandidateSource::QobuzSimilar,
                });
            }
        }
    }
    out
}

async fn fetch_similar_artist_tracks(artist_id: i64, qobuz: &Arc<QobuzClient>) -> Vec<Candidate> {
    let Ok(sim_artists) = qobuz.similar_artists(artist_id, 8).await else {
        return Vec::new();
    };
    let mut set = tokio::task::JoinSet::new();
    for (ai, art) in sim_artists.into_iter().take(5).enumerate() {
        let q = Arc::clone(qobuz);
        set.spawn(async move {
            let detail = q.get_artist(art.id, 4).await.ok()?;
            Some((ai, detail.tracks))
        });
    }
    let base = source_base_weight(CandidateSource::QobuzSimilar);
    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some((ai, tracks))) = res {
            for (ti, tr) in tracks.into_iter().take(3).enumerate() {
                out.push(Candidate {
                    track: tr,
                    score: base - (ai as f32 * 0.03) - (ti as f32 * 0.02),
                    source: CandidateSource::QobuzSimilar,
                });
            }
        }
    }
    out
}

async fn resolve_dynamic_seeds(
    seed: &ResolvedSeed,
    catalog: &Catalog,
    qobuz: &Arc<QobuzClient>,
) -> Vec<DynamicSuggestSeed> {
    let mut seeds = Vec::new();
    for tr in seed.seed_tracks.iter().take(3) {
        if let Some(ds) = track_to_suggest_seed(tr) {
            seeds.push(ds);
        }
    }
    if !seeds.is_empty() {
        return seeds;
    }

    // Resolve a local seed track once via the SQLite rec_qobuz_map cache (0 HTTP calls warm).
    if let Some(tr) = seed.seed_tracks.first()
        && let Some(ds) = resolve_cached_qobuz_track(catalog, qobuz, tr).await
        && ds.track_id > 0
        && ds.artist_id > 0
        && ds.genre_id > 0
        && ds.label_id > 0
    {
        seeds.push(ds);
    }
    seeds
}

fn track_to_suggest_seed(tr: &Track) -> Option<DynamicSuggestSeed> {
    if tr.qobuz_track_id > 0
        && tr.qobuz_artist_id > 0
        && tr.qobuz_genre_id > 0
        && tr.qobuz_label_id > 0
    {
        Some(DynamicSuggestSeed {
            track_id: tr.qobuz_track_id,
            artist_id: tr.qobuz_artist_id,
            genre_id: tr.qobuz_genre_id,
            label_id: tr.qobuz_label_id,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qobuz::Config;
    use axum::extract::Query;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn spawn_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), srv)
    }

    fn mock_client(base_url: String) -> Arc<QobuzClient> {
        QobuzClient::new(Config {
            base_url,
            app_id: "100".into(),
            app_secret: "sec".into(),
            auth_token: "tok".into(),
            ..Default::default()
        })
    }

    fn mk_seed(kind: &'static str) -> ResolvedSeed {
        ResolvedSeed {
            kind,
            label: "test seed".into(),
            seed_track: None,
            seed_album: None,
            seed_tracks: Vec::new(),
            exclude_track_ids: HashSet::new(),
            artist_name: String::new(),
            qobuz_album_id: String::new(),
            qobuz_artist_id: 0,
            mb_artist_id: String::new(),
            genre: String::new(),
            year: 0,
        }
    }

    fn qtrack(id: i64) -> Track {
        Track {
            id: format!("qobuz:{id}"),
            title: format!("Track {id}"),
            qobuz_track_id: id,
            qobuz_artist_id: 20,
            qobuz_genre_id: 30,
            qobuz_label_id: 40,
            ..Default::default()
        }
    }

    fn radio_track_json(id: i64, title: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id, "title": title, "duration": 120,
            "artists": [{"id": 20, "name": "A", "roles": ["main-artist"]}],
            "album": {"id": "al", "title": "Alb"}
        })
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-5,
            "expected score ~{expected}, got {actual}"
        );
    }

    #[test]
    fn track_to_suggest_seed_requires_all_four_ids() {
        let tr = qtrack(11);
        let seed = track_to_suggest_seed(&tr).unwrap();
        assert_eq!(seed.track_id, 11);
        assert_eq!(seed.artist_id, 20);
        assert_eq!(seed.genre_id, 30);
        assert_eq!(seed.label_id, 40);

        for zero in ["track", "artist", "genre", "label"] {
            let mut partial = tr.clone();
            match zero {
                "track" => partial.qobuz_track_id = 0,
                "artist" => partial.qobuz_artist_id = 0,
                "genre" => partial.qobuz_genre_id = 0,
                _ => partial.qobuz_label_id = 0,
            }
            assert!(
                track_to_suggest_seed(&partial).is_none(),
                "seed with zero {zero} id must be rejected"
            );
        }
        assert!(track_to_suggest_seed(&Track::default()).is_none());
    }

    #[tokio::test]
    async fn candidates_empty_when_disconnected_or_limit_zero() {
        let catalog = Catalog::new_in_memory(vec![]);
        let seed = mk_seed("track");

        let anon = QobuzClient::new(Config::default());
        assert!(
            candidates_from_qobuz(&seed, &catalog, &anon, &[], 10)
                .await
                .is_empty()
        );

        // Connected with a request-capable seed: limit 0 must short-circuit before any HTTP.
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().fallback(get(move || {
            let h = Arc::clone(&h);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                Json(serde_json::json!({"tracks": {"items": []}}))
            }
        }));
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let mut artist_seed = mk_seed("artist");
        artist_seed.qobuz_artist_id = 42;
        // Sanity: a non-zero limit does reach the mock, so 0 hits below proves the guard.
        let _ = candidates_from_qobuz(&artist_seed, &catalog, &c, &[], 10).await;
        assert!(hits.load(Ordering::SeqCst) > 0);
        hits.store(0, Ordering::SeqCst);
        assert!(
            candidates_from_qobuz(&artist_seed, &catalog, &c, &[], 0)
                .await
                .is_empty()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn track_seed_dedicated_radio_scores_decay_in_order() {
        let app = Router::new().route(
            "/radio/track",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("track_id").map(String::as_str), Some("11"));
                Json(serde_json::json!({"tracks": {"items": [
                    radio_track_json(101, "One"),
                    radio_track_json(102, "Two"),
                    radio_track_json(103, "Three")
                ]}}))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        let mut seed = mk_seed("track");
        seed.seed_track = Some(qtrack(11));
        seed.seed_tracks = vec![qtrack(11)];

        // 3 radio tracks >= limit/2 -> no dynamic-suggest fallback.
        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 4).await;
        assert_eq!(cands.len(), 3);
        let base_w = source_base_weight(CandidateSource::QobuzDynamic);
        for (i, cand) in cands.iter().enumerate() {
            assert_eq!(cand.track.id, format!("qobuz:{}", 101 + i as i64));
            assert_eq!(cand.source, CandidateSource::QobuzDynamic);
            assert_close(cand.score, base_w * (1.0 - i as f32 / 9.0));
        }

        srv.abort();
    }

    #[tokio::test]
    async fn thin_radio_blends_dynamic_suggest_with_listened_ids() {
        let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_c = Arc::clone(&bodies);
        let app = Router::new()
            .route(
                "/radio/track",
                get(|| async {
                    Json(serde_json::json!({"tracks": {"items": [radio_track_json(11, "Radio")]}}))
                }),
            )
            .route(
                "/dynamic/suggest",
                post(move |Json(body): Json<serde_json::Value>| {
                    let bodies = Arc::clone(&bodies_c);
                    async move {
                        bodies.lock().unwrap().push(body);
                        Json(serde_json::json!({"tracks": {"items": [
                            {"id": 12, "title": "Sug One", "duration": 100},
                            {"id": 13, "title": "Sug Two", "duration": 100}
                        ]}}))
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        let mut seed = mk_seed("track");
        seed.seed_track = Some(qtrack(11));
        seed.seed_tracks = vec![qtrack(11)];

        // 1 radio track < limit/2 -> dynamic suggest kicks in; seed has no
        // artist/album ids so the similar fan-out stays empty.
        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[7], 10).await;
        assert_eq!(cands.len(), 3);

        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 1);
            assert_eq!(bodies[0]["limit"], 10);
            assert_eq!(bodies[0]["listened_tracks_ids"], serde_json::json!([7]));
            let seeds = bodies[0]["track_to_analyse"].as_array().unwrap();
            assert_eq!(seeds.len(), 1);
            assert_eq!(seeds[0]["track_id"], 11);
        }

        let again = candidates_from_qobuz(&seed, &catalog, &c, &[7], 10).await;
        assert_eq!(again.len(), 3);
        assert_eq!(bodies.lock().unwrap().len(), 1);
        let changed = candidates_from_qobuz(&seed, &catalog, &c, &[7, 8], 10).await;
        assert_eq!(changed.len(), 3);
        assert_eq!(bodies.lock().unwrap().len(), 2);

        let by_id: HashMap<&str, f32> = cands
            .iter()
            .map(|cd| (cd.track.id.as_str(), cd.score))
            .collect();
        let base_w = source_base_weight(CandidateSource::QobuzDynamic);
        assert_close(by_id["qobuz:11"], base_w); // radio decay n=1 -> 1.0
        assert_close(by_id["qobuz:12"], base_w); // suggest decay n=2 -> 1.0
        assert_close(by_id["qobuz:13"], base_w * (1.0 - 1.0 / 5.0));
        assert!(
            cands
                .iter()
                .all(|cd| cd.source == CandidateSource::QobuzDynamic)
        );

        srv.abort();
    }

    #[tokio::test]
    async fn album_seed_fanout_scores_similar_album_tracks_by_position() {
        let app = Router::new()
            .route(
                "/radio/album",
                get(|| async { Json(serde_json::json!({"tracks": {"items": []}})) }),
            )
            .route(
                "/album/suggest",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("album_id").map(String::as_str), Some("qa1"));
                    assert_eq!(q.get("limit").map(String::as_str), Some("6"));
                    Json(serde_json::json!({"albums": {"items": [
                        {"id": "s1", "title": "Sim One"},
                        {"id": "s2", "title": "Sim Two"}
                    ]}}))
                }),
            )
            .route(
                "/album/get",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let (id, track_ids): (&str, Vec<i64>) =
                        match q.get("album_id").map(String::as_str) {
                            Some("s1") => ("s1", vec![111, 112, 113, 114]),
                            Some("s2") => ("s2", vec![211, 212]),
                            other => panic!("unexpected album_id {other:?}"),
                        };
                    let items: Vec<serde_json::Value> = track_ids
                        .into_iter()
                        .map(|tid| serde_json::json!({"id": tid, "title": format!("T{tid}"), "duration": 60}))
                        .collect();
                    Json(serde_json::json!({"id": id, "title": "Sim", "tracks": {"items": items}}))
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        let mut seed = mk_seed("album");
        seed.qobuz_album_id = "qa1".into();

        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 10).await;
        // 3 tracks from the first similar album (4th dropped) + 2 from the second.
        assert_eq!(cands.len(), 5);
        assert!(
            cands
                .iter()
                .all(|cd| cd.source == CandidateSource::QobuzSimilar)
        );

        let by_id: HashMap<&str, f32> = cands
            .iter()
            .map(|cd| (cd.track.id.as_str(), cd.score))
            .collect();
        let base_w = source_base_weight(CandidateSource::QobuzSimilar);
        assert_close(by_id["qobuz:111"], base_w);
        assert_close(by_id["qobuz:112"], base_w - 0.02);
        assert_close(by_id["qobuz:113"], base_w - 0.04);
        assert_close(by_id["qobuz:211"], base_w - 0.04);
        assert_close(by_id["qobuz:212"], base_w - 0.06);
        assert!(!by_id.contains_key("qobuz:114"));

        srv.abort();
    }

    #[tokio::test]
    async fn artist_seed_fanout_scores_similar_artist_tracks_by_position() {
        let app = Router::new()
            .route(
                "/radio/artist",
                get(|| async { Json(serde_json::json!({"tracks": {"items": []}})) }),
            )
            .route(
                "/artist/getSimilarArtists",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("artist_id").map(String::as_str), Some("42"));
                    Json(serde_json::json!({"artists": {"items": [
                        {"id": 81, "name": "B"},
                        {"id": 82, "name": "C"}
                    ]}}))
                }),
            )
            .route(
                "/artist/get",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let id: i64 = q.get("artist_id").unwrap().parse().unwrap();
                    let name = if id == 81 { "B" } else { "C" };
                    Json(serde_json::json!({"id": id, "name": name}))
                }),
            )
            .route(
                "/artist/page",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let id: i64 = q.get("artist_id").unwrap().parse().unwrap();
                    let name = if id == 81 { "B" } else { "C" };
                    let tids = [id * 10 + 1, id * 10 + 2];
                    let top: Vec<serde_json::Value> = tids
                        .iter()
                        .map(|tid| {
                            serde_json::json!({
                                "id": tid, "title": format!("T{tid}"), "duration": 100,
                                "rights": {"streamable": true},
                                "artist": {"name": {"display": name}}
                            })
                        })
                        .collect();
                    Json(serde_json::json!({"top_tracks": top}))
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        let mut seed = mk_seed("artist");
        seed.qobuz_artist_id = 42;
        seed.artist_name = "A".into();

        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 10).await;
        assert_eq!(cands.len(), 4);
        assert!(
            cands
                .iter()
                .all(|cd| cd.source == CandidateSource::QobuzSimilar)
        );

        let by_id: HashMap<&str, f32> = cands
            .iter()
            .map(|cd| (cd.track.id.as_str(), cd.score))
            .collect();
        let base_w = source_base_weight(CandidateSource::QobuzSimilar);
        assert_close(by_id["qobuz:811"], base_w);
        assert_close(by_id["qobuz:812"], base_w - 0.02);
        assert_close(by_id["qobuz:821"], base_w - 0.03);
        assert_close(by_id["qobuz:822"], base_w - 0.05);

        srv.abort();
    }

    #[tokio::test]
    async fn source_timeout_yields_empty_candidates() {
        let app = Router::new().route(
            "/radio/artist",
            get(|| async {
                tokio::time::sleep(QOBUZ_SOURCE_TIMEOUT + Duration::from_secs(10)).await;
                Json(serde_json::json!({"tracks": {"items": []}}))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        let mut seed = mk_seed("artist");
        seed.qobuz_artist_id = 42;

        // The 4s source timeout must fire before the stalled handler responds.
        let start = std::time::Instant::now();
        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 10).await;
        assert!(cands.is_empty());
        assert!(start.elapsed() < QOBUZ_SOURCE_TIMEOUT + Duration::from_secs(5));

        srv.abort();
    }

    #[tokio::test]
    async fn unresolved_seeds_yield_no_candidates_without_http() {
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().fallback(move || {
            let hits = Arc::clone(&hits_c);
            async move {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::http::StatusCode::INTERNAL_SERVER_ERROR
            }
        });
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        // Artist with no id hint and no resolvable name.
        let artist = mk_seed("artist");
        assert!(
            candidates_from_qobuz(&artist, &catalog, &c, &[], 10)
                .await
                .is_empty()
        );
        // Album with neither a Qobuz id nor seed tracks to resolve from.
        let album = mk_seed("album");
        assert!(
            candidates_from_qobuz(&album, &catalog, &c, &[], 10)
                .await
                .is_empty()
        );
        // Track without a seed track.
        let track = mk_seed("track");
        assert!(
            candidates_from_qobuz(&track, &catalog, &c, &[], 10)
                .await
                .is_empty()
        );
        // Unknown seed kind.
        let other = mk_seed("playlist");
        assert!(
            candidates_from_qobuz(&other, &catalog, &c, &[], 10)
                .await
                .is_empty()
        );
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);

        srv.abort();
    }

    #[tokio::test]
    async fn similar_source_errors_and_detail_misses_are_skipped() {
        let app = Router::new()
            .route(
                "/radio/album",
                get(|| async { Json(serde_json::json!({"tracks": {"items": []}})) }),
            )
            .route(
                "/radio/artist",
                get(|| async { Json(serde_json::json!({"tracks": {"items": []}})) }),
            )
            .route(
                "/album/suggest",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("album_id").map(String::as_str) {
                        Some("qa1") => Json(serde_json::json!({"albums": {"items": [
                            {"id": "s1", "title": "Gone"},
                            {"id": "s2", "title": "Alive"}
                        ]}}))
                        .into_response(),
                        _ => (axum::http::StatusCode::NOT_FOUND, "gone").into_response(),
                    }
                }),
            )
            .route(
                "/album/get",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("album_id").map(String::as_str) {
                        Some("s2") => Json(serde_json::json!({
                            "id": "s2", "title": "Alive",
                            "tracks": {"items": [{"id": 221, "title": "T221", "duration": 60}]}
                        }))
                        .into_response(),
                        _ => (axum::http::StatusCode::NOT_FOUND, "gone").into_response(),
                    }
                }),
            )
            .route(
                "/artist/getSimilarArtists",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("artist_id").map(String::as_str) {
                        Some("42") => Json(serde_json::json!({"artists": {"items": [
                            {"id": 81, "name": "Gone"},
                            {"id": 82, "name": "Alive"}
                        ]}}))
                        .into_response(),
                        _ => (axum::http::StatusCode::NOT_FOUND, "gone").into_response(),
                    }
                }),
            )
            .route(
                "/artist/get",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("artist_id").map(String::as_str) {
                        Some("82") => {
                            Json(serde_json::json!({"id": 82, "name": "Alive"})).into_response()
                        }
                        _ => (axum::http::StatusCode::NOT_FOUND, "gone").into_response(),
                    }
                }),
            )
            .route(
                "/artist/page",
                get(|| async {
                    Json(serde_json::json!({"top_tracks": [{
                        "id": 821, "title": "T821", "duration": 100,
                        "rights": {"streamable": true},
                        "artist": {"name": {"display": "Alive"}}
                    }]}))
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        // Similar album s1's detail fetch 404s and is dropped; s2 survives.
        let mut seed = mk_seed("album");
        seed.qobuz_album_id = "qa1".into();
        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 10).await;
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].track.id, "qobuz:221");

        // similar_albums itself failing yields no candidates.
        let mut seed = mk_seed("album");
        seed.qobuz_album_id = "qa2".into();
        assert!(
            candidates_from_qobuz(&seed, &catalog, &c, &[], 10)
                .await
                .is_empty()
        );

        // Similar artist 81's detail fetch 404s and is dropped; 82 survives.
        let mut seed = mk_seed("artist");
        seed.qobuz_artist_id = 42;
        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 10).await;
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].track.id, "qobuz:821");

        // similar_artists itself failing yields no candidates.
        let mut seed = mk_seed("artist");
        seed.qobuz_artist_id = 43;
        assert!(
            candidates_from_qobuz(&seed, &catalog, &c, &[], 10)
                .await
                .is_empty()
        );

        srv.abort();
    }

    #[tokio::test]
    async fn local_seed_track_resolves_via_rec_qobuz_map_cache() {
        let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_c = Arc::clone(&bodies);
        let app = Router::new()
            .route(
                "/radio/track",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("track_id").map(String::as_str), Some("11"));
                    Json(serde_json::json!({"tracks": {"items": [radio_track_json(101, "Radio")]}}))
                }),
            )
            .route(
                "/dynamic/suggest",
                post(move |Json(body): Json<serde_json::Value>| {
                    let bodies = Arc::clone(&bodies_c);
                    async move {
                        bodies.lock().unwrap().push(body);
                        Json(serde_json::json!({"tracks": {"items": [
                            {"id": 102, "title": "Suggested", "duration": 100}
                        ]}}))
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        // Warm the SQLite seed-track cache for a purely local track.
        let cached = DynamicSuggestSeed {
            track_id: 11,
            artist_id: 20,
            genre_id: 30,
            label_id: 40,
        };
        catalog
            .put_rec_qobuz_map(
                "seed_track",
                "local:1",
                "11",
                &serde_json::to_string(&cached).unwrap(),
                true,
            )
            .unwrap();
        let local = Track {
            id: "local:1".into(),
            title: "Local Song".into(),
            artist: "A".into(),
            ..Default::default()
        };
        let mut seed = mk_seed("track");
        seed.seed_track = Some(local.clone());
        seed.seed_tracks = vec![local];

        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 10).await;
        let ids: Vec<&str> = cands.iter().map(|cd| cd.track.id.as_str()).collect();
        assert_eq!(ids, ["qobuz:101", "qobuz:102"]);
        // The dynamic-suggest seed came from the cache, not the track fields.
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["track_to_analyse"][0]["track_id"], 11);

        srv.abort();
    }

    #[tokio::test]
    async fn album_seed_resolves_qobuz_id_from_catalog_album() {
        let app = Router::new().route(
            "/radio/album",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("album_id").map(String::as_str), Some("qa9"));
                Json(serde_json::json!({"tracks": {"items": [
                    radio_track_json(301, "One"),
                    radio_track_json(302, "Two")
                ]}}))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = Catalog::new_in_memory(vec![]);

        let alb = crate::library::Album {
            id: "localalb".into(),
            source: crate::library::SOURCE_LOCAL.into(),
            source_type: crate::library::SOURCE_TYPE_LOCAL.into(),
            provider: crate::library::SOURCE_LOCAL.into(),
            title: "Local Album".into(),
            artist: "A".into(),
            available: true,
            ..Default::default()
        };
        let tr = Track {
            id: "local:1".into(),
            album_id: "localalb".into(),
            source: crate::library::SOURCE_LOCAL.into(),
            source_type: crate::library::SOURCE_TYPE_LOCAL.into(),
            provider: crate::library::SOURCE_LOCAL.into(),
            title: "Local Song".into(),
            artist: "A".into(),
            album: "Local Album".into(),
            available: true,
            ..Default::default()
        };
        catalog
            .store()
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();
        catalog
            .put_rec_qobuz_map("seed_album_v2", "localalb", "qa9", "", true)
            .unwrap();

        let mut seed = mk_seed("album");
        seed.seed_tracks = vec![tr];

        // 2 radio tracks >= limit/2 -> no fallback fan-out.
        let cands = candidates_from_qobuz(&seed, &catalog, &c, &[], 4).await;
        let ids: Vec<&str> = cands.iter().map(|cd| cd.track.id.as_str()).collect();
        assert_eq!(ids, ["qobuz:301", "qobuz:302"]);

        srv.abort();
    }
}
