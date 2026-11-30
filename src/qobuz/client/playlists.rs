use std::collections::HashSet;

use serde::Deserialize;

use crate::library::Track;

use super::Client;
use crate::qobuz::types::{QTrack, QobuzError, Result, norm_match_key};

#[derive(Debug, Clone)]
pub struct QobuzSyncedPlaylistTrack {
    pub playlist_track_id: i64,
    pub track: Track,
}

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

#[derive(Debug, Default, Deserialize)]
struct QPlaylistMeta {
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
    images: Vec<String>,
    #[serde(default)]
    image_rectangle: Vec<String>,
}

impl QPlaylistMeta {
    fn best_artwork(&self) -> String {
        for list in [&self.images300, &self.images, &self.image_rectangle] {
            if let Some(u) = list.iter().find(|s| !s.trim().is_empty()) {
                return u.trim().to_string();
            }
        }
        String::new()
    }
}

#[derive(Debug, Default, Deserialize)]
struct QPlaylistsWrap {
    #[serde(default)]
    total: i32,
    #[serde(default)]
    items: Vec<QPlaylistMeta>,
}

#[derive(Debug, Default, Deserialize)]
struct QUserPlaylistsResp {
    #[serde(default)]
    playlists: Option<QPlaylistsWrap>,
}

#[derive(Debug, Default, Deserialize)]
struct QPlaylistTrackItem {
    #[serde(default)]
    playlist_track_id: i64,
    #[serde(flatten)]
    track: QTrack,
}

#[derive(Debug, Default, Deserialize)]
struct QPlaylistTracksWrap {
    #[serde(default)]
    total: i32,
    #[serde(default)]
    items: Vec<QPlaylistTrackItem>,
}

#[derive(Debug, Default, Deserialize)]
struct QPlaylistGetResp {
    #[serde(default)]
    tracks: Option<QPlaylistTracksWrap>,
}

impl Client {
    async fn fetch_user_playlists_by_filter(&self, filter: &str) -> Result<Vec<QPlaylistMeta>> {
        const PAGE_SIZE: i32 = 500;
        const MAX_PAGES: usize = 20;
        let mut out = Vec::new();
        let mut offset = 0;
        for _ in 0..MAX_PAGES {
            let lim_s = PAGE_SIZE.to_string();
            let off_s = offset.to_string();
            let resp: QUserPlaylistsResp = self
                .get_json(
                    "/playlist/getUserPlaylists",
                    &[("filter", filter), ("limit", &lim_s), ("offset", &off_s)],
                    true,
                )
                .await?;
            let wrap = resp.playlists.unwrap_or_default();
            let count = wrap.items.len() as i32;
            out.extend(wrap.items.into_iter().filter(|p| p.id > 0));
            if count < PAGE_SIZE || (wrap.total > 0 && out.len() as i32 >= wrap.total) {
                break;
            }
            offset += PAGE_SIZE;
        }
        Ok(out)
    }

