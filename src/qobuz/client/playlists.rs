mod snapshot;
pub(super) use snapshot::SnapshotCache;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::library::{Track, normalize_isrc};

use super::{Client, SEARCH_CACHE_TTL, strip_bracketed_suffix};
use crate::qobuz::types::{QTrack, QobuzError, Result, norm_match_key};

const PAGE_SIZE: usize = 500;
const MAX_PLAYLIST_PAGES: usize = 20;

#[derive(Debug, Clone)]
pub struct QobuzSyncedPlaylist {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub artwork_url: String,
    pub is_read_only: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub tracks: Vec<QobuzSyncedPlaylistTrack>,
}

#[derive(Debug, Clone)]
pub struct QobuzSyncedPlaylistTrack {
    pub playlist_track_id: i64,
    pub track: Track,
}

/// A public playlist from the Qobuz catalog search (`playlist/search`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QobuzPlaylistSummary {
    pub playlist_id: i64,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub artwork_url: String,
    pub track_count: i32,
}

#[derive(Deserialize, Default)]
struct UserPlaylistsResp {
    #[serde(default)]
    playlists: Option<MirrorPage<QPlaylistMeta>>,
}

#[derive(Deserialize)]
struct MirrorPage<T> {
    total: usize,
    offset: Option<usize>,
    items: Vec<T>,
}

fn incomplete_playlist() -> QobuzError {
    QobuzError::Api {
        status: 502,
        body: "incomplete or inconsistent Qobuz playlist response".into(),
    }
}

impl<T> MirrorPage<T> {
    // The store reconciles by deletion. Only a complete sequence of raw
    // provider rows (before filtering unsupported tracks) authorizes that.
    fn is_last(&self, received: usize, expected: &mut Option<usize>) -> Result<bool> {
        let end = received + self.items.len();
        if self.offset.is_some_and(|offset| offset != received)
            || self.total != *expected.get_or_insert(self.total)
            || self.total > PAGE_SIZE * MAX_PLAYLIST_PAGES
            || self.items.len() > PAGE_SIZE
            || end > self.total
            || (self.items.is_empty() && end < self.total)
        {
            return Err(incomplete_playlist());
        }
        Ok(end == self.total)
    }
}

#[derive(Deserialize, Default, Clone)]
struct QPlaylistMeta {
    #[serde(default)]
    is_public: bool,
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    updated_at: i64,
    #[serde(default)]
    images300: Vec<String>,
    #[serde(default)]
    images150: Vec<String>,
    #[serde(default)]
    image_rectangle: Vec<String>,
    #[serde(default)]
    tracks_count: i32,
}

impl QPlaylistMeta {
    fn best_artwork(&self) -> String {
        self.images300
            .first()
            .or_else(|| self.image_rectangle.first())
            .or_else(|| self.images150.first())
            .cloned()
            .unwrap_or_default()
    }
}

#[derive(Deserialize, Default)]
struct PlaylistDetailResp {
    #[serde(default)]
    tracks: Option<MirrorPage<QPlaylistTrack>>,
}

#[derive(Deserialize, Default)]
struct QPlaylistTrack {
    #[serde(default)]
    playlist_track_id: i64,
    #[serde(flatten)]
    track: QTrack,
}

#[derive(Deserialize, Default)]
struct PublicPlaylistSearchResp {
    #[serde(default)]
    playlists: Option<PlaylistSearchItems>,
}

#[derive(Deserialize)]
struct PlaylistSearchItems {
    #[serde(default)]
    items: Vec<QPlaylistMeta>,
}

