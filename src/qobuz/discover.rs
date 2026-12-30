use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::library::{Album, SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, Track, normalize_isrc};

use super::client::Client;
use super::types::{
    Artist, DiscoverFeed, DiscoverGenre, DiscoverShelf, DiscoverShelfPage, QAlbum, QArtist,
    QDiscoverAlbum, QDiscoverAudioInfo, QImage, QTracksList, QobuzError, Result,
    convert_discover_albums, normalize_sample_rate_hz,
};

const DISCOVER_GENRES_TTL: Duration = Duration::from_secs(24 * 3600);
const DISCOVER_FEED_TTL: Duration = Duration::from_secs(15 * 60);
const DISCOVER_SIMILAR_TTL: Duration = Duration::from_secs(6 * 3600);

struct ShelfDef {
    slug: &'static str,
    title: &'static str,
    subtitle: &'static str,
    index_key: &'static str,
    discover_path: &'static str,
    featured_type: &'static str,
}

const DISCOVER_SHELF_DEFS: &[ShelfDef] = &[
    ShelfDef {
        slug: "new-releases",
        title: "New Releases",
        subtitle: "Fresh studio masters and this week's arrivals",
        index_key: "new_releases",
        discover_path: "/discover/newReleases",
        featured_type: "",
    },
    ShelfDef {
        slug: "most-streamed",
        title: "Most Streamed",
        subtitle: "Popular albums listeners are spinning right now",
        index_key: "most_streamed",
        discover_path: "",
        featured_type: "most-streamed",
    },
    ShelfDef {
        slug: "album-of-the-week",
        title: "Album of the Week",
        subtitle: "Weekly editorial spotlights",
        index_key: "album_of_the_week",
        discover_path: "/discover/albumOfTheWeek",
        featured_type: "",
    },
    ShelfDef {
        slug: "qobuzissims",
        title: "Qobuzissime",
        subtitle: "Standout recordings singled out by Qobuz editors",
        index_key: "qobuzissims",
        discover_path: "",
        featured_type: "qobuzissims",
    },
    ShelfDef {
        slug: "press-awards",
        title: "Press Awards",
        subtitle: "Critically acclaimed releases and award winners",
        index_key: "press_awards",
        discover_path: "",
        featured_type: "press-awards",
    },
    ShelfDef {
        slug: "ideal-discography",
        title: "Ideal Discography",
        subtitle: "Essential albums worth knowing inside and out",
        index_key: "ideal_discography",
        discover_path: "/discover/idealDiscography",
        featured_type: "",
    },
];

fn lookup_shelf_def(slug: &str) -> Option<&'static ShelfDef> {
    let norm = slug.trim().to_ascii_lowercase();
    DISCOVER_SHELF_DEFS.iter().find(|d| d.slug == norm)
}

fn normalize_genre_ids(ids: &[i64]) -> String {
    let mut cp: Vec<i64> = ids.iter().copied().filter(|&id| id > 0).collect();
    if cp.is_empty() {
        return String::new();
    }
    cp.sort_unstable();
    cp.dedup();
    cp.into_iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Unlike browsing, a daily edition needs positive evidence that all required
/// pages were read. Advance by the raw count, not by streamable or unique IDs.
pub(crate) struct ReleasePage {
    pub items: Vec<Album>,
    pub next_offset: Option<usize>,
    pub total: Option<usize>,
}

#[derive(Deserialize)]
struct ReleaseWire<T> {
    items: Vec<T>,
    has_more: Option<bool>,
    total: Option<usize>,
    offset: Option<usize>,
    count: Option<usize>,
    limit: Option<usize>,
}

const RELEASE_PAGE_SIZE: usize = 100;

impl<T> ReleaseWire<T> {
    fn valid(&self, offset: usize, expected_total: Option<usize>, chart: bool) -> bool {
        let n = self.items.len();
        let Some(end) = offset.checked_add(n) else {
            return false;
        };
        if n > RELEASE_PAGE_SIZE
            || self.offset.is_some_and(|v| v != offset)
            || self.count.is_some_and(|v| v != n)
            || self.limit.is_some_and(|v| v < n || v > RELEASE_PAGE_SIZE)
            || expected_total.is_some_and(|v| self.total != Some(v))
            || self.total.is_some_and(|v| v < end)
            || (chart && self.total.is_none())
            || (!chart && self.has_more.is_none())
        {
            return false;
        }
        let more = self.total.map_or(self.has_more == Some(true), |t| end < t);
        // A short page can be legitimate, but not when the provider itself
        // reports a larger page and promises further items.
        self.has_more.is_none_or(|v| v == more)
            && (!more || self.limit.is_none_or(|v| n == v))
            && (n > 0 || (!more && offset == 0))
    }
}

impl Client {
    pub(crate) async fn release_page(
        &self,
        slug: &str,
        offset: usize,
        expected_total: Option<usize>,
    ) -> Result<ReleasePage> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let def = lookup_shelf_def(slug).ok_or(QobuzError::NotFound)?;
        let limit = RELEASE_PAGE_SIZE.to_string();
        let start = offset.to_string();
        let mut params = vec![("limit", limit.as_str()), ("offset", start.as_str())];
        let page = match def.slug {
            "new-releases" => {
                let raw: ReleaseWire<QDiscoverAlbum> = self
                    .get_fresh_json_valid(
                        def.discover_path,
                        &params,
                        DISCOVER_FEED_TTL,
                        move |r: &ReleaseWire<QDiscoverAlbum>| {
                            r.valid(offset, expected_total, false)
                        },
                    )
                    .await?;
                ReleasePage {
                    items: self.discover_albums(&raw.items),
                    next_offset: (raw.has_more == Some(true)).then_some(offset + raw.items.len()),
                    total: raw.total,
                }
            }
            "most-streamed" => {
                #[derive(Deserialize)]
                struct Chart {
                    albums: ReleaseWire<QAlbum>,
                }
                params.push(("type", def.featured_type));
                let raw: Chart = self
                    .get_fresh_json_valid(
                        "/album/getFeatured",
                        &params,
                        DISCOVER_FEED_TTL,
                        move |r: &Chart| r.albums.valid(offset, expected_total, true),
                    )
                    .await?;
                let end = offset + raw.albums.items.len();
                ReleasePage {
                    items: raw
                        .albums
                        .items
                        .into_iter()
                        .filter(|qa| qa.streamable != Some(false) && !qa.id.is_empty())
                        .map(|qa| self.public_album(qa.to_library_album(false)))
                        .collect(),
                    next_offset: raw.albums.total.is_some_and(|t| end < t).then_some(end),
                    total: raw.albums.total,
                }
            }
            _ => return Err(QobuzError::NotFound),
        };
        self.check_catalog_generation(generation)?;
        self.require_auth()?;
        Ok(page)
    }
}

