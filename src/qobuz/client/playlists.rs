use std::collections::HashSet;

use serde::Deserialize;

use crate::library::{Track, normalize_isrc};

use super::{Client, strip_bracketed_suffix};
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

#[derive(Deserialize, Default)]
struct UserPlaylistsResp {
    #[serde(default)]
    playlists: Option<UserPlaylistsList>,
}

#[derive(Deserialize, Default)]
struct UserPlaylistsList {
    #[serde(default)]
    total: usize,
    #[serde(default)]
    items: Vec<QPlaylistMeta>,
}

#[derive(Deserialize, Default, Clone)]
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
    images150: Vec<String>,
    #[serde(default)]
    image_rectangle: Vec<String>,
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
    tracks: Option<PlaylistTracksList>,
}

#[derive(Deserialize, Default)]
struct PlaylistTracksList {
    #[serde(default)]
    total: usize,
    #[serde(default)]
    items: Vec<QPlaylistTrack>,
}

#[derive(Deserialize, Default)]
struct QPlaylistTrack {
    #[serde(default)]
    playlist_track_id: i64,
    #[serde(flatten)]
    track: QTrack,
}

impl Client {
    async fn fetch_user_playlists_by_filter(
        &self,
        filter: Option<&str>,
    ) -> Result<Vec<QPlaylistMeta>> {
        let mut out = Vec::new();
        let mut offset = 0usize;
        for page in 0..MAX_PLAYLIST_PAGES {
            let lim = PAGE_SIZE.to_string();
            let off = offset.to_string();
            let mut params: Vec<(&str, &str)> = vec![("limit", &lim), ("offset", &off)];
            if let Some(f) = filter {
                params.push(("filter", f));
            }
            let resp: UserPlaylistsResp = self
                .get_json("/playlist/getUserPlaylists", &params, true)
                .await?;
            let Some(wrap) = resp.playlists else {
                if page == 0 {
                    return Err(QobuzError::Api {
                        status: 502,
                        body: "qobuz getUserPlaylists response missing playlists field".into(),
                    });
                }
                break;
            };
            let count = wrap.items.len();
            out.extend(wrap.items);
            offset += count;
            if count == 0
                || (wrap.total > 0 && out.len() >= wrap.total)
                || (wrap.total == 0 && count < PAGE_SIZE)
            {
                break;
            }
        }
        Ok(out)
    }

    pub async fn get_qobuz_playlist_tracks(
        &self,
        playlist_id: i64,
    ) -> Result<Vec<QobuzSyncedPlaylistTrack>> {
        let mut out = Vec::new();
        let mut seen_ptids = HashSet::new();
        let mut cached = Vec::new();
        let mut offset = 0usize;
        let pid = playlist_id.to_string();
        for page in 0..MAX_PLAYLIST_PAGES {
            let lim = PAGE_SIZE.to_string();
            let off = offset.to_string();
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
                .await?;
            let Some(wrap) = resp.tracks else {
                if page == 0 {
                    return Err(QobuzError::Api {
                        status: 502,
                        body: "qobuz playlist/get response missing tracks field".into(),
                    });
                }
                break;
            };
            let count = wrap.items.len();
            for item in wrap.items {
                if item.track.id <= 0 {
                    continue;
                }
                if item.playlist_track_id > 0 && !seen_ptids.insert(item.playlist_track_id) {
                    continue;
                }
                let tr = item.track.to_library_track(None);
                cached.push(tr.clone());
                out.push(QobuzSyncedPlaylistTrack {
                    playlist_track_id: item.playlist_track_id,
                    track: tr,
                });
            }
            offset += count;
            if count == 0
                || (wrap.total > 0 && offset >= wrap.total)
                || (wrap.total == 0 && count < PAGE_SIZE)
            {
                break;
            }
        }
        if !cached.is_empty() {
            self.cache_tracks(&cached);
        }
        Ok(out)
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
                artwork_url: meta.best_artwork(),
                is_read_only,
                created_at: meta.created_at,
                updated_at: meta.updated_at,
                tracks,
            });
        }
        Ok(synced)
    }

    async fn post_playlist_form(&self, path: &str, fields: Vec<(String, String)>) -> Result<()> {
        self.require_auth()?;
        let borrowed: Vec<(&str, &str)> = fields
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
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
        self.post_playlist_form("/playlist/update", fields).await?;
        Ok(())
    }

    pub async fn delete_qobuz_playlist(&self, playlist_id: i64) -> Result<()> {
        self.post_playlist_form(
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
            self.post_playlist_form("/playlist/addTracks", fields)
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
