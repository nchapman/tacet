//! Lazy Qobuz seed resolution + SQLite `rec_qobuz_map` cache for Similar views and Radio.
//!
//! Caches confirmed hits (30d TTL) and confirmed misses (7d TTL) in `rec_qobuz_map` so local
//! album/artist/track seeds never repeat Qobuz lookups across page visits; transient errors
//! are never negative-cached.

use std::time::Duration;

use chrono::Utc;

use crate::library::{Album, Catalog, Track, normalize_isrc};
use crate::qobuz::client::strip_bracketed_suffix;
use crate::qobuz::{Client as QobuzClient, DynamicSuggestSeed, QobuzError};

use super::fusion::norm_key;

const POSITIVE_TTL_SECS: i64 = 30 * 24 * 3600;
const NEGATIVE_TTL_SECS: i64 = 7 * 24 * 3600;
const PER_CALL_TIMEOUT: Duration = Duration::from_secs(2);
const SEED_ALBUM_MAP_KIND: &str = "seed_album_v2";

fn cache_valid(found: bool, updated_at: i64, now: i64) -> bool {
    let ttl = if found {
        POSITIVE_TTL_SECS
    } else {
        NEGATIVE_TTL_SECS
    };
    now.saturating_sub(updated_at) < ttl
}

/// Resolves a local album to its Qobuz album ID, sharing `qobuz.match_album_id`'s
/// matcher and `amatch2` cache (0 HTTP calls when warm in either `rec_qobuz_map` or `AppCache`).
pub async fn resolve_cached_qobuz_album_id(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    alb: &Album,
) -> String {
    if let Some(raw) = alb.id.strip_prefix("qobuz:") {
        return raw.trim().to_string();
    }
    for v in &alb.versions {
        if let Some(raw) = v.id.strip_prefix("qobuz:") {
            return raw.trim().to_string();
        }
    }
    let now = Utc::now().timestamp();
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map(SEED_ALBUM_MAP_KIND, &alb.id)
        && cache_valid(entry.found, entry.updated_at, now)
    {
        return if entry.found {
            entry.qobuz_id
        } else {
            String::new()
        };
    }
    if qobuz.is_rate_limited() {
        return String::new();
    }
    match tokio::time::timeout(
        PER_CALL_TIMEOUT,
        qobuz.match_album_id(&alb.artist, &alb.title),
    )
    .await
    {
        Ok(Ok(qid)) => {
            let _ =
                catalog.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, &alb.id, &qid, "", !qid.is_empty());
            qid
        }
        Ok(Err(QobuzError::NotFound)) => {
            let _ = catalog.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, &alb.id, "", "", false);
            String::new()
        }
        // Transient timeout / HTTP / auth error: do not negative-cache.
        Ok(Err(_)) | Err(_) => String::new(),
    }
}

/// Resolves an artist name to its Qobuz artist ID, checking Qobuz's `aname` cache and
/// `rec_qobuz_map` before issuing a search (0 HTTP calls warm).
pub async fn resolve_cached_qobuz_artist_id(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    name: &str,
    hint: Option<i64>,
) -> Option<i64> {
    if let Some(id) = hint
        && id > 0
    {
        return Some(id);
    }
    if let Some(id) = qobuz.cached_artist_id(name) {
        return Some(id);
    }
    let target = norm_key(name);
    if target.is_empty() {
        return None;
    }
    let now = Utc::now().timestamp();
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("seed_artist", &target)
        && cache_valid(entry.found, entry.updated_at, now)
    {
        return if entry.found {
            entry.qobuz_id.parse::<i64>().ok().filter(|&n| n > 0)
        } else {
            None
        };
    }
    if qobuz.is_rate_limited() {
        return None;
    }
    let Ok(Ok(sr)) = tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(name, 5, 0)).await else {
        return None;
    };
    let found = sr
        .artists
        .into_iter()
        .find(|a| norm_key(&a.name) == target)
        .map(|a| a.id);
    match found {
        Some(id) => {
            let _ = catalog.put_rec_qobuz_map("seed_artist", &target, &id.to_string(), "", true);
            Some(id)
        }
        None => {
            let _ = catalog.put_rec_qobuz_map("seed_artist", &target, "", "", false);
            None
        }
    }
}