impl Client {
    pub async fn genres(&self) -> Result<Vec<DiscoverGenre>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            genres: GenresList,
        }
        #[derive(Default, Deserialize)]
        struct GenresList {
            #[serde(default)]
            items: Vec<GenreItem>,
        }
        #[derive(Deserialize)]
        struct GenreItem {
            #[serde(default)]
            id: i64,
            #[serde(default)]
            name: String,
        }
        let resp: Resp = self
            .get_cached_json("/genre/list", &[], DISCOVER_GENRES_TTL)
            .await?;
        let genres = resp
            .genres
            .items
            .into_iter()
            .filter_map(|g| {
                let name = g.name.trim().to_string();
                if g.id > 0 && !name.is_empty() {
                    Some(DiscoverGenre { id: g.id, name })
                } else {
                    None
                }
            })
            .collect();
        self.check_catalog_generation(generation)?;
        Ok(genres)
    }

    pub async fn discover(&self, genre_ids: &[i64]) -> Result<DiscoverFeed> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let genre_param = normalize_genre_ids(genre_ids);
        let mut params = Vec::new();
        if !genre_param.is_empty() {
            params.push(("genre_ids", genre_param.as_str()));
        }

        #[derive(Deserialize)]
        struct ContainerData {
            #[serde(default)]
            has_more: bool,
            #[serde(default)]
            items: Option<serde_json::Value>,
        }
        #[derive(Deserialize)]
        struct Container {
            #[serde(default)]
            data: Option<ContainerData>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            containers: HashMap<String, Container>,
        }

        let resp: Resp = self
            .get_cached_json("/discover/index", &params, DISCOVER_FEED_TTL)
            .await?;

        self.check_catalog_generation(generation)?;
        let genres = self.genres().await.unwrap_or_default();
        let mut shelves = Vec::with_capacity(DISCOVER_SHELF_DEFS.len());
        for def in DISCOVER_SHELF_DEFS {
            let Some(container) = resp.containers.get(def.index_key) else {
                continue;
            };
            let Some(data) = &container.data else {
                continue;
            };
            let Some(items_val) = &data.items else {
                continue;
            };
            let Ok(raw_items) = serde_json::from_value::<Vec<QDiscoverAlbum>>(items_val.clone())
            else {
                continue;
            };
            let albums = self.discover_albums(&raw_items);
            if albums.is_empty() {
                continue;
            }
            let has_more = data.has_more || albums.len() >= 10;
            shelves.push(DiscoverShelf {
                slug: def.slug.into(),
                title: def.title.into(),
                subtitle: def.subtitle.into(),
                items: albums,
                has_more,
            });
        }
        self.check_catalog_generation(generation)?;
        self.require_auth()?;
        Ok(DiscoverFeed { genres, shelves })
    }

    fn discover_albums(&self, items: &[QDiscoverAlbum]) -> Vec<Album> {
        convert_discover_albums(items)
            .into_iter()
            .map(|album| self.public_album(album))
            .collect()
    }

    pub async fn discover_shelf(
        &self,
        slug: &str,
        genre_ids: &[i64],
        limit: i32,
        offset: i32,
    ) -> Result<DiscoverShelfPage> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let def = lookup_shelf_def(slug).ok_or(QobuzError::NotFound)?;
        let limit = if limit <= 0 { 24 } else { limit.min(100) };
        let offset = offset.max(0);
        let genre_param = normalize_genre_ids(genre_ids);
        let lim_s = limit.to_string();
        let off_s = offset.to_string();

        if !def.discover_path.is_empty() {
            let mut params = vec![("limit", lim_s.as_str()), ("offset", off_s.as_str())];
            if !genre_param.is_empty() {
                params.push(("genre_ids", genre_param.as_str()));
            }
            #[derive(Deserialize)]
            struct Resp {
                #[serde(default)]
                has_more: bool,
                #[serde(default)]
                items: Vec<QDiscoverAlbum>,
            }
            let resp: Resp = self
                .get_cached_json(def.discover_path, &params, DISCOVER_FEED_TTL)
                .await?;
            let raw_count = resp.items.len() as i32;
            let has_more = resp.has_more && raw_count > 0;
            let next_offset = if has_more {
                offset.saturating_add(raw_count)
            } else {
                0
            };
            self.check_catalog_generation(generation)?;
            Ok(DiscoverShelfPage {
                slug: def.slug.into(),
                title: def.title.into(),
                subtitle: def.subtitle.into(),
                items: self.discover_albums(&resp.items),
                has_more,
                total: 0,
                offset,
                next_offset,
                limit,
            })
        } else {
            let mut params = vec![
                ("limit", lim_s.as_str()),
                ("offset", off_s.as_str()),
                ("type", def.featured_type),
            ];
            if !genre_param.is_empty() {
                params.push(("genre_ids", genre_param.as_str()));
            }
            #[derive(Deserialize)]
            struct AlbumsWrap {
                #[serde(default)]
                total: i32,
                #[serde(default)]
                items: Vec<QAlbum>,
            }
            #[derive(Deserialize)]
            struct Resp {
                #[serde(default)]
                albums: Option<AlbumsWrap>,
            }
            let resp: Resp = self
                .get_cached_json("/album/getFeatured", &params, DISCOVER_FEED_TTL)
                .await?;
            let wrap = resp.albums.unwrap_or(AlbumsWrap {
                total: 0,
                items: Vec::new(),
            });
            let raw_count = wrap.items.len() as i32;
            let items: Vec<Album> = wrap
                .items
                .into_iter()
                .filter(|qa| qa.streamable != Some(false))
                .map(|qa| self.public_album(qa.to_library_album(false)))
                .collect();
            let has_more = raw_count > 0 && offset.saturating_add(raw_count) < wrap.total;
            let next_offset = if has_more {
                offset.saturating_add(raw_count)
            } else {
                0
            };
            self.check_catalog_generation(generation)?;
            Ok(DiscoverShelfPage {
                slug: def.slug.into(),
                title: def.title.into(),
                subtitle: def.subtitle.into(),
                items,
                has_more,
                total: wrap.total,
                offset,
                next_offset,
                limit,
            })
        }
    }

    pub async fn similar_albums(&self, album_id: &str, limit: i32) -> Result<Vec<Album>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let raw_id = album_id
            .trim()
            .strip_prefix("qobuz:")
            .unwrap_or(album_id.trim());
        if raw_id.is_empty() {
            return Err(QobuzError::NotFound);
        }
        let limit = if limit <= 0 { 12 } else { limit.min(50) };
        // Unlike artist similarity, /album/suggest takes a requested candidate
        // count (including the radio fan-out budget), not a discography page.
        let lim_s = limit.to_string();
        #[derive(Deserialize)]
        struct AlbumsWrap {
            #[serde(default)]
            items: Vec<QDiscoverAlbum>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            albums: Option<AlbumsWrap>,
        }
        let resp: Resp = self
            .get_cached_json(
                "/album/suggest",
                &[("album_id", raw_id), ("limit", &lim_s)],
                DISCOVER_SIMILAR_TTL,
            )
            .await?;
        let items = resp.albums.map(|w| w.items).unwrap_or_default();
        let mut out = self.discover_albums(&items);
        out.truncate(limit as usize);
        self.check_catalog_generation(generation)?;
        Ok(out)
    }

    pub async fn similar_artists(&self, artist_id: i64, limit: i32) -> Result<Vec<Artist>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        if artist_id <= 0 {
            return Err(QobuzError::NotFound);
        }
        let limit = if limit <= 0 { 12 } else { limit.min(50) };
        let aid_s = artist_id.to_string();
        #[derive(Deserialize)]
        struct ArtistsWrap {
            #[serde(default)]
            items: Vec<QArtist>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            artists: Option<ArtistsWrap>,
        }
        let resp: Resp = self
            .get_cached_json(
                "/artist/getSimilarArtists",
                &[("artist_id", &aid_s), ("limit", "50")],
                DISCOVER_SIMILAR_TTL,
            )
            .await?;
        let items = resp.artists.map(|w| w.items).unwrap_or_default();
        let artists = items
            .into_iter()
            .map(|qa| self.public_artist(qa.to_artist()))
            .filter(|a| a.id > 0 && !a.name.is_empty())
            .take(limit as usize)
            .collect();
        self.check_catalog_generation(generation)?;
        Ok(artists)
    }

    /// Calls Qobuz's `POST /dynamic/suggest` radio/autoplay endpoint.
    /// All four fields (`track_id`, `artist_id`, `genre_id`, `label_id`) are sent
    /// in `track_to_analyse`; omitting artist/genre/label causes Qobuz to ignore the seed.
    pub async fn dynamic_suggest(
        &self,
        seeds: &[DynamicSuggestSeed],
        listened_track_ids: &[i64],
        limit: i32,
    ) -> Result<Vec<Track>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let valid_seeds: Vec<&DynamicSuggestSeed> = seeds
            .iter()
            .filter(|s| s.track_id > 0 && s.artist_id > 0 && s.genre_id > 0 && s.label_id > 0)
            .collect();
        if valid_seeds.is_empty() {
            return Ok(Vec::new());
        }
        let limit = if limit <= 0 { 20 } else { limit.min(50) };
        #[derive(Serialize)]
        struct Req<'a> {
            limit: i32,
            listened_tracks_ids: &'a [i64],
            track_to_analyse: &'a [&'a DynamicSuggestSeed],
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            tracks: Option<QTracksList>,
        }
        let body = Req {
            limit,
            listened_tracks_ids: listened_track_ids,
            track_to_analyse: &valid_seeds,
        };
        let resp: Resp = self
            .dynamic_candidates(generation, serde_json::to_vec(&body)?)
            .await?;
        let items = resp.tracks.map(|t| t.items).unwrap_or_default();
        let tracks = items
            .into_iter()
            .filter(|qt| qt.id > 0)
            .map(|qt| self.public_track(qt.to_library_track(None)))
            .collect();
        self.check_catalog_generation(generation)?;
        Ok(tracks)
    }

    /// Calls Qobuz's dedicated `GET /radio/artist?artist_id=<id>` endpoint (~25 tracks, single request).
    pub async fn radio_artist(&self, artist_id: i64) -> Result<Vec<Track>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        if artist_id <= 0 {
            return Err(QobuzError::NotFound);
        }
        let aid = artist_id.to_string();
        self.fetch_radio_endpoint(generation, "/radio/artist", &[("artist_id", &aid)])
            .await
    }

    /// Calls Qobuz's dedicated `GET /radio/album?album_id=<id>` endpoint (~30 tracks, single request).
    pub async fn radio_album(&self, album_id: &str) -> Result<Vec<Track>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let raw_id = album_id
            .trim()
            .strip_prefix("qobuz:")
            .unwrap_or(album_id.trim());
        if raw_id.is_empty() {
            return Err(QobuzError::NotFound);
        }
        self.fetch_radio_endpoint(generation, "/radio/album", &[("album_id", raw_id)])
            .await
    }

    /// Calls Qobuz's dedicated `GET /radio/track?track_id=<id>` endpoint (~25-30 tracks, single request).
    pub async fn radio_track(&self, track_id: i64) -> Result<Vec<Track>> {
        let generation = self.auth_gen();
        self.require_auth()?;
        if track_id <= 0 {
            return Err(QobuzError::NotFound);
        }
        let tid = track_id.to_string();
        self.fetch_radio_endpoint(generation, "/radio/track", &[("track_id", &tid)])
            .await
    }

    async fn fetch_radio_endpoint(
        &self,
        generation: u64,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<Vec<Track>> {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            items: Vec<QRadioTrack>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            tracks: Option<Wrap>,
        }
        let resp: Resp = self
            .get_cached_json(path, params, DISCOVER_FEED_TTL)
            .await?;
        let items = resp.tracks.map(|w| w.items).unwrap_or_default();
        let tracks = items
            .into_iter()
            .filter(|t| t.id > 0)
            .map(QRadioTrack::into_library_track)
            .map(|track| self.public_track(track))
            .collect();
        self.check_catalog_generation(generation)?;
        Ok(tracks)
    }
}

