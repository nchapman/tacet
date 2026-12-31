use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::library::{Album, LibraryError, RemoteCollection, RemoteSource, SOURCE_QOBUZ, Track};

use super::Client;
use crate::qobuz::types::{AlbumLookup, QAlbum, QTrack, QobuzError, Result, norm_match_key};

impl Client {
    pub fn as_remote_source(self: &Arc<Self>) -> Arc<dyn RemoteSource> {
        Arc::new(RemoteSourceAdapter {
            client: Arc::clone(self),
        })
    }

    pub async fn sync_favorites(&self) -> Result<RemoteCollection> {
        let generation = self.auth_gen();
        self.require_auth()?;
        const PAGE_SIZE: i32 = 500;

        #[derive(Deserialize)]
        struct AlbumsWrap {
            #[serde(default)]
            total: i32,
            items: Vec<QAlbum>,
        }
        #[derive(Deserialize)]
        struct TracksWrap {
            #[serde(default)]
            total: i32,
            items: Vec<QTrack>,
        }
        #[derive(Deserialize)]
        struct FavResp {
            #[serde(default)]
            albums: Option<AlbumsWrap>,
            #[serde(default)]
            tracks: Option<TracksWrap>,
        }

        let mut fav_albums: Vec<QAlbum> = Vec::new();
        const MAX_FAVORITE_PAGES: usize = 1_000;
        // Never replace the whole provider with an incomplete page sequence.
        fn page_complete(count: i32, received: i32, total: i32) -> Result<bool> {
            if (total > 0 && received == total) || (total == 0 && count < PAGE_SIZE) {
                return Ok(true);
            }
            if count < PAGE_SIZE || received >= PAGE_SIZE * MAX_FAVORITE_PAGES as i32 {
                return Err(QobuzError::Other("incomplete favorites response".into()));
            }
            Ok(false)
        }

        let mut offset = 0;
        for _ in 0..MAX_FAVORITE_PAGES {
            let lim_s = PAGE_SIZE.to_string();
            let off_s = offset.to_string();
            let resp: FavResp = self
                .get_json(
                    "/favorite/getUserFavorites",
                    &[("type", "albums"), ("limit", &lim_s), ("offset", &off_s)],
                    true,
                )
                .await?;
            if generation != self.auth_gen() {
                return Err(QobuzError::Unauthenticated);
            }
            let wrap = resp
                .albums
                .ok_or_else(|| QobuzError::Other("missing favorite albums".into()))?;
            let count = wrap.items.len() as i32;
            fav_albums.extend(wrap.items);
            if page_complete(count, fav_albums.len() as i32, wrap.total)? {
                break;
            }
            offset += PAGE_SIZE;
        }

        let mut fav_tracks: Vec<Track> = Vec::new();
        let mut offset = 0;
        for _ in 0..MAX_FAVORITE_PAGES {
            let lim_s = PAGE_SIZE.to_string();
            let off_s = offset.to_string();
            let resp: FavResp = self
                .get_json(
                    "/favorite/getUserFavorites",
                    &[("type", "tracks"), ("limit", &lim_s), ("offset", &off_s)],
                    true,
                )
                .await?;
            if generation != self.auth_gen() {
                return Err(QobuzError::Unauthenticated);
            }
            let wrap = resp
                .tracks
                .ok_or_else(|| QobuzError::Other("missing favorite tracks".into()))?;
            let count = wrap.items.len() as i32;
            for qt in wrap.items {
                let tr = self.public_track(qt.to_library_track(None));
                fav_tracks.push(tr);
            }
            if page_complete(count, fav_tracks.len() as i32, wrap.total)? {
                break;
            }
            offset += PAGE_SIZE;
        }

        let albums = self.hydrate_favorite_albums(generation, fav_albums).await?;
        self.cache_session_tracks(generation, &fav_tracks)?;

        Ok(RemoteCollection {
            albums,
            tracks: fav_tracks,
        })
    }