fn match_qobuz_seed_track(
    tracks: Vec<Track>,
    isrc: &str,
    ta: &str,
    tt_exact: &str,
    tt_base: &str,
) -> Option<DynamicSuggestSeed> {
    tracks
        .into_iter()
        .find(|t| {
            t.qobuz_track_id > 0
                && ((!isrc.is_empty() && normalize_isrc(&t.isrc) == isrc)
                    || (!ta.is_empty()
                        && norm_key(&t.artist) == ta
                        && (norm_key(&t.title) == tt_exact
                            || norm_key(strip_bracketed_suffix(&t.title)) == tt_base)))
        })
        .map(|t| DynamicSuggestSeed {
            track_id: t.qobuz_track_id,
            artist_id: t.qobuz_artist_id,
            genre_id: t.qobuz_genre_id,
            label_id: t.qobuz_label_id,
        })
}

/// Resolves a track to its Qobuz track/artist/genre/label IDs using `rec_qobuz_map` first
/// (0 HTTP calls warm), falling back to a single Qobuz search (ISRC first, else artist + title).
pub async fn resolve_cached_qobuz_track(
    catalog: &Catalog,
    qobuz: &QobuzClient,
    track: &Track,
) -> Option<DynamicSuggestSeed> {
    let direct_id = if track.qobuz_track_id > 0 {
        track.qobuz_track_id
    } else {
        track
            .id
            .strip_prefix("qobuz:")
            .and_then(|raw| raw.parse::<i64>().ok())
            .filter(|&id| id > 0)
            .unwrap_or(0)
    };
    if direct_id > 0 {
        return Some(DynamicSuggestSeed {
            track_id: direct_id,
            artist_id: track.qobuz_artist_id,
            genre_id: track.qobuz_genre_id,
            label_id: track.qobuz_label_id,
        });
    }

    let now = Utc::now().timestamp();
    if let Ok(Some(entry)) = catalog.get_rec_qobuz_map("seed_track", &track.id)
        && cache_valid(entry.found, entry.updated_at, now)
    {
        if !entry.found {
            return None;
        }
        if let Ok(seed) = serde_json::from_str::<DynamicSuggestSeed>(&entry.payload_json)
            && seed.track_id > 0
        {
            return Some(seed);
        }
        if let Ok(tid) = entry.qobuz_id.parse::<i64>()
            && tid > 0
        {
            return Some(DynamicSuggestSeed {
                track_id: tid,
                artist_id: 0,
                genre_id: 0,
                label_id: 0,
            });
        }
        return None;
    }

    if qobuz.is_rate_limited() {
        return None;
    }
    let isrc = normalize_isrc(&track.isrc);
    let ta = norm_key(&track.artist);
    let clean_title = strip_bracketed_suffix(&track.title);
    let tt_exact = norm_key(&track.title);
    let tt_base = norm_key(clean_title);

    let mut matched: Option<DynamicSuggestSeed> = None;
    let mut searched = false;
    let mut any_transient_err = false;

    // 1. Try exact ISRC first when present.
    if !isrc.is_empty() {
        searched = true;
        match tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&isrc, 5, 0)).await {
            Ok(Ok(sr)) => {
                matched = match_qobuz_seed_track(sr.tracks, &isrc, &ta, &tt_exact, &tt_base);
            }
            Ok(Err(_)) | Err(_) => {
                any_transient_err = true;
            }
        }
    }

    // 2. Fall back to `artist + clean title` when the local file's ISRC (e.g. a Greatest Hits
    // compilation CD) isn't indexed on Qobuz under that exact ISRC.
    if matched.is_none() && !ta.is_empty() && !tt_base.is_empty() {
        searched = true;
        let query = format!("{} {}", track.artist.trim(), clean_title);
        match tokio::time::timeout(PER_CALL_TIMEOUT, qobuz.search(&query, 5, 0)).await {
            Ok(Ok(sr)) => {
                matched = match_qobuz_seed_track(sr.tracks, &isrc, &ta, &tt_exact, &tt_base);
            }
            Ok(Err(_)) | Err(_) => {
                any_transient_err = true;
            }
        }
    }

    if !searched {
        return None;
    }

    match matched {
        Some(seed) => {
            let json = serde_json::to_string(&seed).unwrap_or_default();
            let _ = catalog.put_rec_qobuz_map(
                "seed_track",
                &track.id,
                &seed.track_id.to_string(),
                &json,
                true,
            );
            Some(seed)
        }
        None => {
            if !any_transient_err {
                let _ = catalog.put_rec_qobuz_map("seed_track", &track.id, "", "", false);
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qobuz::Config;
    use axum::{Router, extract::Query, http::StatusCode, response::IntoResponse, routing::get};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // ------------------------------------------------------------------
    // cache_valid (pure TTL logic)
    // ------------------------------------------------------------------

    #[test]
    fn cache_valid_positive_hit_lives_30_days() {
        let now = 1_000_000_000;
        assert!(cache_valid(true, now - 29 * 24 * 3600, now));
        assert!(!cache_valid(true, now - 30 * 24 * 3600, now));
    }

    #[test]
    fn cache_valid_negative_hit_lives_7_days() {
        let now = 1_000_000_000;
        assert!(cache_valid(false, now - 6 * 24 * 3600, now));
        assert!(!cache_valid(false, now - 7 * 24 * 3600, now));
    }

    #[test]
    fn cache_valid_future_timestamp_is_fresh() {
        let now = 1_000_000_000;
        assert!(cache_valid(true, now + 500, now));
        assert!(cache_valid(false, now + 500, now));
    }

    // ------------------------------------------------------------------
    // match_qobuz_seed_track (pure matcher)
    // ------------------------------------------------------------------

    fn qtrack(id: i64, artist: &str, title: &str, isrc: &str) -> Track {
        Track {
            qobuz_track_id: id,
            qobuz_artist_id: 100 + id,
            qobuz_genre_id: 200 + id,
            qobuz_label_id: 300 + id,
            artist: artist.into(),
            title: title.into(),
            isrc: isrc.into(),
            ..Default::default()
        }
    }

    #[test]
    fn seed_track_matches_by_normalized_isrc() {
        let tracks = vec![qtrack(9, "Someone", "Other Title", "us-aa1-12-34567")];
        let seed = match_qobuz_seed_track(tracks, "USAA11234567", "", "", "").unwrap();
        assert_eq!(seed.track_id, 9);
        assert_eq!(seed.artist_id, 109);
        assert_eq!(seed.genre_id, 209);
        assert_eq!(seed.label_id, 309);
    }

    #[test]
    fn seed_track_matches_by_artist_and_exact_title() {
        let tracks = vec![qtrack(5, "Artist A", "Song A", "")];
        let seed = match_qobuz_seed_track(tracks, "", "artista", "songa", "songa").unwrap();
        assert_eq!(seed.track_id, 5);
    }

    #[test]
    fn seed_track_matches_bracket_stripped_title() {
        let tracks = vec![qtrack(6, "Artist A", "Song A (Remastered)", "")];
        let seed =
            match_qobuz_seed_track(tracks, "", "artista", "songaremastered", "songa").unwrap();
        assert_eq!(seed.track_id, 6);
    }

    #[test]
    fn seed_track_ignores_rows_without_qobuz_id() {
        let tracks = vec![qtrack(0, "Artist A", "Song A", "USAA11234567")];
        assert!(
            match_qobuz_seed_track(tracks, "USAA11234567", "artista", "songa", "songa").is_none()
        );
    }

    #[test]
    fn seed_track_no_match_returns_none() {
        let tracks = vec![qtrack(7, "Other Artist", "Other Song", "ZZZZ11234567")];
        assert!(
            match_qobuz_seed_track(tracks, "USAA11234567", "artista", "songa", "songa").is_none()
        );
        assert!(
            match_qobuz_seed_track(vec![], "USAA11234567", "artista", "songa", "songa").is_none()
        );
    }

    // ------------------------------------------------------------------
    // Mock Qobuz boundary helpers
    // ------------------------------------------------------------------

    async fn spawn_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), handle)
    }

    fn mock_client(base_url: &str) -> Arc<QobuzClient> {
        QobuzClient::new(Config {
            base_url: base_url.into(),
            app_id: "100".into(),
            app_secret: "sec".into(),
            auth_token: "tok".into(),
            ..Default::default()
        })
    }

    fn empty_artist_search() -> Router {
        Router::new().route(
            "/artist/search",
            get(|| async { axum::Json(serde_json::json!({"artists": {"items": []}})) }),
        )
    }

    fn local_album(id: &str, artist: &str, title: &str) -> Album {
        Album {
            id: id.into(),
            artist: artist.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    // ------------------------------------------------------------------
    // resolve_cached_qobuz_album_id
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn album_id_qobuz_prefix_returns_directly_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let alb = local_album("qobuz:abc123", "Artist A", "Album A");
        assert_eq!(
            resolve_cached_qobuz_album_id(&cat, &q, &alb).await,
            "abc123"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_from_qobuz_version_returns_directly() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let mut alb = local_album("local:1", "Artist A", "Album A");
        alb.versions.push(crate::library::AlbumVersion {
            id: "qobuz:ver9".into(),
            ..Default::default()
        });
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "ver9");
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_warm_positive_cache_skips_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = empty_artist_search().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1", "cached7", "", true)
            .unwrap();
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(
            resolve_cached_qobuz_album_id(&cat, &q, &alb).await,
            "cached7"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_warm_negative_cache_returns_empty_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = empty_artist_search().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1", "", "", false)
            .unwrap();
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    fn album_search_router(albums: serde_json::Value, hits: Arc<AtomicUsize>) -> Router {
        empty_artist_search().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&hits);
                let albums = albums.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({"albums": {"items": albums}}))
                }
            }),
        )
    }

    #[tokio::test]
    async fn album_id_search_match_is_positive_cached() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = album_search_router(
            serde_json::json!([{"id": "alb9", "title": "Album A", "artist": {"id": 5, "name": "Artist A"}}]),
            Arc::clone(&hits),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "alb9");
        let entry = cat
            .get_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1")
            .unwrap()
            .expect("cached");
        assert!(entry.found);
        assert_eq!(entry.qobuz_id, "alb9");
        // Second call is served from rec_qobuz_map with no extra HTTP.
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "alb9");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_not_found_is_negative_cached() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = album_search_router(serde_json::json!([]), Arc::clone(&hits));
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "");
        let entry = cat
            .get_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1")
            .unwrap()
            .expect("negative cached");
        assert!(!entry.found);
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_transient_error_is_not_negative_cached() {
        let app = empty_artist_search().route(
            "/catalog/search",
            get(|| async { (StatusCode::BAD_REQUEST, "boom").into_response() }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "");
        assert!(
            cat.get_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1")
                .unwrap()
                .is_none()
        );
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_rate_limited_returns_empty_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "5")],
                        "slow down",
                    )
                        .into_response()
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        // Prime the client cooldown with a direct 429 (retry-after 60s > 5s => no retry sleep).
        assert!(matches!(
            q.search("warmup", 5, 0).await,
            Err(QobuzError::RateLimited)
        ));
        assert!(q.is_rate_limited());
        // Retry-after 5s is below wait_for_cooldown's 15s abort threshold, so without the
        // is_rate_limited guard the resolver would sleep and issue a request. Reset the counter
        // after warmup: 0 hits proves the guard short-circuits before HTTP.
        hits.store(0, Ordering::SeqCst);
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "");
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(
            cat.get_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1")
                .unwrap()
                .is_none()
        );
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_expired_positive_cache_requeries_qobuz() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("library.sqlite");
        let cat = Catalog::open(db_path.to_str().unwrap(), vec![]).unwrap();
        cat.put_rec_qobuz_map(SEED_ALBUM_MAP_KIND, "local:1", "stale", "", true)
            .unwrap();
        // Age the entry past the 30-day positive TTL via a second SQLite connection.
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE rec_qobuz_map SET updated_at = ?1",
                [Utc::now().timestamp() - 31 * 24 * 3600],
            )
            .unwrap();
        }
        let hits = Arc::new(AtomicUsize::new(0));
        let app = album_search_router(
            serde_json::json!([{"id": "fresh1", "title": "Album A", "artist": {"id": 5, "name": "Artist A"}}]),
            Arc::clone(&hits),
        );
        let (base, srv) = spawn_mock(app).await;
        let q = mock_client(&base);
        let alb = local_album("local:1", "Artist A", "Album A");
        assert_eq!(
            resolve_cached_qobuz_album_id(&cat, &q, &alb).await,
            "fresh1"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    // ------------------------------------------------------------------
    // resolve_cached_qobuz_artist_id
    // ------------------------------------------------------------------

    fn artist_search_router(artists: serde_json::Value, hits: Arc<AtomicUsize>) -> Router {
        Router::new().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&hits);
                let artists = artists.clone();
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({"artists": {"items": artists}}))
                }
            }),
        )
    }

    #[tokio::test]
    async fn artist_id_positive_hint_wins_without_http() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", Some(42)).await,
            Some(42)
        );
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_empty_name_returns_none() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "   ", Some(0)).await,
            None
        );
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_warm_rec_map_hit_skips_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = artist_search_router(serde_json::json!([]), Arc::clone(&hits));
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map("seed_artist", "artista", "9", "", true)
            .unwrap();
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            Some(9)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_warm_negative_rec_map_returns_none_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = artist_search_router(serde_json::json!([]), Arc::clone(&hits));
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map("seed_artist", "artista", "", "", false)
            .unwrap();
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            None
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_corrupt_cached_id_returns_none() {
        let hits = Arc::new(AtomicUsize::new(0));
        let (base, srv) =
            spawn_mock(artist_search_router(serde_json::json!([]), hits.clone())).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map("seed_artist", "artista", "not-a-number", "", true)
            .unwrap();
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            None
        );
        // Corrupt positive entry must short-circuit, not fall through to a search.
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_search_match_caches_and_hits_aname_cache() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = artist_search_router(
            serde_json::json!([{"id": 7, "name": "Artist A"}]),
            Arc::clone(&hits),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            Some(7)
        );
        assert!(
            cat.get_rec_qobuz_map("seed_artist", "artista")
                .unwrap()
                .is_some_and(|e| e.found)
        );
        // A fresh catalog still resolves via the client's `aname` cache with 0 extra HTTP.
        let cat2 = Catalog::new_in_memory(vec![]);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat2, &q, "Artist A", None).await,
            Some(7)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_name_mismatch_is_negative_cached() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = artist_search_router(
            serde_json::json!([{"id": 7, "name": "Totally Different"}]),
            Arc::clone(&hits),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            None
        );
        assert!(
            cat.get_rec_qobuz_map("seed_artist", "artista")
                .unwrap()
                .is_some_and(|e| !e.found)
        );
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            None
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_rate_limited_returns_none() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "5")],
                        "slow down",
                    )
                        .into_response()
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert!(matches!(
            q.search("warmup", 5, 0).await,
            Err(QobuzError::RateLimited)
        ));
        hits.store(0, Ordering::SeqCst);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            None
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    // ------------------------------------------------------------------
    // resolve_cached_qobuz_track
    // ------------------------------------------------------------------

    fn local_track(id: &str, artist: &str, title: &str, isrc: &str) -> Track {
        Track {
            id: id.into(),
            artist: artist.into(),
            title: title.into(),
            isrc: isrc.into(),
            ..Default::default()
        }
    }

    fn search_track_json(id: i64, title: &str, isrc: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "title": title,
            "isrc": isrc,
            "performer": {"id": 5, "name": "Artist A"},
            "album": {
                "id": "alb1",
                "title": "Album A",
                "artist": {"id": 5, "name": "Artist A"},
                "genre": {"id": 3, "name": "Jazz"},
                "label": {"id": 4, "name": "Label X"}
            }
        })
    }

    #[tokio::test]
    async fn track_direct_qobuz_id_returns_full_seed_without_http() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let mut tr = local_track("local:1", "Artist A", "Song A", "");
        tr.qobuz_track_id = 11;
        tr.qobuz_artist_id = 22;
        tr.qobuz_genre_id = 33;
        tr.qobuz_label_id = 44;
        let seed = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(seed.track_id, 11);
        assert_eq!(seed.artist_id, 22);
        assert_eq!(seed.genre_id, 33);
        assert_eq!(seed.label_id, 44);
        srv.abort();
    }

    #[tokio::test]
    async fn track_qobuz_prefix_id_is_parsed() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("qobuz:55", "Artist A", "Song A", "");
        let seed = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(seed.track_id, 55);
        srv.abort();
    }

    #[tokio::test]
    async fn track_warm_payload_json_returns_full_seed() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let payload =
            serde_json::json!({"track_id": 77, "artist_id": 1, "genre_id": 2, "label_id": 3});
        cat.put_rec_qobuz_map("seed_track", "local:1", "77", &payload.to_string(), true)
            .unwrap();
        let tr = local_track("local:1", "Artist A", "Song A", "");
        let seed = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(seed.track_id, 77);
        assert_eq!(seed.artist_id, 1);
        assert_eq!(seed.genre_id, 2);
        assert_eq!(seed.label_id, 3);
        srv.abort();
    }

    #[tokio::test]
    async fn track_warm_legacy_id_only_returns_zero_extras() {
        let (base, srv) = spawn_mock(empty_artist_search()).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map("seed_track", "local:1", "88", "", true)
            .unwrap();
        let tr = local_track("local:1", "Artist A", "Song A", "");
        let seed = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(seed.track_id, 88);
        assert_eq!(seed.artist_id, 0);
        assert_eq!(seed.genre_id, 0);
        assert_eq!(seed.label_id, 0);
        srv.abort();
    }

    #[tokio::test]
    async fn track_warm_negative_cache_returns_none() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = artist_search_router(serde_json::json!([]), Arc::clone(&hits));
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        cat.put_rec_qobuz_map("seed_track", "local:1", "", "", false)
            .unwrap();
        let tr = local_track("local:1", "Artist A", "Song A", "USAA11234567");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn track_isrc_search_match_caches_full_seed() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    let items = if params.get("query").map(String::as_str) == Some("USAA11234567") {
                        vec![search_track_json(91, "Song A", "USAA11234567")]
                    } else {
                        vec![]
                    };
                    axum::Json(serde_json::json!({"tracks": {"items": items}}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("local:1", "Artist A", "Song A", "USAA11234567");
        let seed = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(seed.track_id, 91);
        assert_eq!(seed.artist_id, 5);
        assert_eq!(seed.genre_id, 3);
        assert_eq!(seed.label_id, 4);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // Warm second call: no extra HTTP.
        let again = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(again.track_id, 91);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn track_falls_back_to_artist_title_when_isrc_misses() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    let query = params.get("query").cloned().unwrap_or_default();
                    let items = if query == "Artist A Song A" {
                        vec![search_track_json(92, "Song A (Remastered)", "OTHER1234567")]
                    } else {
                        vec![]
                    };
                    axum::Json(serde_json::json!({"tracks": {"items": items}}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("local:1", "Artist A", "Song A", "USAA11234567");
        let seed = resolve_cached_qobuz_track(&cat, &q, &tr).await.unwrap();
        assert_eq!(seed.track_id, 92);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn track_no_match_is_negative_cached() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({"tracks": {"items": []}}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("local:1", "Artist A", "Song A", "");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert!(
            cat.get_rec_qobuz_map("seed_track", "local:1")
                .unwrap()
                .is_some_and(|e| !e.found)
        );
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn track_transient_error_is_not_negative_cached() {
        let app = Router::new().route(
            "/catalog/search",
            get(|| async { (StatusCode::BAD_REQUEST, "boom").into_response() }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("local:1", "Artist A", "Song A", "");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert!(
            cat.get_rec_qobuz_map("seed_track", "local:1")
                .unwrap()
                .is_none()
        );
        srv.abort();
    }

    #[tokio::test]
    async fn track_without_isrc_artist_or_title_skips_search() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = artist_search_router(serde_json::json!([]), Arc::clone(&hits));
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("local:1", "", "", "");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert!(
            cat.get_rec_qobuz_map("seed_track", "local:1")
                .unwrap()
                .is_none()
        );
        srv.abort();
    }

    #[tokio::test]
    async fn track_rate_limited_returns_none() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move || {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "5")],
                        "slow down",
                    )
                        .into_response()
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert!(matches!(
            q.search("warmup", 5, 0).await,
            Err(QobuzError::RateLimited)
        ));
        hits.store(0, Ordering::SeqCst);
        let tr = local_track("local:1", "Artist A", "Song A", "USAA11234567");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn album_id_local_versions_fall_through_to_search() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = album_search_router(
            serde_json::json!([{"id": "alb5", "title": "Album A", "artist": {"id": 5, "name": "Artist A"}}]),
            Arc::clone(&hits),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let mut alb = local_album("local:1", "Artist A", "Album A");
        // A local-only version must not short-circuit; resolution proceeds to search.
        alb.versions.push(crate::library::AlbumVersion {
            id: "local:v2".into(),
            ..Default::default()
        });
        assert_eq!(resolve_cached_qobuz_album_id(&cat, &q, &alb).await, "alb5");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn artist_id_transient_search_error_returns_none_without_cache() {
        let app = Router::new().route(
            "/catalog/search",
            get(|| async { (StatusCode::BAD_REQUEST, "boom").into_response() }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        assert_eq!(
            resolve_cached_qobuz_artist_id(&cat, &q, "Artist A", None).await,
            None
        );
        assert!(
            cat.get_rec_qobuz_map("seed_artist", "artista")
                .unwrap()
                .is_none()
        );
        srv.abort();
    }

    #[tokio::test]
    async fn track_warm_positive_with_corrupt_payload_and_id_returns_none() {
        let hits = Arc::new(AtomicUsize::new(0));
        let (base, srv) =
            spawn_mock(artist_search_router(serde_json::json!([]), hits.clone())).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        // found = true, but neither the JSON payload nor the raw id parses to a usable seed.
        cat.put_rec_qobuz_map("seed_track", "local:1", "not-a-number", "{invalid", true)
            .unwrap();
        let tr = local_track("local:1", "Artist A", "Song A", "");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn track_isrc_search_transient_error_is_not_negative_cached() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let h = Arc::clone(&h);
                async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    if params.get("query").map(String::as_str) == Some("USAA11234567") {
                        // ISRC lookup hits a transient error.
                        (StatusCode::BAD_REQUEST, "boom").into_response()
                    } else {
                        axum::Json(serde_json::json!({"tracks": {"items": []}})).into_response()
                    }
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let cat = Catalog::new_in_memory(vec![]);
        let q = mock_client(&base);
        let tr = local_track("local:1", "Artist A", "Song A", "USAA11234567");
        assert!(resolve_cached_qobuz_track(&cat, &q, &tr).await.is_none());
        // A transient ISRC error must not produce a negative cache entry.
        assert!(
            cat.get_rec_qobuz_map("seed_track", "local:1")
                .unwrap()
                .is_none()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }
}