#[derive(Default, Deserialize)]
struct QRadioArtist {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    roles: Vec<String>,
}

#[derive(Default, Deserialize)]
struct QRadioIdName {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
}

#[derive(Default, Deserialize)]
struct QRadioAlbum {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    image: QImage,
    #[serde(default)]
    genre: QRadioIdName,
    #[serde(default)]
    label: QRadioIdName,
}

#[derive(Default, Deserialize)]
struct QRadioTrack {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    isrc: String,
    #[serde(default)]
    duration: i32,
    #[serde(default)]
    parental_warning: bool,
    #[serde(default)]
    audio_info: QDiscoverAudioInfo,
    #[serde(default)]
    artists: Vec<QRadioArtist>,
    #[serde(default)]
    album: QRadioAlbum,
}

impl QRadioTrack {
    fn into_library_track(self) -> Track {
        let mut title = self.title.trim().to_string();
        let ver = self.version.trim();
        if !ver.is_empty() && !title.to_lowercase().contains(&ver.to_lowercase()) {
            title = format!("{title} ({ver})");
        }
        let primary = self
            .artists
            .iter()
            .find(|a| a.roles.iter().any(|r| r == "main-artist"))
            .or_else(|| self.artists.first());
        let artist_name = primary
            .map(|a| a.name.trim().to_string())
            .unwrap_or_default();
        let qobuz_artist_id = primary.map_or(0, |a| a.id);
        let album_id = if self.album.id.is_empty() {
            String::new()
        } else {
            format!("qobuz:{}", self.album.id)
        };
        Track {
            id: format!("qobuz:{}", self.id),
            source: SOURCE_QOBUZ.into(),
            source_type: SOURCE_TYPE_REMOTE.into(),
            provider: SOURCE_QOBUZ.into(),
            external_id: self.id.to_string(),
            qobuz_track_id: self.id,
            qobuz_artist_id,
            qobuz_genre_id: self.album.genre.id,
            qobuz_label_id: self.album.label.id,
            album_id,
            title,
            artist: artist_name.clone(),
            album_artist: artist_name,
            album: self.album.title.trim().to_string(),
            genre: self.album.genre.name.trim().to_string(),
            duration_sec: self.duration,
            artwork_url: self.album.image.best(),
            channels: 2,
            mime: "audio/flac".into(),
            ext: ".flac".into(),
            bit_depth: self.audio_info.maximum_bit_depth,
            sample_rate: normalize_sample_rate_hz(self.audio_info.maximum_sampling_rate),
            explicit: self.parental_warning,
            isrc: normalize_isrc(&self.isrc),
            available: true,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicSuggestSeed {
    pub track_id: i64,
    pub artist_id: i64,
    pub genre_id: i64,
    pub label_id: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qobuz::Config;
    use axum::extract::Query;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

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

    fn disc_album(id: &str, title: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "title": title,
            "artists": [
                {"name": "Side Person", "roles": ["associated-performer"]},
                {"name": "Main Person", "roles": ["main-artist"]}
            ],
            "genre": {"id": 80, "name": "Jazz"},
            "dates": {"original": "2020-05-01"},
            "audio_info": {"maximum_sampling_rate": 96.0, "maximum_bit_depth": 24},
            "rights": {"streamable": true}
        })
    }

    #[test]
    fn release_paging_requires_consistent_evidence() {
        use serde_json::json;
        let valid = |wire, offset, total, chart| {
            serde_json::from_value::<ReleaseWire<serde_json::Value>>(wire)
                .is_ok_and(|r| r.valid(offset, total, chart))
        };
        for wire in [
            json!({"items":[]}),
            json!({"has_more":false}),
            json!({"items":[], "has_more":true}),
            json!({"items":[{}], "has_more":false, "total":3}),
            json!({"items":[{}], "has_more":true, "total":1}),
            json!({"items":[{}], "has_more":true, "limit":100}),
            json!({"items":[{}], "has_more":false, "count":2}),
            json!({"items":[{}], "has_more":false, "offset":1}),
        ] {
            assert!(!valid(wire, 0, None, false));
        }
        for wire in [
            json!({"items":[{}]}),
            json!({"items":[], "total":2}),
            json!({"items":[{}], "total":0}),
            json!({"items":[{}], "total":2, "has_more":false}),
            json!({"items":[{}], "total":-1}),
        ] {
            assert!(!valid(wire, 0, None, true));
        }
        assert!(!valid(json!({"items":[{}], "total":3}), 1, Some(2), true));
        assert!(valid(json!({"items":[], "total":0}), 0, None, true));
        assert!(valid(json!({"items":[], "has_more":false}), 0, None, false));
    }

    #[test]
    fn lookup_shelf_def_normalizes_slug_and_rejects_unknown() {
        let def = lookup_shelf_def("  NEW-Releases ").unwrap();
        assert_eq!(def.slug, "new-releases");
        assert_eq!(def.discover_path, "/discover/newReleases");
        assert!(def.featured_type.is_empty());

        let featured = lookup_shelf_def("Most-Streamed").unwrap();
        assert_eq!(featured.index_key, "most_streamed");
        assert_eq!(featured.featured_type, "most-streamed");
        assert!(featured.discover_path.is_empty());

        assert!(lookup_shelf_def("no-such-shelf").is_none());
        assert!(lookup_shelf_def("").is_none());
    }

    #[test]
    fn normalize_genre_ids_sorts_dedups_and_filters_nonpositive() {
        assert_eq!(normalize_genre_ids(&[5, 1, 5, 0, -2, 3]), "1,3,5");
        assert_eq!(normalize_genre_ids(&[7]), "7");
        assert_eq!(normalize_genre_ids(&[]), "");
        assert_eq!(normalize_genre_ids(&[0, -1, -100]), "");
    }

    #[tokio::test]
    async fn genres_and_discover_feed_filter_items_and_cache_responses() {
        let genre_hits = Arc::new(AtomicUsize::new(0));
        let index_hits = Arc::new(AtomicUsize::new(0));
        let gh = Arc::clone(&genre_hits);
        let ih = Arc::clone(&index_hits);

        let app = Router::new()
            .route(
                "/genre/list",
                get(move || {
                    let hits = Arc::clone(&gh);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({
                            "genres": {"items": [
                                {"id": 80, "name": " Jazz "},
                                {"id": 0, "name": "Zero Id"},
                                {"id": 5, "name": "   "}
                            ]}
                        }))
                    }
                }),
            )
            .route(
                "/discover/index",
                get(move |Query(q): Query<HashMap<String, String>>| {
                    let hits = Arc::clone(&ih);
                    async move {
                        assert_eq!(q.get("genre_ids").map(String::as_str), Some("1,3"));
                        hits.fetch_add(1, Ordering::SeqCst);
                        let mut dup = disc_album("d1", "Album One");
                        dup["title"] = serde_json::json!("Duplicate");
                        Json(serde_json::json!({
                            "containers": {
                                "new_releases": {"data": {"has_more": false, "items": [
                                    disc_album("d1", "Album One"),
                                    {"id": "d2", "title": "AI", "ai_generated": true},
                                    {"id": "d3", "title": "Blocked", "rights": {"streamable": false}},
                                    dup
                                ]}},
                                "most_streamed": {},
                                "ideal_discography": {"data": {"has_more": true}},
                                "album_of_the_week": {"data": {"items": "not-an-array"}},
                                "qobuzissims": {"data": {"items": []}},
                                "press_awards": {"data": {"has_more": true, "items": [
                                    disc_album("p1", "Press Pick")
                                ]}}
                            }
                        }))
                    }
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let genres = c.genres().await.unwrap();
        assert_eq!(genres.len(), 1);
        assert_eq!(genres[0].id, 80);
        assert_eq!(genres[0].name, "Jazz");

        let feed = c.discover(&[3, 1, 1, -5]).await.unwrap();
        assert_eq!(feed.genres.len(), 1);
        let slugs: Vec<&str> = feed.shelves.iter().map(|s| s.slug.as_str()).collect();
        assert_eq!(slugs, ["new-releases", "press-awards"]);

        let nr = &feed.shelves[0];
        assert_eq!(nr.title, "New Releases");
        assert_eq!(nr.items.len(), 1);
        assert_eq!(nr.items[0].id, "qobuz:d1");
        assert_eq!(nr.items[0].title, "Album One");
        assert_eq!(nr.items[0].artist, "Main Person");
        assert_eq!(nr.items[0].year, 2020);
        assert_eq!(nr.items[0].max_sample_rate, 96000);
        assert!(!nr.has_more);
        assert!(feed.shelves[1].has_more);

        // Same normalized genre params -> served from cache, no extra HTTP hits.
        let again = c.discover(&[1, 3]).await.unwrap();
        assert_eq!(again.shelves.len(), 2);
        assert_eq!(index_hits.load(Ordering::SeqCst), 1);
        assert_eq!(genre_hits.load(Ordering::SeqCst), 1);

        srv.abort();
    }

    #[tokio::test]
    async fn discover_shelf_discover_path_clamps_and_paginates() {
        let app = Router::new().route(
            "/discover/newReleases",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                match q.get("offset").map(String::as_str) {
                    Some("0") => {
                        assert_eq!(q.get("limit").map(String::as_str), Some("24"));
                        assert!(!q.contains_key("genre_ids"));
                        Json(serde_json::json!({
                            "has_more": true,
                            "items": [disc_album("n1", "One"), disc_album("n2", "Two")]
                        }))
                    }
                    Some("2") => {
                        assert_eq!(q.get("limit").map(String::as_str), Some("100"));
                        // has_more must be false when the page came back empty.
                        Json(serde_json::json!({"has_more": true, "items": []}))
                    }
                    Some("5") => {
                        assert_eq!(q.get("genre_ids").map(String::as_str), Some("7"));
                        Json(serde_json::json!({"has_more": false, "items": []}))
                    }
                    other => panic!("unexpected offset {other:?}"),
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let page = c
            .discover_shelf(" New-Releases ", &[], 0, -3)
            .await
            .unwrap();
        assert_eq!(page.slug, "new-releases");
        assert_eq!(page.limit, 24);
        assert_eq!(page.offset, 0);
        assert_eq!(page.items.len(), 2);
        assert!(page.has_more);
        assert_eq!(page.next_offset, 2);
        assert_eq!(page.total, 0);

        let empty = c.discover_shelf("new-releases", &[], 500, 2).await.unwrap();
        assert_eq!(empty.limit, 100);
        assert_eq!(empty.offset, 2);
        assert!(empty.items.is_empty());
        assert!(!empty.has_more);
        assert_eq!(empty.next_offset, 0);

        // Genre filtering is forwarded on the discover path as well.
        let filtered = c.discover_shelf("new-releases", &[7], 10, 5).await.unwrap();
        assert!(filtered.items.is_empty());
        assert_eq!(filtered.offset, 5);

        assert!(matches!(
            c.discover_shelf("bogus", &[], 10, 0).await,
            Err(QobuzError::NotFound)
        ));

        srv.abort();
    }

    #[tokio::test]
    async fn discover_shelf_featured_path_filters_unstreamable_and_uses_total() {
        let app = Router::new().route(
            "/album/getFeatured",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("type").map(String::as_str), Some("most-streamed"));
                assert_eq!(q.get("limit").map(String::as_str), Some("24"));
                assert_eq!(q.get("offset").map(String::as_str), Some("0"));
                assert_eq!(q.get("genre_ids").map(String::as_str), Some("9"));
                Json(serde_json::json!({
                    "albums": {"total": 10, "items": [
                        {"id": "s1", "title": "Stream Me", "artist": {"id": 1, "name": "A"}, "streamable": true},
                        {"id": "s2", "title": "Blocked", "streamable": false},
                        {"id": "s3", "title": "Unknown Rights"}
                    ]}
                }))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let page = c.discover_shelf("most-streamed", &[9], 0, 0).await.unwrap();
        assert_eq!(page.slug, "most-streamed");
        assert_eq!(page.title, "Most Streamed");
        let ids: Vec<&str> = page.items.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["qobuz:s1", "qobuz:s3"]);
        assert_eq!(page.total, 10);
        // raw_count is 3 (pre-filter), so pagination advances past the filtered item.
        assert!(page.has_more);
        assert_eq!(page.next_offset, 3);
        let fixtures: serde_json::Value =
            serde_json::from_str(include_str!("../api/fixtures/responses.json")).unwrap();
        assert_eq!(
            serde_json::to_value(page).unwrap(),
            fixtures["filteredShelf"]
        );

        srv.abort();
    }

    #[tokio::test]
    async fn similar_albums_and_artists_strip_prefixes_clamp_limits_and_filter() {
        let app = Router::new()
            .route(
                "/album/suggest",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("album_id").map(String::as_str), Some("abc"));
                    match q.get("limit").map(String::as_str) {
                        Some("2") => Json(serde_json::json!({
                            "albums": {"items": [
                                disc_album("s1", "One"),
                                disc_album("s2", "Two"),
                                disc_album("s3", "Three")
                            ]}
                        })),
                        Some("12") => Json(serde_json::json!({"albums": null})),
                        other => panic!("unexpected limit {other:?}"),
                    }
                }),
            )
            .route(
                "/artist/getSimilarArtists",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("artist_id").map(String::as_str), Some("42"));
                    assert_eq!(q.get("limit").map(String::as_str), Some("50"));
                    Json(serde_json::json!({
                        "artists": {"items": [
                            {"id": 7, "name": " Seven "},
                            {"id": 0, "name": "Zero Id"},
                            {"id": 8, "name": "   "},
                            {"id": 9, "name": "Nine"}
                        ]}
                    }))
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let albums = c.similar_albums(" qobuz:abc ", 2).await.unwrap();
        assert_eq!(albums.len(), 2);
        assert_eq!(albums[0].id, "qobuz:s1");
        assert_eq!(albums[1].id, "qobuz:s2");

        // limit <= 0 defaults to 12; null albums wrapper yields an empty list.
        assert!(c.similar_albums("qobuz:abc", 0).await.unwrap().is_empty());
        assert!(matches!(
            c.similar_albums("   ", 5).await,
            Err(QobuzError::NotFound)
        ));
        assert!(matches!(
            c.similar_albums("qobuz:", 5).await,
            Err(QobuzError::NotFound)
        ));

        let artists = c.similar_artists(42, 500).await.unwrap();
        assert_eq!(artists.len(), 2);
        assert_eq!(c.similar_artists(42, 1).await.unwrap().len(), 1);
        assert_eq!(artists[0].id, 7);
        assert_eq!(artists[0].name, "Seven");
        assert!(matches!(
            c.similar_artists(0, 5).await,
            Err(QobuzError::NotFound)
        ));

        srv.abort();
    }