impl Client {
    /// Search public Qobuz playlists by name/description.
    pub async fn search_public_playlists(
        &self,
        query: &str,
        limit: i32,
    ) -> Result<Vec<QobuzPlaylistSummary>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        self.require_auth()?;
        let limit = limit.clamp(1, 50);
        let resp: PublicPlaylistSearchResp = self
            .get_cached_json(
                "/playlist/search",
                &[("query", query), ("limit", &limit.to_string())],
                SEARCH_CACHE_TTL,
            )
            .await?;
        let items = resp.playlists.map(|w| w.items).unwrap_or_default();
        Ok(items
            .into_iter()
            .filter(|p| p.id > 0 && !p.name.trim().is_empty())
            .map(|p| QobuzPlaylistSummary {
                playlist_id: p.id,
                name: p.name.trim().to_string(),
                description: p.description.trim().to_string(),
                artwork_url: self.public_art(p.best_artwork()),
                track_count: p.tracks_count.max(0),
            })
            .collect())
    }

    async fn fetch_user_playlists_by_filter(
        &self,
        filter: Option<&str>,
    ) -> Result<Vec<QPlaylistMeta>> {
        let mut out = Vec::new();
        let mut expected = None;
        let mut seen = HashSet::new();
        for _ in 0..MAX_PLAYLIST_PAGES {
            let lim = PAGE_SIZE.to_string();
            let off = out.len().to_string();
            let mut params: Vec<(&str, &str)> = vec![("limit", &lim), ("offset", &off)];
            if let Some(f) = filter {
                params.push(("filter", f));
            }
            let resp: UserPlaylistsResp = self
                .get_json("/playlist/getUserPlaylists", &params, true)
                .await?;
            let wrap = resp.playlists.ok_or_else(|| QobuzError::Api {
                status: 502,
                body: "qobuz getUserPlaylists response missing playlists field".into(),
            })?;
            let done = wrap.is_last(out.len(), &mut expected)?;
            if wrap.items.iter().any(|p| p.id <= 0 || !seen.insert(p.id)) {
                return Err(incomplete_playlist());
            }
            out.extend(wrap.items);
            if done {
                return Ok(out);
            }
        }
        Err(incomplete_playlist())
    }

    pub async fn get_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
    ) -> Result<Vec<QobuzSyncedPlaylistTrack>> {
        let mut out = Vec::new();
        let generation = self.auth_gen();
        let mut seen_ptids = HashSet::new();
        let mut cached = Vec::new();
        let mut offset = 0usize;
        let mut expected = None;
        let pid = playlist_id.to_string();
        for _ in 0..MAX_PLAYLIST_PAGES {
            let lim = PAGE_SIZE.to_string();
            let off = offset.to_string();
            if self.auth_gen() != generation {
                return Err(QobuzError::Unauthenticated);
            }
            let resp: PlaylistDetailResp = self
                .get_json(
                    "/playlist/get",
                    &[
                        ("playlist_id", pid.as_str()),
                        ("extra", "tracks"),
                        ("limit", lim.as_str()),
                        ("offset", off.as_str()),
                    ],
                    true,
                )
                .await
                .map_err(|err| match err {
                    // Only skip an inaccessible playlist before we've begun
                    // reading it. A later failure invalidates the whole pass.
                    QobuzError::NotFound | QobuzError::Api { status: 403, .. } if offset > 0 => {
                        incomplete_playlist()
                    }
                    other => other,
                })?;
            let wrap = resp.tracks.ok_or_else(|| QobuzError::Api {
                status: 502,
                body: "qobuz playlist/get response missing tracks field".into(),
            })?;
            let done = wrap.is_last(offset, &mut expected)?;
            // Some pages contain duplicate rows, but an occurrence shared
            // across page boundaries signals a repeated or shifted page.
            if wrap
                .items
                .iter()
                .any(|item| seen_ptids.contains(&item.playlist_track_id))
            {
                return Err(incomplete_playlist());
            }
            offset += wrap.items.len();
            for item in wrap.items {
                if item.track.id <= 0 {
                    continue;
                }
                if item.playlist_track_id > 0 && !seen_ptids.insert(item.playlist_track_id) {
                    continue;
                }
                let tr = self.public_track(item.track.to_library_track(None));
                cached.push(tr.clone());
                out.push(QobuzSyncedPlaylistTrack {
                    playlist_track_id: item.playlist_track_id,
                    track: tr,
                });
            }
            if done {
                self.cache_session_tracks(generation, &cached)?;
                return Ok(out);
            }
        }
        Err(incomplete_playlist())
    }

    /// Fetch all owned (editable) and subscribed (read-only) Qobuz playlists with their tracks.
    pub async fn sync_user_playlists(&self) -> Result<Vec<QobuzSyncedPlaylist>> {
        let owned = self.fetch_user_playlists_by_filter(Some("owner")).await?;
        let all = self.fetch_user_playlists_by_filter(None).await?;

        let mut seen_ids = HashSet::new();
        let mut metas: Vec<(QPlaylistMeta, bool)> = Vec::new();
        for m in owned {
            if m.id > 0 && seen_ids.insert(m.id) {
                metas.push((m, false));
            }
        }
        for m in all {
            if m.id > 0 && seen_ids.insert(m.id) {
                metas.push((m, true));
            }
        }

        let mut synced = Vec::with_capacity(metas.len());
        for (meta, is_read_only) in metas {
            let tracks = match self.get_qobuz_playlist_tracks(meta.id).await {
                Ok(t) => t,
                Err(QobuzError::NotFound) | Err(QobuzError::Api { status: 403, .. }) => {
                    tracing::debug!(
                        playlist_id = meta.id,
                        "skipping inaccessible qobuz playlist"
                    );
                    continue;
                }
                Err(e) => return Err(e),
            };
            synced.push(QobuzSyncedPlaylist {
                id: meta.id,
                name: meta.name.trim().to_string(),
                description: meta.description.trim().to_string(),
                artwork_url: if meta.is_public {
                    self.public_art(meta.best_artwork())
                } else {
                    String::new()
                },
                is_read_only,
                created_at: meta.created_at,
                updated_at: meta.updated_at,
                tracks,
            });
        }
        Ok(synced)
    }

    async fn post_playlist_form(
        &self,
        playlist_id: i64,
        path: &str,
        fields: Vec<(String, String)>,
    ) -> Result<()> {
        self.require_auth()?;
        let borrowed: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let _write = self.playlist_write(playlist_id);
        let _: serde_json::Value = self.post_form_json(path, &borrowed, true).await?;
        Ok(())
    }

    pub async fn create_qobuz_playlist(&self, name: &str, description: &str) -> Result<i64> {
        self.require_auth()?;
        let n = name.trim();
        let d = description.trim();
        let fields = [
            ("name", n),
            ("description", d),
            ("is_public", "false"),
            ("is_collaborative", "false"),
        ];
        #[derive(Deserialize)]
        struct CreateResp {
            #[serde(default)]
            id: i64,
        }
        let resp: CreateResp = self
            .post_form_json("/playlist/create", &fields, true)
            .await?;
        if resp.id <= 0 {
            return Err(QobuzError::Api {
                status: 502,
                body: "qobuz playlist/create response missing playlist id".into(),
            });
        }
        let _write = self.playlist_write(resp.id);
        Ok(resp.id)
    }

    pub async fn update_qobuz_playlist(
        &self,
        playlist_id: i64,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<()> {
        let mut fields = vec![("playlist_id".into(), playlist_id.to_string())];
        if let Some(n) = name {
            fields.push(("name".into(), n.trim().to_string()));
        }
        if let Some(d) = description {
            fields.push(("description".into(), d.trim().to_string()));
        }
        self.post_playlist_form(playlist_id, "/playlist/update", fields)
            .await?;
        Ok(())
    }

    pub async fn delete_qobuz_playlist(&self, playlist_id: i64) -> Result<()> {
        self.post_playlist_form(
            playlist_id,
            "/playlist/delete",
            vec![("playlist_id".into(), playlist_id.to_string())],
        )
        .await?;
        Ok(())
    }

    pub async fn add_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
        track_ids: &[i64],
        no_duplicate: bool,
    ) -> Result<()> {
        if track_ids.is_empty() {
            return Ok(());
        }
        for chunk in track_ids.chunks(100) {
            let csv = chunk
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let mut fields = vec![
                ("playlist_id".into(), playlist_id.to_string()),
                ("track_ids".into(), csv),
            ];
            if no_duplicate {
                fields.push(("no_duplicate".into(), "true".into()));
            }
            self.post_playlist_form(playlist_id, "/playlist/addTracks", fields)
                .await?;
        }
        Ok(())
    }

    pub async fn delete_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
        playlist_track_ids: &[i64],
    ) -> Result<()> {
        if playlist_track_ids.is_empty() {
            return Ok(());
        }
        for chunk in playlist_track_ids.chunks(100) {
            let csv = chunk
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            self.post_playlist_form(
                playlist_id,
                "/playlist/deleteTracks",
                vec![
                    ("playlist_id".into(), playlist_id.to_string()),
                    ("playlist_track_ids".into(), csv),
                ],
            )
            .await?;
        }
        Ok(())
    }

    pub async fn move_qobuz_playlist_track(
        &self,
        playlist_id: i64,
        playlist_track_id: i64,
        insert_before: usize,
    ) -> Result<()> {
        self.post_playlist_form(
            playlist_id,
            "/playlist/updateTracksPosition",
            vec![
                ("playlist_id".into(), playlist_id.to_string()),
                ("playlist_track_ids".into(), playlist_track_id.to_string()),
                ("insert_before".into(), insert_before.to_string()),
            ],
        )
        .await?;
        Ok(())
    }

    /// Best-effort scored match of a local track on Qobuz (by ISRC, normalized title, artist, album, duration).
    pub async fn match_track_id(
        &self,
        artist: &str,
        title: &str,
        isrc: &str,
        album: &str,
        duration_sec: i32,
    ) -> Result<Option<i64>> {
        let clean_title = strip_bracketed_suffix(title).trim();
        let query = format!("{} {}", artist.trim(), clean_title)
            .trim()
            .to_string();
        if query.is_empty() {
            return Ok(None);
        }
        let want_isrc = normalize_isrc(isrc);
        let want_title = norm_match_key(title);
        let want_base_title = norm_match_key(clean_title);
        let want_artist = norm_match_key(artist);
        let want_album = norm_match_key(strip_bracketed_suffix(album));

        let res = self.search(&query, 15, 0).await?;
        let mut best: Option<(i32, i64)> = None;
        for tr in &res.tracks {
            if tr.qobuz_track_id <= 0 {
                continue;
            }
            let cand_isrc = normalize_isrc(&tr.isrc);
            if !want_isrc.is_empty() && cand_isrc == want_isrc {
                return Ok(Some(tr.qobuz_track_id));
            }
            let cand_title = norm_match_key(&tr.title);
            let cand_base_title = norm_match_key(strip_bracketed_suffix(&tr.title));
            let title_score = if !want_title.is_empty() && cand_title == want_title {
                100
            } else if !want_base_title.is_empty() && cand_base_title == want_base_title {
                75
            } else {
                0
            };
            if title_score == 0 {
                continue;
            }

            let cand_artist = norm_match_key(&tr.artist);
            let artist_score = if want_artist.is_empty() {
                0
            } else if cand_artist == want_artist {
                100
            } else if !cand_artist.is_empty()
                && (cand_artist.split_whitespace().any(|w| w == want_artist)
                    || want_artist.split_whitespace().any(|w| w == cand_artist))
            {
                50
            } else {
                0
            };
            if artist_score == 0 {
                continue;
            }

            let mut score = title_score + artist_score;
            let cand_album = norm_match_key(strip_bracketed_suffix(&tr.album));
            if !want_album.is_empty() && cand_album == want_album {
                score += 20;
            }
            if duration_sec > 0 && tr.duration_sec > 0 {
                let diff = (duration_sec - tr.duration_sec).abs();
                if diff <= 3 {
                    score += 20;
                } else if diff <= 8 {
                    score += 10;
                } else if diff > 30 {
                    score -= 40;
                }
            }
            if score >= 120 && best.is_none_or(|(b, _)| score > b) {
                best = Some((score, tr.qobuz_track_id));
            }
        }
        Ok(best.map(|(_, id)| id))
    }
}