    async fn hydrate_favorite_albums(
        &self,
        generation: u64,
        fav_albums: Vec<QAlbum>,
    ) -> Result<Vec<Album>> {
        use futures_util::stream::{self, StreamExt};

        let mut indexed: Vec<(usize, Album)> = Vec::with_capacity(fav_albums.len());
        let mut futs = stream::iter(fav_albums.into_iter().enumerate().map(|(idx, qa)| async move {
            self.check_catalog_generation(generation)?;
            match self.read_album(&qa.id, true).await {
                Ok(full) => Ok((idx, full)),
                Err(QobuzError::NotFound) => {
                    tracing::warn!(album_id = %qa.id, "qobuz favorites sync: album not found; marking unavailable");
                    let mut summary = self.public_album(qa.to_library_album(false));
                    summary.available = false;
                    Ok((idx, summary))
                }
                // A rejected catalog item shouldn't block the rest of the library.
                Err(QobuzError::Api { status: status @ (400 | 403 | 410 | 422), .. }) => {
                    tracing::warn!(album_id = %qa.id, status, "qobuz favorites sync: album rejected; using summary");
                    let mut summary = self.public_album(qa.to_library_album(true));
                    if matches!(status, 403 | 410) {
                        summary.available = false;
                    }
                    Ok((idx, summary))
                }
                // A temporary or unclassified failure does not authorize
                // replacing indexed tracks with an empty album summary.
                Err(e) => {
                    tracing::warn!(album_id = %qa.id, error = %e, "qobuz favorites sync: album detail fetch failed");
                    Err(e)
                }
            }
        }))
        .buffer_unordered(3);

        while let Some(res) = futs.next().await {
            indexed.push(res?);
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        Ok(indexed.into_iter().map(|(_, a)| a).collect())
    }

    pub async fn add_favorite(&self, kind: &str, external_id: &str) -> Result<()> {
        self.mutate_favorite("/favorite/create", kind, external_id)
            .await
    }

    pub async fn remove_favorite(&self, kind: &str, external_id: &str) -> Result<()> {
        self.mutate_favorite("/favorite/delete", kind, external_id)
            .await
    }

    async fn mutate_favorite(&self, endpoint: &str, kind: &str, external_id: &str) -> Result<()> {
        self.require_auth()?;
        let clean = external_id
            .trim()
            .strip_prefix("qobuz:")
            .unwrap_or(external_id.trim());
        if clean.is_empty() {
            return Err(QobuzError::Other(format!(
                "qobuz favorite {kind}: empty id"
            )));
        }
        let field = match kind.trim().to_ascii_lowercase().as_str() {
            "album" => "album_ids",
            "track" => "track_ids",
            other => {
                return Err(QobuzError::Other(format!(
                    "unsupported qobuz favorite kind {other:?}"
                )));
            }
        };
        let _: serde_json::Value = self
            .post_form_json(endpoint, &[(field, clean)], true)
            .await?;
        Ok(())
    }

    pub fn prewarm_library(
        self: &Arc<Self>,
        artist_names: Vec<String>,
        local_albums: Vec<AlbumLookup>,
    ) {
        let generation = self.auth_gen();
        if !self.is_connected() || (artist_names.is_empty() && local_albums.is_empty()) {
            return;
        }
        let cancel = CancellationToken::new();
        {
            let mut guard = self
                .prewarm_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = guard.replace(cancel.clone()) {
                prev.cancel();
            }
        }
        let client = Arc::clone(self);
        tokio::spawn(async move {
            let start = std::time::Instant::now();
            let mut warmed_artists = 0usize;
            let mut warmed_albums = 0usize;
            let stop = || {
                cancel.is_cancelled()
                    || client.check_catalog_generation(generation).is_err()
                    || !client.is_connected()
                    || client.is_rate_limited()
                    || client.req_sem.available_permits() == 0
            };
            let mut seen_a = HashSet::new();
            for name in artist_names.into_iter().take(250) {
                if stop() {
                    return;
                }
                let key = norm_match_key(&name);
                if key.is_empty() || !seen_a.insert(key) {
                    continue;
                }
                if let Some(id) = client.get_cached_artist_name(&name) {
                    if id == 0 {
                        continue;
                    }
                    if client.has_cached_json(
                        "/artist/get",
                        &super::catalog::artist_album_params(&id.to_string()),
                    ) {
                        continue;
                    }
                }
                match super::metadata::prewarm(client.get_artist_by_name(&name, 200)).await {
                    Ok(_) => warmed_artists += 1,
                    Err(QobuzError::RateLimited) => {
                        tracing::info!(
                            "qobuz prewarm: rate limited while warming artists; pausing pass"
                        );
                        return;
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let mut seen_alb = HashSet::new();
            for a in local_albums.into_iter().take(250) {
                if stop() {
                    return;
                }
                let key = format!("{}|{}", norm_match_key(&a.artist), norm_match_key(&a.title));
                if key == "|" || !seen_alb.insert(key) {
                    continue;
                }
                if let Some(alb_id) = client.get_cached_album_match(&a.artist, &a.title) {
                    if alb_id.is_empty() {
                        continue;
                    }
                    if client.has_cached_json(
                        "/album/get",
                        &[("album_id", alb_id.as_str()), ("limit", "500")],
                    ) {
                        continue;
                    }
                }
                match super::metadata::prewarm(client.match_album(&a.artist, &a.title)).await {
                    Ok(_) => warmed_albums += 1,
                    Err(QobuzError::RateLimited) => {
                        tracing::info!(
                            "qobuz prewarm: rate limited while warming albums; pausing pass"
                        );
                        return;
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if warmed_artists > 0 || warmed_albums > 0 {
                tracing::info!(
                    artists = warmed_artists,
                    albums = warmed_albums,
                    elapsed_ms = start.elapsed().as_millis(),
                    "prewarmed Qobuz SQLite cache"
                );
            }
        });
    }
}

struct RemoteSourceAdapter {
    client: Arc<Client>,
}

#[async_trait]
impl RemoteSource for RemoteSourceAdapter {
    fn provider_id(&self) -> &str {
        SOURCE_QOBUZ
    }

    fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    fn auth_gen(&self) -> u64 {
        self.client.auth_gen()
    }

    fn publish_sync(
        &self,
        generation: u64,
        publish: Box<dyn FnOnce() -> crate::library::Result<usize> + '_>,
    ) -> crate::library::Result<usize> {
        let session = self.client.inner.read().unwrap_or_else(|e| e.into_inner());
        if session.auth_token.is_empty()
            || session.app_id.is_empty()
            || generation != self.auth_gen()
        {
            return Err(LibraryError::ProviderOffline(SOURCE_QOBUZ.into()));
        }
        publish()
    }

    async fn sync_collection(&self) -> crate::library::Result<RemoteCollection> {
        self.client
            .sync_favorites()
            .await
            .map_err(|e| LibraryError::Remote(e.to_string()))
    }

    async fn get_album(&self, external_id: &str) -> crate::library::Result<Album> {
        self.client
            .read_album(external_id, true)
            .await
            .map_err(|e| LibraryError::Remote(e.to_string()))
    }

    async fn get_track(&self, external_id: &str) -> crate::library::Result<Track> {
        let clean = external_id
            .trim()
            .strip_prefix("qobuz:")
            .unwrap_or(external_id.trim());
        let id: i64 = clean.parse().ok().filter(|&id| id > 0).ok_or_else(|| {
            LibraryError::Remote(format!("invalid qobuz track id {external_id:?}"))
        })?;
        self.client
            .get_track(id)
            .await
            .map_err(|e| LibraryError::Remote(e.to_string()))
    }

    async fn add_favorite(&self, kind: &str, external_id: &str) -> crate::library::Result<()> {
        self.client
            .add_favorite(kind, external_id)
            .await
            .map_err(|e| LibraryError::Remote(e.to_string()))
    }

    async fn remove_favorite(&self, kind: &str, external_id: &str) -> crate::library::Result<()> {
        self.client
            .remove_favorite(kind, external_id)
            .await
            .map_err(|e| LibraryError::Remote(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qobuz::Config;
    use axum::extract::{Form, Query};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type FavoriteCalls = Arc<Mutex<Vec<(String, std::collections::HashMap<String, String>)>>>;

    async fn spawn_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), srv)
    }

    fn mock_client(base_url: String) -> Arc<Client> {
        Client::new(Config {
            base_url,
            app_id: "100".into(),
            app_secret: "sec".into(),
            auth_token: "tok".into(),
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn favorites_sync_does_not_publish_incomplete_collection() {
        let app = Router::new().route(
            "/favorite/getUserFavorites",
            get(|| async { Json(serde_json::json!({"albums": {"total": 0, "items": []}})) }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = crate::library::Catalog::new_in_memory(vec![]);
        catalog.register_remote_source(c.as_remote_source());
        let album = Album {
            id: "qobuz:a".into(),
            available: true,
            ..Default::default()
        };
        catalog
            .store()
            .replace_provider(SOURCE_QOBUZ, "remote", &[album], &[], true)
            .unwrap();
        assert!(catalog.sync_remote(SOURCE_QOBUZ).await.is_err());
        assert!(catalog.has_album("qobuz:a"));
        assert!(!catalog.status().providers[0].last_error.is_empty());
        srv.abort();
    }

    #[tokio::test]
    async fn failed_album_detail_keeps_the_last_complete_favorites_mirror_until_retry() {
        use crate::cache::{Cache, CacheOptions};
        use std::sync::atomic::{AtomicBool, AtomicI64};

        let offline = Arc::new(AtomicBool::new(true));
        let unavailable = offline.clone();
        let app = Router::new()
            .route("/favorite/getUserFavorites", get(|| async {
                Json(serde_json::json!({
                    "albums": {"total": 1, "items": [{"id": "a1", "title": "Album", "tracks_count": 1}]},
                    "tracks": {"total": 0, "items": []}
                }))
            }))
            .route("/album/get", get(move || async move {
                if unavailable.load(Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                Json(serde_json::json!({
                    "id": "a1", "title": "Album", "tracks": {"items": [{"id": 2, "title": "Updated"}]}
                })).into_response()
            }));
        let (base, srv) = spawn_mock(app).await;
        let clock = Arc::new(AtomicI64::new(1000));
        let now = clock.clone();
        let cache = Cache::open(
            ":memory:",
            CacheOptions {
                now_fn: Some(Arc::new(move || now.load(Ordering::SeqCst))),
                ..Default::default()
            },
        )
        .unwrap();
        let c = Client::new(Config {
            base_url: base,
            app_id: "100".into(),
            auth_token: "tok".into(),
            cache: Some(cache),
            ..Default::default()
        });
        let catalog = crate::library::Catalog::new_in_memory(vec![]);
        catalog.register_remote_source(c.as_remote_source());
        let album = Album {
            id: "qobuz:a1".into(),
            available: true,
            ..Default::default()
        };
        let track = Track {
            id: "qobuz:1".into(),
            album_id: album.id.clone(),
            available: true,
            ..Default::default()
        };
        catalog
            .store()
            .replace_provider(SOURCE_QOBUZ, "remote", &[album], &[track], true)
            .unwrap();
        assert_eq!(catalog.status().remote_tracks, 1);

        assert!(catalog.sync_remote(SOURCE_QOBUZ).await.is_err());
        assert_eq!(catalog.status().remote_tracks, 1);
        assert!(catalog.track("qobuz:1").is_some());
        assert!(!catalog.status().providers[0].last_error.is_empty());

        offline.store(false, Ordering::SeqCst);
        clock.fetch_add(60_000, Ordering::SeqCst);
        assert_eq!(catalog.sync_remote(SOURCE_QOBUZ).await.unwrap(), 1);
        assert!(catalog.track("qobuz:2").is_some());
        assert!(catalog.status().providers[0].last_error.is_empty());
        srv.abort();
    }

    #[tokio::test]
    async fn favorites_sync_rejects_logout_and_reconnect_during_fetch() {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let server_barrier = Arc::clone(&barrier);
        let app = Router::new().route(
            "/favorite/getUserFavorites",
            get(
                move |Query(q): Query<std::collections::HashMap<String, String>>| {
                    let barrier = Arc::clone(&server_barrier);
                    async move {
                        if q["type"] == "tracks" {
                            barrier.wait().await;
                            barrier.wait().await;
                        }
                        Json(serde_json::json!({
                            "albums": {"total": 0, "items": []},
                            "tracks": {"total": 1, "items": [{"id": 900, "title": "Old"}]}
                        }))
                    }
                },
            ),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let catalog = crate::library::Catalog::new_in_memory(vec![]);
        catalog.register_remote_source(c.as_remote_source());
        let reconnect = async {
            barrier.wait().await;
            assert!(catalog.status().scanning);
            c.logout();
            c.set_credentials("", "", "tok");
            assert!(!catalog.status().scanning);
            barrier.wait().await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(catalog.sync_remote(SOURCE_QOBUZ), reconnect)
        })
        .await
        .unwrap();
        assert!(result.is_err());
        assert!(catalog.track("qobuz:900").is_none());
        assert!(c.cached_track(900).is_none());
        assert!(catalog.status().providers[0].last_error.is_empty());
        srv.abort();
    }

    #[tokio::test]
    async fn sync_favorites_hydrates_albums_with_fallbacks_and_caches_tracks() {
        let app = Router::new()
            .route(
                "/favorite/getUserFavorites",
                get(|Query(q): Query<std::collections::HashMap<String, String>>| async move {
                    match q.get("type").map(String::as_str) {
                        Some("albums") => Json(serde_json::json!({
                            "albums": {"total": 3, "items": [
                                {"id": "a1", "title": "One", "artist": {"id": 1, "name": "Art"}},
                                {"id": "a2", "title": "Two"},
                                {"id": "a3", "title": "Three"}
                            ]}
                        })),
                        Some("tracks") => Json(serde_json::json!({
                            "tracks": {"total": 1, "items": [
                                {"id": 900, "title": "Fav Track", "duration": 10,
                                 "performer": {"id": 1, "name": "Art"}}
                            ]}
                        })),
                        other => panic!("unexpected favorites type {other:?}"),
                    }
                }),
            )
            .route(
                "/album/get",
                get(|Query(q): Query<std::collections::HashMap<String, String>>| async move {
                    match q.get("album_id").map(String::as_str) {
                        Some("a1") => Json(serde_json::json!({
                            "id": "a1", "title": "One", "artist": {"id": 1, "name": "Art"},
                            "tracks": {"items": [{"id": 901, "title": "T1", "duration": 5}]}
                        }))
                        .into_response(),
                        Some("a2") => (StatusCode::NOT_FOUND, "gone").into_response(),
                        Some("a3") => (StatusCode::BAD_REQUEST, "bad").into_response(),
                        other => panic!("unexpected album_id {other:?}"),
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let coll = c.sync_favorites().await.unwrap();

        // Order is preserved despite concurrent unordered hydration.
        let ids: Vec<&str> = coll.albums.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["qobuz:a1", "qobuz:a2", "qobuz:a3"]);
        assert_eq!(coll.albums[0].tracks.len(), 1);
        assert!(coll.albums[0].available);
        // 404 -> summary marked unavailable.
        assert!(!coll.albums[1].available);
        assert!(coll.albums[1].tracks.is_empty());
        // An album-specific 400 must not prevent unrelated favorites from syncing.
        assert!(coll.albums[2].available);
        assert!(coll.albums[2].tracks.is_empty());

        assert_eq!(coll.tracks.len(), 1);
        assert_eq!(coll.tracks[0].id, "qobuz:900");
        assert!(c.cached_track(900).is_some());

        srv.abort();
    }

    #[tokio::test]
    async fn sync_favorites_paginates_tracks_until_total_with_auth_header() {
        let offsets: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let offsets_c = Arc::clone(&offsets);
        let app = Router::new().route(
            "/favorite/getUserFavorites",
            get(
                move |headers: HeaderMap,
                      Query(q): Query<std::collections::HashMap<String, String>>| {
                    let offsets = Arc::clone(&offsets_c);
                    async move {
                        assert_eq!(
                            headers.get("x-user-auth-token").and_then(|v| v.to_str().ok()),
                            Some("tok")
                        );
                        assert_eq!(q.get("limit").map(String::as_str), Some("500"));
                        match q.get("type").map(String::as_str) {
                            Some("albums") => {
                                Json(serde_json::json!({"albums": {"total": 0, "items": []}}))
                            }
                            Some("tracks") => {
                                let offset = q.get("offset").cloned().unwrap_or_default();
                                offsets.lock().unwrap().push(offset.clone());
                                let ids: Vec<i64> = match offset.as_str() {
                                    "0" => (1..=500).collect(),
                                    "500" => vec![501],
                                    other => panic!("unexpected offset {other:?}"),
                                };
                                let items: Vec<serde_json::Value> = ids
                                    .into_iter()
                                    .map(|id| serde_json::json!({"id": id, "title": format!("T{id}")}))
                                    .collect();
                                Json(serde_json::json!({"tracks": {"total": 501, "items": items}}))
                            }
                            other => panic!("unexpected favorites type {other:?}"),
                        }
                    }
                },
            ),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let coll = c.sync_favorites().await.unwrap();
        assert!(coll.albums.is_empty());
        assert_eq!(coll.tracks.len(), 501);
        assert_eq!(coll.tracks[0].id, "qobuz:1");
        assert_eq!(coll.tracks[500].id, "qobuz:501");
        assert_eq!(
            *offsets.lock().unwrap(),
            vec!["0".to_string(), "500".to_string()]
        );

        srv.abort();
    }

    #[tokio::test]
    async fn sync_favorites_paginates_albums_until_total() {
        let offsets: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let offsets_c = Arc::clone(&offsets);
        let app = Router::new()
            .route(
                "/favorite/getUserFavorites",
                get(
                    move |Query(q): Query<std::collections::HashMap<String, String>>| {
                        let offsets = Arc::clone(&offsets_c);
                        async move {
                            match q.get("type").map(String::as_str) {
                                Some("tracks") => {
                                    Json(serde_json::json!({"tracks": {"total": 0, "items": []}}))
                                }
                                Some("albums") => {
                                    let offset = q.get("offset").cloned().unwrap_or_default();
                                    offsets.lock().unwrap().push(offset.clone());
                                    let ids: Vec<i64> = match offset.as_str() {
                                        "0" => (1..=500).collect(),
                                        "500" => vec![501],
                                        other => panic!("unexpected offset {other:?}"),
                                    };
                                    let items: Vec<serde_json::Value> = ids
                                        .into_iter()
                                        .map(|id| serde_json::json!({"id": format!("a{id}")}))
                                        .collect();
                                    Json(serde_json::json!({"albums": {"total": 501, "items": items}}))
                                }
                                other => panic!("unexpected favorites type {other:?}"),
                            }
                        }
                    },
                ),
            )
            .route(
                "/album/get",
                get(|Query(q): Query<std::collections::HashMap<String, String>>| async move {
                    let id = q.get("album_id").cloned().unwrap_or_default();
                    Json(serde_json::json!({
                        "id": id, "title": "Hydrated",
                        "tracks": {"items": [{"id": 1, "title": "T", "duration": 5}]}
                    }))
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let coll = c.sync_favorites().await.unwrap();
        assert_eq!(coll.albums.len(), 501);
        assert_eq!(coll.albums[0].id, "qobuz:a1");
        assert_eq!(coll.albums[500].id, "qobuz:a501");
        assert!(coll.albums.iter().all(|a| a.tracks.len() == 1));
        assert_eq!(
            *offsets.lock().unwrap(),
            vec!["0".to_string(), "500".to_string()]
        );

        srv.abort();
    }

    #[tokio::test]
    async fn sync_favorites_propagates_auth_errors_from_hydration() {
        let app = Router::new()
            .route(
                "/favorite/getUserFavorites",
                get(
                    |Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        match q.get("type").map(String::as_str) {
                            Some("albums") => Json(serde_json::json!({
                                "albums": {"total": 1, "items": [{"id": "a1", "title": "One"}]}
                            })),
                            _ => Json(serde_json::json!({"tracks": {"total": 0, "items": []}})),
                        }
                    },
                ),
            )
            .route(
                "/album/get",
                get(|| async { (StatusCode::UNAUTHORIZED, "bad token") }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        // Unlike 404/400, an auth failure must abort the whole sync.
        assert!(matches!(
            c.sync_favorites().await,
            Err(QobuzError::Unauthenticated)
        ));

        srv.abort();
    }

    #[tokio::test]
    async fn sync_favorites_requires_auth() {
        let c = Client::new(Config::default());
        assert!(matches!(
            c.sync_favorites().await,
            Err(QobuzError::Unauthenticated)
        ));
    }

    #[tokio::test]
    async fn add_remove_favorite_maps_kind_strips_prefix_and_validates() {
        let calls: FavoriteCalls = Arc::new(Mutex::new(Vec::new()));
        let create_calls = Arc::clone(&calls);
        let delete_calls = Arc::clone(&calls);
        let app = Router::new()
            .route(
                "/favorite/create",
                post(
                    move |Form(f): Form<std::collections::HashMap<String, String>>| {
                        let calls = Arc::clone(&create_calls);
                        async move {
                            calls.lock().unwrap().push(("create".into(), f));
                            Json(serde_json::json!({"status": "ok"}))
                        }
                    },
                ),
            )
            .route(
                "/favorite/delete",
                post(
                    move |Form(f): Form<std::collections::HashMap<String, String>>| {
                        let calls = Arc::clone(&delete_calls);
                        async move {
                            calls.lock().unwrap().push(("delete".into(), f));
                            Json(serde_json::json!({"status": "ok"}))
                        }
                    },
                ),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        c.add_favorite("album", " qobuz:123 ").await.unwrap();
        c.add_favorite(" TRACK ", "456").await.unwrap();
        c.remove_favorite("Album", "qobuz:123").await.unwrap();

        {
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 3);
            assert_eq!(calls[0].0, "create");
            assert_eq!(calls[0].1.get("album_ids").map(String::as_str), Some("123"));
            assert_eq!(calls[1].0, "create");
            assert_eq!(calls[1].1.get("track_ids").map(String::as_str), Some("456"));
            assert_eq!(calls[2].0, "delete");
            assert_eq!(calls[2].1.get("album_ids").map(String::as_str), Some("123"));
        }

        assert!(matches!(
            c.add_favorite("album", "  ").await,
            Err(QobuzError::Other(_))
        ));
        assert!(matches!(
            c.remove_favorite("album", "qobuz:").await,
            Err(QobuzError::Other(_))
        ));
        let err = c.add_favorite("artist", "1").await.unwrap_err();
        assert!(
            err.to_string().contains("artist"),
            "unexpected error: {err}"
        );
        // No extra HTTP calls for the invalid inputs.
        assert_eq!(calls.lock().unwrap().len(), 3);

        let anon = Client::new(Config::default());
        assert!(matches!(
            anon.add_favorite("album", "1").await,
            Err(QobuzError::Unauthenticated)
        ));

        srv.abort();
    }

    #[tokio::test]
    async fn remote_source_adapter_delegates_and_maps_errors() {
        let app = Router::new()
            .route(
                "/track/get",
                get(
                    |Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        match q.get("track_id").map(String::as_str) {
                            Some("900") => Json(serde_json::json!({
                                "id": 900, "title": "Fav Track", "duration": 10,
                                "performer": {"id": 1, "name": "Art"}
                            }))
                            .into_response(),
                            _ => (StatusCode::NOT_FOUND, "gone").into_response(),
                        }
                    },
                ),
            )
            .route(
                "/album/get",
                get(
                    |Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        match q.get("album_id").map(String::as_str) {
                            Some("a1") => Json(serde_json::json!({
                                "id": "a1", "title": "One",
                                "tracks": {"items": [{"id": 901, "title": "T1", "duration": 5}]}
                            }))
                            .into_response(),
                            _ => (StatusCode::NOT_FOUND, "gone").into_response(),
                        }
                    },
                ),
            )
            .route(
                "/favorite/getUserFavorites",
                get(|| async {
                    Json(serde_json::json!({
                        "albums": {"total": 0, "items": []},
                        "tracks": {"total": 0, "items": []}
                    }))
                }),
            )
            .route(
                "/favorite/create",
                post(|| async { Json(serde_json::json!({"status": "ok"})) }),
            )
            .route(
                "/favorite/delete",
                post(|| async { Json(serde_json::json!({"status": "ok"})) }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let adapter = c.as_remote_source();

        assert_eq!(adapter.provider_id(), SOURCE_QOBUZ);
        assert!(adapter.is_connected());

        let tr = adapter.get_track(" qobuz:900 ").await.unwrap();
        assert_eq!(tr.title, "Fav Track");
        for bad in ["nope", "0", "-5", "qobuz:"] {
            let err = adapter.get_track(bad).await.unwrap_err();
            assert!(
                matches!(&err, LibraryError::Remote(msg) if msg.contains("invalid")),
                "expected invalid-id error for {bad:?}, got {err:?}"
            );
        }

        let alb = adapter.get_album("a1").await.unwrap();
        assert_eq!(alb.id, "qobuz:a1");
        assert!(matches!(
            adapter.get_album("missing").await,
            Err(LibraryError::Remote(_))
        ));
        // HTTP errors on track lookup (404 here) map to Remote as well.
        assert!(matches!(
            adapter.get_track("999").await,
            Err(LibraryError::Remote(_))
        ));

        let coll = adapter.sync_collection().await.unwrap();
        assert!(coll.albums.is_empty() && coll.tracks.is_empty());
        adapter.add_favorite("album", "qobuz:a1").await.unwrap();
        adapter.remove_favorite("track", "900").await.unwrap();
        assert!(matches!(
            adapter.add_favorite("artist", "1").await,
            Err(LibraryError::Remote(_))
        ));
        assert!(matches!(
            adapter.remove_favorite("artist", "1").await,
            Err(LibraryError::Remote(_))
        ));

        // Disconnected client surfaces as a Remote error, not a panic.
        let anon = Client::new(Config::default()).as_remote_source();
        assert!(!anon.is_connected());
        assert!(matches!(
            anon.sync_collection().await,
            Err(LibraryError::Remote(_))
        ));

        srv.abort();
    }

    #[tokio::test]
    #[expect(clippy::too_many_lines)]
    async fn prewarm_library_warms_artist_and_album_caches_once_per_unique_input() {
        let artist_hits = Arc::new(AtomicUsize::new(0));
        let discographies = artist_hits.clone();
        let search_hits = Arc::new(AtomicUsize::new(0));
        let album_hits = Arc::new(AtomicUsize::new(0));
        let sh = Arc::clone(&search_hits);
        let ah = Arc::clone(&album_hits);
        let app = Router::new()
            .route(
                "/artist/search",
                get(move || {
                    let hits = Arc::clone(&sh);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({
                            "artists": {"items": [{"id": 77, "name": "Adele"}]}
                        }))
                    }
                }),
            )
            .route(
                "/artist/get",
                get(
                    move |Query(q): Query<std::collections::HashMap<String, String>>| async move {
                        assert_eq!(q["limit"], "200");
                        discographies.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({
                            "id": 77, "name": "Adele",
                            "albums": {"items": [{
                                "id": "a30", "title": "30", "release_type": "album",
                                "artist": {"id": 77, "name": "Adele"}, "streamable": true
                            }]}
                        }))
                    },
                ),
            )
            .route(
                "/artist/page",
                get(|| async { Json(serde_json::json!({"top_tracks": []})) }),
            )
            .route(
                "/album/get",
                get(move || {
                    let hits = Arc::clone(&ah);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({
                            "id": "a30", "title": "30",
                            "tracks": {"items": [{"id": 1, "title": "Easy On Me", "duration": 225}]}
                        }))
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base.clone());

        // Disconnected-but-pointed client and empty inputs must not reach the mock.
        let anon = Client::new(Config {
            base_url: base.clone(),
            ..Default::default()
        });
        anon.prewarm_library(vec!["Adele".into()], vec![]);
        c.prewarm_library(vec![], vec![]);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(search_hits.load(Ordering::SeqCst), 0);
        assert_eq!(album_hits.load(Ordering::SeqCst), 0);

        c.prewarm_library(
            vec!["Adele".into(), "Adele".into(), "   ".into()],
            vec![
                AlbumLookup {
                    artist: "Adele".into(),
                    title: "30".into(),
                },
                AlbumLookup {
                    artist: "Adele".into(),
                    title: "30".into(),
                },
            ],
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !c.has_cached_json("/album/get", &[("album_id", "a30"), ("limit", "500")]) {
            assert!(
                std::time::Instant::now() < deadline,
                "prewarm did not warm the album cache in time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(c.cached_artist_id("Adele"), Some(77));
        assert_eq!(c.get_artist(77, 40).await.unwrap().albums.len(), 1);
        assert_eq!(c.get_artist(77, 200).await.unwrap().albums.len(), 1);
        assert_eq!(artist_hits.load(Ordering::SeqCst), 1);
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert_eq!(album_hits.load(Ordering::SeqCst), 1);

        // A second pass over the same (now warm) inputs must not re-fetch:
        // cached artist/album entries and cached negative misses are skipped.
        c.cache_artist_name("Ghost", 0, false);
        c.put_cached_album_match("Adele", "25", "");
        c.prewarm_library(
            vec!["Adele".into(), "Ghost".into()],
            vec![
                AlbumLookup {
                    artist: "Adele".into(),
                    title: "30".into(),
                },
                AlbumLookup {
                    artist: "Adele".into(),
                    title: "25".into(),
                },
            ],
        );
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert_eq!(album_hits.load(Ordering::SeqCst), 1);
        c.close();

        srv.abort();
    }

    #[tokio::test]
    async fn prewarm_library_pauses_on_rate_limit_without_touching_albums() {
        let search_hits = Arc::new(AtomicUsize::new(0));
        let album_hits = Arc::new(AtomicUsize::new(0));
        let sh = Arc::clone(&search_hits);
        let ah = Arc::clone(&album_hits);
        let app = Router::new()
            .route(
                "/artist/search",
                get(move || {
                    let hits = Arc::clone(&sh);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after", "60")],
                            "slow",
                        )
                    }
                }),
            )
            .route(
                "/album/get",
                get(move || {
                    let hits = Arc::clone(&ah);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({}))
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        c.prewarm_library(
            vec!["Adele".into()],
            vec![AlbumLookup {
                artist: "Adele".into(),
                title: "30".into(),
            }],
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !c.is_rate_limited() {
            assert!(
                std::time::Instant::now() < deadline,
                "prewarm did not surface the rate limit in time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);

        // While the cooldown is active, an album-only pass also bails out
        // immediately (cooldown > 15s rejects requests without HTTP).
        c.prewarm_library(
            vec![],
            vec![AlbumLookup {
                artist: "Adele".into(),
                title: "30".into(),
            }],
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(search_hits.load(Ordering::SeqCst), 1);
        assert_eq!(album_hits.load(Ordering::SeqCst), 0);
        c.close();

        srv.abort();
    }
}