    fn suggest_seed() -> DynamicSuggestSeed {
        DynamicSuggestSeed {
            track_id: 123456,
            artist_id: 2,
            genre_id: 3,
            label_id: 4,
        }
    }

    #[tokio::test]
    async fn dynamic_suggest_shares_only_matching_fresh_account_candidates() {
        use crate::cache::{Cache, CacheOptions};
        use std::sync::atomic::AtomicI64;

        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new().route(
            "/dynamic/suggest",
            post(move || async move {
                let id = 1 + counter.fetch_add(1, Ordering::SeqCst);
                Json(serde_json::json!({"tracks":{"items":[{"id":id}]}}))
            }),
        );
        let (base_url, srv) = spawn_mock(app).await;
        let clock = Arc::new(AtomicI64::new(1_000));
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
            base_url,
            app_id: "100".into(),
            auth_token: "first".into(),
            cache: Some(cache),
            ..Default::default()
        });
        let seeds = [suggest_seed()];
        let fetch = || c.dynamic_suggest(&seeds, &[654321], 10);
        let (a, b, d, e) = tokio::join!(fetch(), fetch(), fetch(), fetch());
        for response in [a, b, d, e] {
            assert_eq!(response.unwrap()[0].id, "qobuz:1");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        clock.fetch_add(299_999, Ordering::SeqCst);
        assert_eq!(fetch().await.unwrap()[0].id, "qobuz:1");
        let stats = c.metadata_cache_stats();
        let dynamic = &stats["operations"]["dynamic"];
        assert_eq!(dynamic["joinedFlights"], 3);
        assert_eq!(dynamic["upstreamAttempts"], 1);
        assert_eq!(dynamic["freshHits"], 1);
        assert!(!stats.to_string().contains("654321"));
        clock.fetch_add(1, Ordering::SeqCst);
        assert_eq!(fetch().await.unwrap()[0].id, "qobuz:2");
        c.dynamic_suggest(&seeds, &[654321], 11).await.unwrap();
        c.dynamic_suggest(&seeds, &[654322], 10).await.unwrap();
        let other = [DynamicSuggestSeed {
            label_id: 9,
            ..suggest_seed()
        }];
        c.dynamic_suggest(&other, &[654321], 10).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 5);
        c.set_credentials("100", "sec", "second");
        assert_eq!(fetch().await.unwrap()[0].id, "qobuz:6");
        srv.abort();
    }

    #[tokio::test]
    async fn dynamic_suggest_backs_off_malformed_responses_but_caches_confirmed_empty() {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = Router::new().route(
            "/dynamic/suggest",
            post(move || async move {
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    Json(serde_json::json!({"tracks":{}}))
                } else {
                    Json(serde_json::json!({"tracks":{"items":[]}}))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let seeds = [suggest_seed()];
        assert!(c.dynamic_suggest(&seeds, &[], 10).await.is_err());
        assert!(matches!(
            c.dynamic_suggest(&seeds, &[], 10).await,
            Err(QobuzError::RateLimited)
        ));
        for _ in 0..2 {
            assert!(
                c.dynamic_suggest(&seeds, &[1], 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn dynamic_suggest_drops_late_response_after_account_change() {
        let started = Arc::new(tokio::sync::Notify::new());
        let ready = started.clone();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let app = Router::new().route(
            "/dynamic/suggest",
            post(move || async move {
                ready.notify_one();
                gate.notified().await;
                Json(serde_json::json!({"tracks":{"items":[{"id":1}]}}))
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);
        let seeds = [DynamicSuggestSeed {
            track_id: 1,
            artist_id: 2,
            genre_id: 3,
            label_id: 4,
        }];
        let (_, result) = tokio::join!(
            async {
                started.notified().await;
                c.logout();
                release.notify_one();
            },
            c.dynamic_suggest(&seeds, &[], 1)
        );
        assert!(matches!(result, Err(QobuzError::Unauthenticated)));
        srv.abort();
    }

    #[tokio::test]
    async fn dynamic_suggest_filters_invalid_seeds_and_posts_full_body() {
        let bodies: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_c = Arc::clone(&bodies);
        let app = Router::new().route(
            "/dynamic/suggest",
            post(move |Json(body): Json<serde_json::Value>| {
                let bodies = Arc::clone(&bodies_c);
                async move {
                    bodies.lock().unwrap().push(body);
                    Json(serde_json::json!({
                        "tracks": {"items": [
                            {"id": 100, "title": "Suggested", "duration": 100,
                             "performer": {"id": 2, "name": "A"},
                             "album": {"id": "al", "title": "AL",
                                       "artist": {"id": 2, "name": "A"},
                                       "genre": {"id": 3, "name": "G"},
                                       "label": {"id": 4, "name": "L"}}},
                            {"id": 0, "title": "Invalid"}
                        ]}
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let valid = DynamicSuggestSeed {
            track_id: 1,
            artist_id: 2,
            genre_id: 3,
            label_id: 4,
        };
        let invalid = DynamicSuggestSeed {
            track_id: 5,
            artist_id: 0,
            genre_id: 3,
            label_id: 4,
        };

        let tracks = c
            .dynamic_suggest(&[valid.clone(), invalid], &[9, 9], 0)
            .await
            .unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "qobuz:100");
        assert_eq!(tracks[0].qobuz_genre_id, 3);
        assert_eq!(tracks[0].qobuz_label_id, 4);

        {
            let bodies = bodies.lock().unwrap();
            assert_eq!(bodies.len(), 1);
            assert_eq!(bodies[0]["limit"], 20);
            assert_eq!(bodies[0]["listened_tracks_ids"], serde_json::json!([9, 9]));
            let seeds = bodies[0]["track_to_analyse"].as_array().unwrap();
            assert_eq!(seeds.len(), 1);
            assert_eq!(seeds[0]["track_id"], 1);
            assert_eq!(seeds[0]["artist_id"], 2);
            assert_eq!(seeds[0]["genre_id"], 3);
            assert_eq!(seeds[0]["label_id"], 4);
        }

        // limit clamps to 50.
        let _ = c.dynamic_suggest(&[valid], &[9, 9], 500).await.unwrap();
        assert_eq!(bodies.lock().unwrap()[1]["limit"], 50);

        // All-invalid seeds short-circuit without any HTTP request.
        let none = c
            .dynamic_suggest(
                &[DynamicSuggestSeed {
                    track_id: 5,
                    artist_id: 0,
                    genre_id: 3,
                    label_id: 4,
                }],
                &[],
                10,
            )
            .await
            .unwrap();
        assert!(none.is_empty());
        assert_eq!(bodies.lock().unwrap().len(), 2);

        srv.abort();
    }

    #[tokio::test]
    async fn radio_endpoints_convert_tracks_and_validate_ids() {
        let app = Router::new()
            .route(
                "/radio/artist",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("artist_id").map(String::as_str), Some("42"));
                    Json(serde_json::json!({
                        "tracks": {"items": [
                            {"id": 11, "title": "Song", "version": "Live", "duration": 200,
                             "isrc": "us-bjn-09-20070", "parental_warning": true,
                             "audio_info": {"maximum_bit_depth": 24, "maximum_sampling_rate": 96.0},
                             "artists": [
                                 {"id": 5, "name": "Feat", "roles": ["associated-performer"]},
                                 {"id": 6, "name": " Main ", "roles": ["main-artist"]}
                             ],
                             "album": {"id": "al1", "title": " Album ",
                                       "image": {"large": "https://img.example/1.jpg"},
                                       "genre": {"id": 3, "name": "Jazz"},
                                       "label": {"id": 4, "name": "Lbl"}}},
                            {"id": 12, "title": "Song (Live)", "version": "Live",
                             "artists": [{"id": 7, "name": "First"}]},
                            {"id": 0, "title": "Invalid"}
                        ]}
                    }))
                }),
            )
            .route(
                "/radio/album",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("album_id").map(String::as_str), Some("abc"));
                    Json(serde_json::json!({"tracks": null}))
                }),
            )
            .route(
                "/radio/track",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("track_id").map(String::as_str), Some("13"));
                    Json(serde_json::json!({
                        "tracks": {"items": [{"id": 13, "title": "Seedish", "duration": 60}]}
                    }))
                }),
            );
        let (base, srv) = spawn_mock(app).await;
        let c = mock_client(base);

        let tracks = c.radio_artist(42).await.unwrap();
        assert_eq!(tracks.len(), 2);
        let t = &tracks[0];
        assert_eq!(t.id, "qobuz:11");
        assert_eq!(t.title, "Song (Live)");
        assert_eq!(t.artist, "Main");
        assert_eq!(t.album_artist, "Main");
        assert_eq!(t.qobuz_artist_id, 6);
        assert_eq!(t.qobuz_genre_id, 3);
        assert_eq!(t.qobuz_label_id, 4);
        assert_eq!(t.album_id, "qobuz:al1");
        assert_eq!(t.album, "Album");
        assert_eq!(t.genre, "Jazz");
        assert_eq!(t.isrc, "USBJN0920070");
        assert_eq!(t.sample_rate, 96000);
        assert_eq!(t.bit_depth, 24);
        assert!(t.explicit);
        assert!(t.available);
        // Version already present in title is not duplicated; first artist is the fallback.
        assert_eq!(tracks[1].title, "Song (Live)");
        assert_eq!(tracks[1].artist, "First");
        assert_eq!(tracks[1].album_id, "");

        assert!(c.radio_album(" qobuz:abc ").await.unwrap().is_empty());
        let seeded = c.radio_track(13).await.unwrap();
        assert_eq!(seeded.len(), 1);
        assert_eq!(seeded[0].id, "qobuz:13");

        assert!(matches!(c.radio_artist(0).await, Err(QobuzError::NotFound)));
        assert!(matches!(
            c.radio_album("  ").await,
            Err(QobuzError::NotFound)
        ));
        assert!(matches!(c.radio_track(-1).await, Err(QobuzError::NotFound)));

        srv.abort();
    }

    #[tokio::test]
    async fn discover_methods_require_auth() {
        let c = Client::new(Config::default());
        assert!(matches!(c.genres().await, Err(QobuzError::Unauthenticated)));
        assert!(matches!(
            c.discover(&[]).await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.discover_shelf("new-releases", &[], 10, 0).await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.similar_albums("abc", 5).await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.similar_artists(42, 5).await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.dynamic_suggest(&[], &[], 5).await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.radio_artist(42).await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.radio_album("abc").await,
            Err(QobuzError::Unauthenticated)
        ));
        assert!(matches!(
            c.radio_track(42).await,
            Err(QobuzError::Unauthenticated)
        ));
    }
}