#[cfg(test)]
mod api_tests {
    use super::*;
    use crate::qobuz::client::{Client, Config};
    use axum::Router;
    use axum::extract::{Form, Query};
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    async fn spawn_mock(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), srv)
    }

    fn client(base: &str) -> Arc<Client> {
        Client::new(Config {
            base_url: base.into(),
            app_id: "100".into(),
            app_secret: "sec".into(),
            auth_token: "tok".into(),
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn public_playlist_stale_browse_and_fresh_action_share_one_refresh() {
        use crate::cache::{Cache, CacheOptions};
        use std::sync::atomic::AtomicI64;
        use tokio::sync::Notify;

        let started = Arc::new(Notify::new());
        let released = Arc::new(Notify::new());
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/playlist/get",
            get({
                let started = started.clone();
                let released = released.clone();
                let hits = hits.clone();
                move || {
                    let started = started.clone();
                    let released = released.clone();
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 1 {
                            started.notify_one();
                            released.notified().await;
                        }
                        axum::Json(serde_json::json!({
                            "name":"mix", "tracks":{"total":1,"items":[{"id":5,"streamable":n==0}]}
                        }))
                    }
                }
            }),
        );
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
        let first = c.public_playlist(3, true).await.unwrap();
        clock.fetch_add(15 * 60_000, Ordering::SeqCst);
        for _ in 0..4 {
            let stale = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                c.public_playlist(3, true),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(stale.revision, first.revision);
        }
        started.notified().await;
        let action = tokio::spawn({
            let c = c.clone();
            async move { c.public_playlist(3, false).await.unwrap() }
        });
        tokio::task::yield_now().await;
        assert!(!action.is_finished());
        released.notify_one();
        let fresh = action.await.unwrap();
        assert_ne!(fresh.revision, first.revision);
        assert!(!fresh.tracks[0].available);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        clock.fetch_add(24 * 3_600_000, Ordering::SeqCst);
        c.public_playlist(3, true).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        srv.abort();
    }

    #[tokio::test]
    async fn public_playlist_reuses_complete_snapshot_across_restart_but_not_sync() {
        use crate::cache::{Cache, CacheOptions};
        use crate::library::Catalog;
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        let app = Router::new().route(
            "/playlist/get",
            get(move |Query(q): Query<HashMap<String, String>>| {
                count.fetch_add(1, Ordering::SeqCst);
                async move {
                    let offset = q["offset"].parse::<i64>().unwrap();
                    axum::Json(serde_json::json!({
                        "name":"mix", "id":3, "updated_at":123,
                        "tracks":{"offset":offset,"total":2,"items":[
                            {"id":7,"playlist_track_id":123+offset,"title":"Repeat"}
                        ]}
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            let cache = Cache::open(
                dir.path().join("cache.db").to_str().unwrap(),
                CacheOptions::default(),
            )
            .unwrap();
            let c = Client::new(Config {
                base_url: base.clone(),
                app_id: "100".into(),
                auth_token: "tok".into(),
                cache: Some(cache),
                ..Default::default()
            });
            let catalog =
                Catalog::open(dir.path().join("library.db").to_str().unwrap(), vec![]).unwrap();
            c.reconcile_library_session(&catalog, "tok").unwrap();
            c
        };
        let c = open();
        let opens =
            futures_util::future::join_all((0..4).map(|_| c.public_playlist(3, true))).await;
        let revision = opens[0].as_ref().unwrap().revision.clone();
        assert!(
            opens
                .iter()
                .all(|r| r.as_ref().unwrap().revision == revision)
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        drop(c);
        let c = open();
        let snapshot = c.public_playlist(3, false).await.unwrap();
        assert_eq!(snapshot.revision, revision);
        assert_eq!(snapshot.tracks.len(), 2);
        assert!(snapshot.tracks.iter().all(|t| t.qobuz_track_id == 7));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        c.get_qobuz_playlist_tracks(3).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 4);
        c.set_credentials("", "", "other");
        assert_ne!(
            c.public_playlist(3, false).await.unwrap().revision,
            revision
        );
        assert_eq!(hits.load(Ordering::SeqCst), 6);
        srv.abort();
    }

    #[tokio::test]
    async fn public_playlist_account_switch_stops_pagination() {
        let started = Arc::new(tokio::sync::Notify::new());
        let released = Arc::new(tokio::sync::Notify::new());
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/playlist/get",
            get({
                let started = started.clone();
                let released = released.clone();
                let hits = hits.clone();
                move || {
                    let started = started.clone();
                    let released = released.clone();
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            started.notify_one();
                            released.notified().await;
                        }
                        axum::Json(serde_json::json!({
                            "name":"mix", "tracks":{"total":2,"items":[{"id":n+1}]}
                        }))
                    }
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let pending = tokio::spawn({
            let c = c.clone();
            async move { c.public_playlist(3, true).await }
        });
        started.notified().await;
        c.set_credentials("", "", "other");
        released.notify_one();
        assert!(matches!(
            pending.await.unwrap(),
            Err(QobuzError::Unauthenticated)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            c.public_playlist(3, true).await.unwrap().tracks[0].id,
            "qobuz:2"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        srv.abort();
    }

    #[tokio::test]
    async fn public_playlist_rejects_incomplete_or_conflicting_pages() {
        let app = Router::new().route(
            "/playlist/get",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let page = q["offset"].parse::<i64>().unwrap();
                let id = q["playlist_id"].as_str();
                let occurrence = if id == "3" { 1 } else { page + 1 };
                let total = match id {
                    "2" => 2 + page,
                    "5" => MAX_PLAYLIST_PAGES as i64 + 1,
                    _ => 2,
                };
                let mut body = serde_json::json!({
                    "name":"mix", "updated_at":1,
                    "tracks":{"total":total,"offset":page,"items":[
                        {"id":page+1,"playlist_track_id":occurrence}
                    ]}
                });
                if page > 0 {
                    match id {
                        "1" => body["tracks"] = serde_json::Value::Null,
                        "4" => body["updated_at"] = 2.into(),
                        "6" => body["tracks"]["items"] = serde_json::json!([]),
                        "7" => body["tracks"]["offset"] = 0.into(),
                        _ => {}
                    }
                }
                axum::Json(body)
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        for id in 1..=7 {
            assert!(c.public_playlist(id, true).await.is_err(), "playlist {id}");
        }
        srv.abort();
    }

    #[tokio::test]
    async fn public_playlist_write_fences_a_delayed_read() {
        let started = Arc::new(tokio::sync::Notify::new());
        let released = Arc::new(tokio::sync::Notify::new());
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/playlist/get",
                get({
                    let started = started.clone();
                    let released = released.clone();
                    let hits = hits.clone();
                    move || {
                        let started = started.clone();
                        let released = released.clone();
                        let n = hits.fetch_add(1, Ordering::SeqCst);
                        async move {
                            if n == 0 {
                                started.notify_one();
                                released.notified().await;
                            }
                            axum::Json(serde_json::json!({
                                "name":format!("mix {n}"),"tracks":{"total":0,"items":[]}
                            }))
                        }
                    }
                }),
            )
            .route(
                "/playlist/update",
                post(|| async { axum::Json(serde_json::json!({})) }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let pending = tokio::spawn({
            let c = c.clone();
            async move { c.public_playlist(3, true).await }
        });
        started.notified().await;
        c.update_qobuz_playlist(3, Some("mix 1"), None)
            .await
            .unwrap();
        assert_eq!(c.public_playlist(3, true).await.unwrap().meta.name, "mix 1");
        released.notify_one();
        assert!(pending.await.unwrap().is_err());
        assert_eq!(c.public_playlist(3, true).await.unwrap().meta.name, "mix 1");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn create_playlist_requires_auth_and_sends_expected_form_fields() {
        let forms: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
        let forms_c = Arc::clone(&forms);
        let app = Router::new().route(
            "/playlist/create",
            post(move |Form(f): Form<HashMap<String, String>>| {
                let forms_c = Arc::clone(&forms_c);
                async move {
                    forms_c.lock().unwrap().push(f);
                    axum::Json(serde_json::json!({"id": 42}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;

        let anon = Client::new(Config::default());
        assert!(matches!(
            anon.create_qobuz_playlist("x", "").await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(forms.lock().unwrap().is_empty());

        let c = client(&base);
        assert_eq!(
            c.create_qobuz_playlist(" Road Trip ", "").await.unwrap(),
            42
        );
        let forms = forms.lock().unwrap();
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0]["name"], "Road Trip");
        assert_eq!(forms[0]["is_public"], "false");
        assert_eq!(forms[0]["is_collaborative"], "false");
        srv.abort();
    }

    #[tokio::test]
    async fn create_playlist_rejects_response_without_id() {
        let app = Router::new().route(
            "/playlist/create",
            post(|| async { axum::Json(serde_json::json!({"id": 0})) }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let err = c.create_qobuz_playlist("x", "").await.unwrap_err();
        match err {
            QobuzError::Api { status, body } => {
                assert_eq!(status, 502);
                assert!(body.contains("missing playlist id"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        srv.abort();
    }

    #[tokio::test]
    async fn add_tracks_skips_empty_lists_and_chunks_by_100() {
        let forms: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
        let forms_c = Arc::clone(&forms);
        let app = Router::new().route(
            "/playlist/addTracks",
            post(move |Form(f): Form<HashMap<String, String>>| {
                let forms_c = Arc::clone(&forms_c);
                async move {
                    forms_c.lock().unwrap().push(f);
                    axum::Json(serde_json::json!({}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        c.add_qobuz_playlist_tracks(1, &[], false).await.unwrap();
        assert!(forms.lock().unwrap().is_empty());

        let ids: Vec<i64> = (1..=150).collect();
        c.add_qobuz_playlist_tracks(7, &ids, true).await.unwrap();
        let forms = forms.lock().unwrap();
        assert_eq!(forms.len(), 2);
        assert_eq!(forms[0]["track_ids"].split(',').count(), 100);
        assert_eq!(forms[1]["track_ids"].split(',').count(), 50);
        assert_eq!(forms[0]["playlist_id"], "7");
        assert_eq!(forms[1]["no_duplicate"], "true");
        srv.abort();
    }

    #[tokio::test]
    async fn update_and_delete_post_expected_fields() {
        let forms: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
        let forms_c = Arc::clone(&forms);
        let app = Router::new()
            .route(
                "/playlist/update",
                post({
                    let forms_c = Arc::clone(&forms_c);
                    move |Form(f): Form<HashMap<String, String>>| {
                        let forms_c = Arc::clone(&forms_c);
                        async move {
                            forms_c.lock().unwrap().push(f);
                            axum::Json(serde_json::json!({}))
                        }
                    }
                }),
            )
            .route(
                "/playlist/delete",
                post(move |Form(f): Form<HashMap<String, String>>| {
                    let forms_c = Arc::clone(&forms_c);
                    async move {
                        forms_c.lock().unwrap().push(f);
                        axum::Json(serde_json::json!({}))
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        c.update_qobuz_playlist(9, Some(" New Name "), None)
            .await
            .unwrap();
        c.delete_qobuz_playlist(9).await.unwrap();
        let forms = forms.lock().unwrap();
        assert_eq!(forms[0]["playlist_id"], "9");
        assert_eq!(forms[0]["name"], "New Name");
        assert!(!forms[0].contains_key("description"));
        assert_eq!(
            forms[1],
            HashMap::from([("playlist_id".to_string(), "9".to_string())])
        );
        srv.abort();
    }

    #[tokio::test]
    async fn playlist_tracks_dedup_and_zero_ids_are_skipped_and_cached() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/playlist/get",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let hits_c = Arc::clone(&hits_c);
                async move {
                    assert_eq!(q.get("playlist_id").map(String::as_str), Some("3"));
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({
                        "tracks": {"total": 3, "items": [
                            {"playlist_track_id": 11, "id": 1, "title": "Song A", "duration": 200},
                            {"playlist_track_id": 12, "id": 0, "title": "Ghost"},
                            {"playlist_track_id": 11, "id": 1, "title": "Song A dup"}
                        ]}
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let tracks = c.get_qobuz_playlist_tracks(3).await.unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].playlist_track_id, 11);
        assert_eq!(tracks[0].track.id, "qobuz:1");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(c.cached_track(1).is_some());
        srv.abort();
    }

    #[tokio::test]
    async fn incomplete_playlist_track_pages_fail_before_caching() {
        let app = Router::new().route(
            "/playlist/get",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let offset = q["offset"].parse::<usize>().unwrap();
                let id = q["playlist_id"].as_str();
                let total = if id == "5" { MAX_PLAYLIST_PAGES + 1 } else { 2 };
                let page = serde_json::json!({"tracks":{"total":total, "offset":offset,
                    "items":[{"playlist_track_id":offset+10, "id":offset+1}]}});
                if offset == 0 {
                    return axum::Json(page);
                }
                axum::Json(match id {
                    "1" => serde_json::json!({"tracks":{"total":2,"items":[]}}),
                    "2" => serde_json::json!({}),
                    "3" => serde_json::json!({"tracks":{"total":1,"items":[{"id":2}]}}),
                    "4" => serde_json::json!({"tracks":{"total":2,"offset":0,"items":[{"id":2}]}}),
                    "6" => serde_json::json!({"tracks":{"total":2,"items":[{"playlist_track_id":10,"id":1}]}}),
                    _ => page,
                })
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        for id in 1..=6 {
            assert!(
                c.get_qobuz_playlist_tracks(id).await.is_err(),
                "playlist {id}"
            );
            assert!(c.cached_track(1).is_none());
        }
        srv.abort();
    }

    #[tokio::test]
    async fn incomplete_playlist_detail_is_not_an_inaccessible_playlist() {
        let app = Router::new()
            .route("/playlist/getUserPlaylists", get(|| async {
                axum::Json(serde_json::json!({"playlists":{"total":1,"items":[{"id":1,"name":"First"}]}}))
            }))
            .route("/playlist/get", get(|Query(q): Query<HashMap<String, String>>| async move {
                if q["offset"] == "0" {
                    axum::Json(serde_json::json!({"tracks":{"total":2,"items":[{"id":1}]}})).into_response()
                } else {
                    StatusCode::FORBIDDEN.into_response()
                }
            }));
        let (base, srv) = spawn_mock(app).await;
        assert!(client(&base).sync_user_playlists().await.is_err());
        srv.abort();
    }

    #[tokio::test]
    async fn incomplete_playlist_listing_aborts_mirror_sync() {
        let app = Router::new()
            .route("/playlist/getUserPlaylists", get(|Query(q): Query<HashMap<String, String>>| async move {
                if q["offset"] == "0" {
                    axum::Json(serde_json::json!({"playlists":{"total":2,"items":[{"id":1,"name":"First"}]}}))
                } else {
                    axum::Json(serde_json::json!({}))
                }
            }))
            .route("/playlist/get", get(|| async {
                axum::Json(serde_json::json!({"tracks":{"total":0,"items":[]}}))
            }));
        let (base, srv) = spawn_mock(app).await;
        assert!(client(&base).sync_user_playlists().await.is_err());
        srv.abort();
    }

    #[tokio::test]
    async fn playlist_detail_missing_tracks_field_errors_on_first_page() {
        let app = Router::new().route(
            "/playlist/get",
            get(|| async { axum::Json(serde_json::json!({})) }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let err = c.get_qobuz_playlist_tracks(1).await.unwrap_err();
        match err {
            QobuzError::Api { status, body } => {
                assert_eq!(status, 502);
                assert!(body.contains("missing tracks field"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        srv.abort();
    }

    #[tokio::test]
    async fn sync_merges_owned_and_subscribed_and_skips_inaccessible_playlists() {
        let app = Router::new()
            .route(
                "/playlist/getUserPlaylists",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    if q.get("filter").map(String::as_str) == Some("owner") {
                        axum::Json(serde_json::json!({"playlists": {"total": 1, "items": [
                            {"id": 1, "name": " Owned ", "description": " d ",
                             "images300": ["https://img/300.jpg"], "images150": ["https://img/150.jpg"]}
                        ]}}))
                    } else {
                        axum::Json(serde_json::json!({"playlists": {"total": 2, "items": [
                            {"id": 1, "name": " Owned "},
                            {"id": 2, "name": "Followed", "image_rectangle": ["https://img/rect.jpg"]}
                        ]}}))
                    }
                }),
            )
            .route(
                "/playlist/get",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    match q.get("playlist_id").map(String::as_str) {
                        Some("1") => axum::Json(serde_json::json!({"tracks": {"total": 1, "items": [
                            {"playlist_track_id": 11, "id": 5, "title": "Song", "duration": 100}
                        ]}}))
                        .into_response(),
                        _ => (StatusCode::FORBIDDEN, "no access").into_response(),
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let synced = c.sync_user_playlists().await.unwrap();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].name, "Owned");
        assert_eq!(synced[0].description, "d");
        assert!(
            synced[0].artwork_url.is_empty(),
            "a private playlist must not expose its cover"
        );
        assert!(!synced[0].is_read_only);
        assert_eq!(synced[0].tracks.len(), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn sync_fails_when_first_playlist_page_lacks_playlists_field() {
        let app = Router::new().route(
            "/playlist/getUserPlaylists",
            get(|| async { axum::Json(serde_json::json!({})) }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let err = c.sync_user_playlists().await.unwrap_err();
        match err {
            QobuzError::Api { status, body } => {
                assert_eq!(status, 502);
                assert!(body.contains("missing playlists field"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        srv.abort();
    }

    #[tokio::test]
    async fn match_track_id_short_circuits_on_isrc() {
        let app = Router::new().route(
            "/catalog/search",
            get(|| async {
                axum::Json(serde_json::json!({
                    "tracks": {"items": [
                        {"id": 777, "title": "Take Five", "isrc": "us-at2-15-01950",
                         "duration": 320, "performer": {"name": "Dave Brubeck"}}
                    ]}
                }))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let id = c
            .match_track_id("Dave Brubeck", "Take Five", "US-AT2-15-01950", "", 320)
            .await
            .unwrap();
        assert_eq!(id, Some(777));
        srv.abort();
    }
}