    pub async fn get_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
    ) -> Result<Vec<QobuzSyncedPlaylistTrack>> {
        self.require_auth()?;
        const PAGE_SIZE: i32 = 500;
        const MAX_PAGES: usize = 20;
        let pid_s = playlist_id.to_string();
        let mut out = Vec::new();
        let mut offset = 0;

        for _ in 0..MAX_PAGES {
            let lim_s = PAGE_SIZE.to_string();
            let off_s = offset.to_string();
            let resp: QPlaylistGetResp = self
                .get_json(
                    "/playlist/get",
                    &[
                        ("playlist_id", &pid_s),
                        ("extra", "tracks"),
                        ("limit", &lim_s),
                        ("offset", &off_s),
                    ],
                    true,
                )
                .await?;
            let wrap = resp.tracks.unwrap_or_default();
            let count = wrap.items.len() as i32;
            for item in wrap.items {
                if item.track.id <= 0 {
                    continue;
                }
                let track = item.track.to_library_track(None);
                out.push(QobuzSyncedPlaylistTrack {
                    playlist_track_id: item.playlist_track_id,
                    track,
                });
            }
            if count < PAGE_SIZE || (wrap.total > 0 && out.len() as i32 >= wrap.total) {
                break;
            }
            offset += PAGE_SIZE;
        }
        Ok(out)
    }

    pub async fn sync_user_playlists(&self) -> Result<Vec<QobuzSyncedPlaylist>> {
        self.require_auth()?;
        let owned = self.fetch_user_playlists_by_filter("owner").await?;
        let subscribed = self
            .fetch_user_playlists_by_filter("subscriber")
            .await
            .unwrap_or_default();

        let mut seen = HashSet::new();
        let mut metas: Vec<(QPlaylistMeta, bool)> = Vec::new();
        for p in owned {
            if seen.insert(p.id) {
                metas.push((p, false));
            }
        }
        for p in subscribed {
            if seen.insert(p.id) {
                metas.push((p, true));
            }
        }

        let mut synced = Vec::with_capacity(metas.len());
        for (meta, is_read_only) in metas {
            let tracks = match self.get_qobuz_playlist_tracks(meta.id).await {
                Ok(t) => t,
                Err(QobuzError::NotFound) => continue,
                Err(e) => return Err(e),
            };
            synced.push(QobuzSyncedPlaylist {
                id: meta.id,
                name: meta.name.trim().to_string(),
                description: meta.description.trim().to_string(),
                artwork_url: meta.best_artwork(),
                is_read_only,
                created_at: meta.created_at,
                updated_at: meta.updated_at,
                tracks,
            });
        }
        Ok(synced)
    }

    pub async fn update_qobuz_playlist(
        &self,
        playlist_id: i64,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<()> {
        self.require_auth()?;
        let pid_s = playlist_id.to_string();
        let mut form: Vec<(&str, &str)> = vec![("playlist_id", &pid_s)];
        if let Some(n) = name {
            form.push(("name", n));
        }
        if let Some(d) = description {
            form.push(("description", d));
        }
        let _: serde_json::Value = self.post_form_json("/playlist/update", &form, true).await?;
        Ok(())
    }

    pub async fn delete_qobuz_playlist(&self, playlist_id: i64) -> Result<()> {
        self.require_auth()?;
        let pid_s = playlist_id.to_string();
        let _: serde_json::Value = self
            .post_form_json("/playlist/delete", &[("playlist_id", &pid_s)], true)
            .await?;
        Ok(())
    }

    pub async fn add_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
        track_ids: &[i64],
        no_duplicate: bool,
    ) -> Result<()> {
        self.require_auth()?;
        if track_ids.is_empty() {
            return Ok(());
        }
        let pid_s = playlist_id.to_string();
        let no_dup_s = if no_duplicate { "true" } else { "false" };
        // Qobuz recommends reasonable batches per addTracks call.
        for chunk in track_ids.chunks(100) {
            let ids_s = chunk
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let _: serde_json::Value = self
                .post_form_json(
                    "/playlist/addTracks",
                    &[
                        ("playlist_id", &pid_s),
                        ("track_ids", &ids_s),
                        ("no_duplicate", no_dup_s),
                    ],
                    true,
                )
                .await?;
        }
        Ok(())
    }

    pub async fn delete_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
        playlist_track_ids: &[i64],
    ) -> Result<()> {
        self.require_auth()?;
        if playlist_track_ids.is_empty() {
            return Ok(());
        }
        let pid_s = playlist_id.to_string();
        let ids_s = playlist_track_ids
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let _: serde_json::Value = self
            .post_form_json(
                "/playlist/deleteTracks",
                &[("playlist_id", &pid_s), ("playlist_track_ids", &ids_s)],
                true,
            )
            .await?;
        Ok(())
    }

    pub async fn move_qobuz_playlist_track(
        &self,
        playlist_id: i64,
        playlist_track_id: i64,
        insert_before: usize,
    ) -> Result<()> {
        self.require_auth()?;
        let pid_s = playlist_id.to_string();
        let ptid_s = playlist_track_id.to_string();
        let pos_s = insert_before.to_string();
        let _: serde_json::Value = self
            .post_form_json(
                "/playlist/updateTracksPosition",
                &[
                    ("playlist_id", &pid_s),
                    ("playlist_track_ids", &ptid_s),
                    ("insert_before", &pos_s),
                ],
                true,
            )
            .await?;
        Ok(())
    }

    /// Best-effort match of a local track (by artist + title) to a Qobuz track ID.
    pub async fn match_track_id(&self, artist: &str, title: &str) -> Result<Option<i64>> {
        let query = format!("{} {}", artist.trim(), title.trim());
        if query.trim().is_empty() {
            return Ok(None);
        }
        let want_artist = norm_match_key(artist);
        let want_title = norm_match_key(title);
        let res = self.search(&query, 10, 0).await?;
        let best = res.tracks.into_iter().find(|t| {
            let ta = norm_match_key(&t.artist);
            let tt = norm_match_key(&t.title);
            t.qobuz_track_id > 0
                && !want_title.is_empty()
                && (tt == want_title || tt.starts_with(&want_title))
                && (want_artist.is_empty()
                    || ta == want_artist
                    || ta.contains(&want_artist)
                    || want_artist.contains(&ta))
        });
        Ok(best.map(|t| t.qobuz_track_id))
    }
}
