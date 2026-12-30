use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::library::{Album, SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, Track};

use super::{
    ALBUM_CACHE_TTL, ARTIST_CACHE_TTL, Client, MAX_URL_CACHE_ENTRIES, SEARCH_CACHE_TTL,
    cache_key_for_req, sign_file_url,
};
use crate::qobuz::types::{
    Artist, ArtistDetail, QAlbum, QArtist, QDiscoverAudioInfo, QDiscoverRights, QImage, QTrack,
    QobuzError, Result, SearchResult, StreamInfo, clamp_format, decode_qobuz_json,
    is_primary_artist_album_or_ep, norm_match_key, normalize_sample_rate_hz,
};

#[derive(Default)]
struct ArtistPageExtras {
    tracks: Vec<Track>,
    portrait_url: String,
    similar_artists: Vec<Artist>,
}

impl Client {
    pub async fn search(&self, query: &str, limit: i32, offset: i32) -> Result<SearchResult> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResult::default());
        }
        self.require_auth()?;
        let limit = if limit <= 0 || limit > 100 { 25 } else { limit };
        let offset = offset.max(0);
        let auth_gen = self.auth_gen.load(Ordering::Relaxed);
        let lim_s = limit.to_string();
        let off_s = offset.to_string();

        #[derive(Deserialize)]
        struct ArtistsWrap {
            #[serde(default)]
            items: Vec<QArtist>,
        }
        #[derive(Deserialize)]
        struct TracksWrap {
            #[serde(default)]
            items: Vec<QTrack>,
        }
        #[derive(Deserialize)]
        struct AlbumsWrap {
            #[serde(default)]
            items: Vec<QAlbum>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            artists: Option<ArtistsWrap>,
            #[serde(default)]
            tracks: Option<TracksWrap>,
            #[serde(default)]
            albums: Option<AlbumsWrap>,
        }

        let resp: Resp = self
            .get_cached_json(
                "/catalog/search",
                &[("query", query), ("limit", &lim_s), ("offset", &off_s)],
                SEARCH_CACHE_TTL,
            )
            .await?;

        let artists: Vec<Artist> = resp
            .artists
            .map(|w| w.items)
            .unwrap_or_default()
            .into_iter()
            .filter(|qa| qa.id > 0 && !qa.name.trim().is_empty())
            .map(|qa| qa.to_artist())
            .collect();
        let tracks: Vec<Track> = resp
            .tracks
            .map(|w| w.items)
            .unwrap_or_default()
            .into_iter()
            .map(|qt| qt.to_library_track(None))
            .collect();
        let albums: Vec<Album> = resp
            .albums
            .map(|w| w.items)
            .unwrap_or_default()
            .into_iter()
            .filter(|qa| qa.streamable != Some(false))
            .map(|qa| qa.to_library_album(false))
            .collect();

        if self.auth_gen.load(Ordering::Relaxed) == auth_gen {
            for a in &artists {
                self.cache_artist_name(&a.name, a.id, false);
            }
            self.cache_tracks(&tracks);
        }

        Ok(SearchResult {
            artists,
            tracks,
            albums,
            playlists: Vec::new(),
        })
    }

    pub async fn get_album(&self, album_id: &str) -> Result<Album> {
        let generation = self.auth_gen();
        self.require_auth()?;
        let raw_id = album_id
            .trim()
            .strip_prefix("qobuz:")
            .unwrap_or(album_id.trim());
        if raw_id.is_empty() {
            return Err(QobuzError::NotFound);
        }
        let qa: QAlbum = self
            .get_cached_json_valid(
                "/album/get",
                &[("album_id", raw_id), ("limit", "500")],
                ALBUM_CACHE_TTL,
                |a: &QAlbum| !a.id.is_empty() && !a.tracks.items.is_empty(),
            )
            .await
            .map_err(|e| match e {
                QobuzError::Api { status: 404, .. } => QobuzError::NotFound,
                other => other,
            })?;
        if qa.id.is_empty() {
            return Err(QobuzError::NotFound);
        }
        let alb = qa.to_library_album(true);
        self.cache_session_tracks(generation, &alb.tracks)?;
        Ok(alb)
    }

    pub async fn get_track(&self, track_id: i64) -> Result<Track> {
        self.require_auth()?;
        if track_id <= 0 {
            return Err(QobuzError::NotFound);
        }
        let tid_s = track_id.to_string();
        let qt: QTrack = self
            .get_cached_json("/track/get", &[("track_id", &tid_s)], ALBUM_CACHE_TTL)
            .await
            .map_err(|e| match e {
                QobuzError::Api { status: 404, .. } => QobuzError::NotFound,
                other => other,
            })?;
        if qt.id == 0 {
            return Err(QobuzError::NotFound);
        }
        let tr = qt.to_library_track(None);
        self.cache_track(tr.clone());
        Ok(tr)
    }

    pub async fn resolve_track(&self, track_id: i64) -> Result<Track> {
        if let Some(tr) = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .track_cache
            .get(&track_id)
            .cloned()
        {
            return Ok(tr);
        }
        self.get_track(track_id).await
    }

    pub async fn get_artist(&self, artist_id: i64, limit: i32) -> Result<ArtistDetail> {
        self.require_auth()?;
        if artist_id <= 0 {
            return Err(QobuzError::NotFound);
        }
        let limit = if limit <= 0 || limit > 200 { 50 } else { limit };
        let auth_gen = self.auth_gen.load(Ordering::Relaxed);
        let aid_s = artist_id.to_string();
        let lim_s = limit.to_string();

        #[derive(Deserialize)]
        struct AlbumsWrap {
            #[serde(default)]
            items: Vec<QAlbum>,
        }
        #[derive(Deserialize)]
        struct Resp {
            #[serde(flatten)]
            artist: QArtist,
            #[serde(default)]
            albums: Option<AlbumsWrap>,
        }

        let artist_params = [
            ("artist_id", aid_s.as_str()),
            ("extra", "albums"),
            ("limit", lim_s.as_str()),
            ("offset", "0"),
        ];
        let artist_fut = self.get_cached_json_valid::<Resp, _>(
            "/artist/get",
            &artist_params,
            ARTIST_CACHE_TTL,
            |r| r.artist.id > 0 || !r.artist.name.trim().is_empty(),
        );
        let page_fut = self.fetch_artist_page_extras(artist_id);
        let (resp_res, page_res) = tokio::join!(artist_fut, page_fut);

        let resp = resp_res.map_err(|e| match e {
            QobuzError::Api { status: 404, .. } => QobuzError::NotFound,
            other => other,
        })?;
        if resp.artist.id == 0 && resp.artist.name.trim().is_empty() {
            return Err(QobuzError::NotFound);
        }

        let mut art = resp.artist.to_artist();
        if art.id == 0 {
            art.id = artist_id;
        }
        let want_artist_key = norm_match_key(&art.name);
        let albums: Vec<Album> = resp
            .albums
            .map(|w| w.items)
            .unwrap_or_default()
            .into_iter()
            .filter(|qa| {
                qa.streamable != Some(false)
                    && is_primary_artist_album_or_ep(qa, art.id, &want_artist_key)
            })
            .map(|qa| {
                let mut a = qa.to_library_album(false);
                if a.artist.is_empty() {
                    a.artist = art.name.clone();
                }
                a
            })
            .collect();

        let mut tracks = page_res.tracks;
        for t in &mut tracks {
            if t.artist.is_empty() {
                t.artist = art.name.clone();
            }
            if t.album_artist.is_empty() {
                t.album_artist = art.name.clone();
            }
        }
        self.cache_tracks(&tracks);
        if art.artwork_url.is_empty() && !page_res.portrait_url.is_empty() {
            art.artwork_url = page_res.portrait_url;
        }
        if art.artwork_url.is_empty()
            && let Some(first) = albums.first()
        {
            art.artwork_url = first.artwork_url.clone();
        }
        if self.auth_gen.load(Ordering::Relaxed) == auth_gen && !art.name.is_empty() {
            self.cache_artist_name(&art.name, art.id, true);
        }

        Ok(ArtistDetail {
            artist: art,
            albums,
            tracks,
            similar_artists: page_res.similar_artists,
        })
    }

    pub async fn get_artist_by_name(&self, name: &str, limit: i32) -> Result<ArtistDetail> {
        self.lookup_artist(name, limit, false).await
    }

    pub(crate) async fn lookup_artist(
        &self,
        name: &str,
        limit: i32,
        allow_accents: bool,
    ) -> Result<ArtistDetail> {
        let name = name.trim();
        if name.is_empty() {
            return Err(QobuzError::NotFound);
        }
        if let Some(cached_id) = self.get_cached_artist_name(name)
            && (!allow_accents || cached_id > 0)
        {
            if cached_id == 0 {
                return Err(QobuzError::NotFound);
            }
            return self.get_artist(cached_id, limit).await;
        }
        #[derive(Default, Deserialize)]
        struct ArtistsWrap {
            #[serde(default)]
            items: Vec<QArtist>,
        }
        #[derive(Deserialize)]
        struct ArtistSearchResp {
            #[serde(default)]
            artists: ArtistsWrap,
        }
        let resp: ArtistSearchResp = self
            .get_cached_json(
                "/artist/search",
                &[("query", name), ("limit", "10"), ("offset", "0")],
                ARTIST_CACHE_TTL,
            )
            .await?;
        let picked = resp
            .artists
            .items
            .iter()
            .find(|a| a.name.trim().eq_ignore_ascii_case(name));
        if picked.is_none() && allow_accents {
            // Never guess between multiple normalized matches or cache a fuzzy
            // alias as an exact provider mapping.
            use crate::library::store::identity::key;
            let wanted = key(name);
            let mut matches = resp
                .artists
                .items
                .iter()
                .filter(|a| a.id > 0 && key(&a.name) == wanted);
            if let Some(art) = matches.next()
                && matches.next().is_none()
            {
                return self.get_artist(art.id, limit).await;
            }
        }
        let Some(art) = picked else {
            // Never overwrite a previously cached positive artist ID on a search miss.
            self.cache_artist_name(name, 0, false);
            return Err(QobuzError::NotFound);
        };
        self.cache_artist_name(name, art.id, true);
        self.get_artist(art.id, limit).await
    }

    /// Resolves `(artist, title)` to a raw Qobuz album ID using the shared `amatch2` cache
    /// (0 HTTP calls when warm), falling back to artist discography and cleaned-title search.
    pub async fn match_album_id(&self, artist: &str, title: &str) -> Result<String> {
        let artist = artist.trim();
        let title = title.trim();
        if artist.is_empty() || title.is_empty() {
            return Err(QobuzError::NotFound);
        }
        if let Some(cached_id) = self.get_cached_album_match(artist, title) {
            if cached_id.is_empty() {
                return Err(QobuzError::NotFound);
            }
            return Ok(cached_id);
        }

        let want_artist = norm_match_key(artist);
        let want_title_exact = norm_match_key(title);
        let clean_title = strip_bracketed_suffix(title);
        let want_title_base = norm_match_key(clean_title);

        if let Ok(detail) = self.get_artist_by_name(artist, 50).await
            && let Some(id) = pick_matching_album_id(
                &detail.albums,
                &want_artist,
                &want_title_exact,
                &want_title_base,
                false,
            )
        {
            self.put_cached_album_match(artist, title, &id);
            return Ok(id);
        }

        let query = format!("{artist} {clean_title}");
        let res = self.search(&query, 10, 0).await?;
        let matched = pick_matching_album_id(
            &res.albums,
            &want_artist,
            &want_title_exact,
            &want_title_base,
            true,
        );
        let Some(id) = matched else {
            self.put_cached_album_match(artist, title, "");
            return Err(QobuzError::NotFound);
        };
        self.put_cached_album_match(artist, title, &id);
        Ok(id)
    }

    pub async fn match_album(&self, artist: &str, title: &str) -> Result<Album> {
        let id = self.match_album_id(artist, title).await?;
        self.get_album(&id).await
    }

    pub fn cached_artist_portrait(&self, name: &str) -> String {
        let Some(id) = self.get_cached_artist_name(name) else {
            return String::new();
        };
        if id <= 0 {
            return String::new();
        }
        let Some(kv) = &self.kv else {
            return String::new();
        };
        let aid_s = id.to_string();
        let page_key = cache_key_for_req(
            "/artist/page",
            &[("artist_id", &aid_s), ("sort", "relevant")],
        );
        if let Ok(Some(raw)) = kv.get(&page_key)
            && let Ok(page) = decode_qobuz_json::<QArtistPagePortraitOnly>(&raw)
            && let Some(url) = page.portrait_url()
        {
            return url;
        }
        let key = cache_key_for_req(
            "/artist/get",
            &[
                ("artist_id", &aid_s),
                ("extra", "albums"),
                ("limit", "50"),
                ("offset", "0"),
            ],
        );
        if let Ok(Some(raw)) = kv.get(&key)
            && let Ok(qa) = decode_qobuz_json::<QArtist>(&raw)
        {
            return qa.to_artist().artwork_url;
        }
        String::new()
    }

    /// Stream URL at the configured max quality.
    pub async fn stream_url(&self, track_id: i64) -> Result<StreamInfo> {
        self.stream_url_as(track_id, 0).await
    }

    /// Stream URL for a specific requested format, clamped so it never exceeds the
    /// configured max quality. `requested_format <= 0` selects the configured max.
    pub async fn stream_url_as(&self, track_id: i64, requested_format: i32) -> Result<StreamInfo> {
        self.require_auth()?;
        let now = Instant::now();
        let (format_id, secrets) = {
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let format_id = clamp_format(requested_format, g.format_id);
            let cache_key = (track_id, format_id);
            if let Some(cached) = g.url_cache.get(&cache_key) {
                if now < cached.expires_at {
                    return Ok(cached.clone());
                }
                g.url_cache.remove(&cache_key);
            }
            let mut secrets = Vec::with_capacity(1 + g.alt_secrets.len());
            if !g.app_secret.is_empty() {
                secrets.push(g.app_secret.clone());
            }
            for s in &g.alt_secrets {
                if !s.is_empty() && *s != g.app_secret {
                    secrets.push(s.clone());
                }
            }
            (format_id, secrets)
        };

        if secrets.is_empty() {
            return Err(QobuzError::Other(
                "qobuz app_secret is not configured".into(),
            ));
        }

        let mut last_err = QobuzError::Other("no secrets".into());
        let mut primary_auth_failed = false;
        for (i, secret) in secrets.iter().enumerate() {
            match self.fetch_file_url(track_id, format_id, secret).await {
                Ok(info) => {
                    let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
                    if i == 0 || primary_auth_failed {
                        g.app_secret = secret.clone();
                    }
                    put_url_cache_locked(&mut g.url_cache, (track_id, format_id), info.clone());
                    return Ok(info);
                }
                Err(e) => {
                    // HTTP 401 is normalized to Unauthenticated by get_raw_json, so it
                    // must be counted as a signature failure too or the backup-secret
                    // fallback would never trigger.
                    let is_sig = matches!(
                        e,
                        QobuzError::Api {
                            status: 400 | 401 | 403,
                            ..
                        } | QobuzError::Unauthenticated
                    );
                    last_err = e;
                    if !is_sig {
                        return Err(last_err);
                    }
                    if i == 0 {
                        primary_auth_failed = true;
                    }
                }
            }
        }
        Err(last_err)
    }

    async fn fetch_file_url(
        &self,
        track_id: i64,
        format_id: i32,
        secret: &str,
    ) -> Result<StreamInfo> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let intent = "stream";
        let sig = sign_file_url(track_id, format_id, intent, ts, secret);
        let tid_s = track_id.to_string();
        let fid_s = format_id.to_string();
        let ts_s = ts.to_string();

        #[derive(Deserialize)]
        struct Resp {
            #[serde(default)]
            url: String,
            #[serde(default)]
            mime_type: String,
            #[serde(default)]
            bit_depth: i32,
            #[serde(default)]
            sampling_rate: f64,
            #[serde(default)]
            duration: i64,
            #[serde(default)]
            format_id: i32,
        }

        let resp: Resp = self
            .get_json(
                "/track/getFileUrl",
                &[
                    ("track_id", &tid_s),
                    ("format_id", &fid_s),
                    ("intent", intent),
                    ("request_ts", &ts_s),
                    ("request_sig", &sig),
                ],
                true,
            )
            .await?;

        if resp.url.is_empty() {
            return Err(QobuzError::Other(
                "qobuz returned empty stream URL (check subscription or region restrictions)"
                    .into(),
            ));
        }

        let mut mime = resp.mime_type.trim().to_string();
        if mime.is_empty() || mime == "audio/x-flac" {
            mime = "audio/flac".into();
        }
        Ok(StreamInfo {
            url: resp.url,
            mime,
            sample_rate: normalize_sample_rate_hz(resp.sampling_rate),
            bit_depth: resp.bit_depth,
            duration: Duration::from_secs(resp.duration.max(0) as u64),
            format_id: resp.format_id,
            expires_at: Instant::now() + Duration::from_secs(5 * 60),
        })
    }

    async fn fetch_artist_page_extras(&self, artist_id: i64) -> ArtistPageExtras {
        if artist_id <= 0 {
            return ArtistPageExtras::default();
        }
        let aid_s = artist_id.to_string();
        let Ok(resp) = self
            .get_cached_json::<QArtistPageResp>(
                "/artist/page",
                &[("artist_id", &aid_s), ("sort", "relevant")],
                ARTIST_CACHE_TTL,
            )
            .await
        else {
            return ArtistPageExtras::default();
        };

        let portrait_url = resp
            .images
            .as_ref()
            .and_then(|i| i.portrait.as_ref())
            .and_then(QArtistPortrait::url)
            .unwrap_or_default();

        const MAX_POPULAR_TRACKS: usize = 10;
        let tracks = resp
            .top_tracks
            .into_iter()
            .filter(|pt| pt.id > 0 && pt.rights.streamable != Some(false))
            .take(MAX_POPULAR_TRACKS)
            .map(QPageTopTrack::into_library_track)
            .collect();

        let similar_artists = resp
            .similar_artists
            .map(|s| s.items)
            .unwrap_or_default()
            .into_iter()
            .filter_map(QPageSimilarArtist::into_artist)
            .collect();

        ArtistPageExtras {
            tracks,
            portrait_url,
            similar_artists,
        }
    }
}

#[derive(Default, Deserialize)]
struct QArtistPortrait {
    #[serde(default)]
    hash: String,
    #[serde(default)]
    format: String,
}

impl QArtistPortrait {
    fn url(&self) -> Option<String> {
        let h = self.hash.trim();
        if h.is_empty() {
            return None;
        }
        let ext = self.format.trim();
        let ext = if ext.is_empty() { "jpg" } else { ext };
        Some(format!(
            "https://static.qobuz.com/images/artists/covers/large/{h}.{ext}"
        ))
    }
}

#[derive(Default, Deserialize)]
struct QArtistPageImages {
    #[serde(default)]
    portrait: Option<QArtistPortrait>,
}

#[derive(Default, Deserialize)]
struct QArtistPagePortraitOnly {
    #[serde(default)]
    images: Option<QArtistPageImages>,
}

impl QArtistPagePortraitOnly {
    fn portrait_url(&self) -> Option<String> {
        self.images
            .as_ref()
            .and_then(|i| i.portrait.as_ref())
            .and_then(QArtistPortrait::url)
    }
}

#[derive(Default, Deserialize)]
struct QDisplayName {
    #[serde(default)]
    display: String,
}

#[derive(Default, Deserialize)]
struct QPageSimilarArtist {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: QDisplayName,
    #[serde(default)]
    images: Option<QArtistPageImages>,
}

impl QPageSimilarArtist {
    fn into_artist(self) -> Option<Artist> {
        let name = self.name.display.trim().to_string();
        if self.id <= 0 || name.is_empty() {
            return None;
        }
        let artwork_url = self
            .images
            .as_ref()
            .and_then(|i| i.portrait.as_ref())
            .and_then(QArtistPortrait::url)
            .unwrap_or_default();
        Some(Artist {
            id: self.id,
            name,
            artwork_url,
            ..Default::default()
        })
    }
}

#[derive(Default, Deserialize)]
struct QPageSimilarWrap {
    #[serde(default)]
    items: Vec<QPageSimilarArtist>,
}

#[derive(Default, Deserialize)]
struct QPageTrackArtist {
    #[serde(default)]
    name: QDisplayName,
}

#[derive(Default, Deserialize)]
struct QPageTrackAlbum {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    image: QImage,
}

#[derive(Default, Deserialize)]
struct QPageTopTrack {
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
    rights: QDiscoverRights,
    #[serde(default)]
    artist: QPageTrackArtist,
    #[serde(default)]
    album: QPageTrackAlbum,
}

impl QPageTopTrack {
    fn into_library_track(self) -> Track {
        let mut title = self.title.trim().to_string();
        let ver = self.version.trim();
        if !ver.is_empty() && !title.to_lowercase().contains(&ver.to_lowercase()) {
            title = format!("{title} ({ver})");
        }
        let artist_name = self.artist.name.display.trim().to_string();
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
            album_id,
            title,
            artist: artist_name.clone(),
            album_artist: artist_name,
            album: self.album.title.trim().to_string(),
            duration_sec: self.duration,
            artwork_url: self.album.image.best(),
            channels: 2,
            mime: "audio/flac".into(),
            ext: ".flac".into(),
            bit_depth: self.audio_info.maximum_bit_depth,
            sample_rate: normalize_sample_rate_hz(self.audio_info.maximum_sampling_rate),
            explicit: self.parental_warning,
            isrc: crate::library::normalize_isrc(&self.isrc),
            available: true,
            ..Default::default()
        }
    }
}

#[derive(Default, Deserialize)]
struct QArtistPageResp {
    #[serde(default)]
    images: Option<QArtistPageImages>,
    #[serde(default)]
    top_tracks: Vec<QPageTopTrack>,
    #[serde(default)]
    similar_artists: Option<QPageSimilarWrap>,
}

fn put_url_cache_locked(
    cache: &mut HashMap<(i64, i32), StreamInfo>,
    key: (i64, i32),
    info: StreamInfo,
) {
    let now = Instant::now();
    cache.retain(|_, v| now < v.expires_at);
    if cache.len() >= MAX_URL_CACHE_ENTRIES
        && let Some((&oldest_key, _)) = cache.iter().min_by_key(|(_, v)| v.expires_at)
    {
        cache.remove(&oldest_key);
    }
    cache.insert(key, info);
}

pub(crate) fn strip_bracketed_suffix(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(idx) = trimmed.find(['(', '['])
        && idx > 0
    {
        let base = trimmed[..idx].trim();
        if !base.is_empty() {
            return base;
        }
    }
    trimmed
}

fn artist_match_tier(
    cand_artist: &str,
    want_artist: &str,
    require_artist_match: bool,
) -> Option<u8> {
    if !require_artist_match || want_artist.is_empty() {
        return Some(2);
    }
    let cand_key = norm_match_key(cand_artist);
    if cand_key == want_artist {
        return Some(2);
    }
    // Allow ensemble/solo prefix variants like "Bill Evans" <-> "Bill Evans Trio" when
    // the shorter normalized name is at least 4 characters.
    let min_len = cand_key.len().min(want_artist.len());
    if min_len >= 4 && (cand_key.starts_with(want_artist) || want_artist.starts_with(&cand_key)) {
        return Some(1);
    }
    None
}

fn pick_matching_album_id(
    albums: &[Album],
    want_artist: &str,
    want_title_exact: &str,
    want_title_base: &str,
    require_artist_match: bool,
) -> Option<String> {
    let mut best: Option<((u8, u8), String)> = None;
    for a in albums {
        let Some(artist_tier) = artist_match_tier(&a.artist, want_artist, require_artist_match)
        else {
            continue;
        };
        let raw_id = a.id.trim().strip_prefix("qobuz:").unwrap_or(a.id.trim());
        if raw_id.is_empty() {
            continue;
        }
        let cand_exact = norm_match_key(&a.title);
        let cand_base = norm_match_key(strip_bracketed_suffix(&a.title));
        let title_tier = if cand_exact == want_title_exact {
            2
        } else if !want_title_base.is_empty() && cand_base == want_title_base {
            1
        } else {
            continue;
        };
        let rank = (artist_tier, title_tier);
        if rank == (2, 2) {
            return Some(raw_id.to_string());
        }
        if best.as_ref().is_none_or(|(b, _)| rank > *b) {
            best = Some((rank, raw_id.to_string()));
        }
    }
    best.map(|(_, id)| id)
}

#[cfg(test)]
mod match_tests {
    use super::*;

    fn mk_album(id: &str, artist: &str, title: &str) -> Album {
        Album {
            id: id.into(),
            artist: artist.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    #[test]
    fn matches_local_bracketed_edition_against_clean_qobuz_title_and_prefers_exact_artist() {
        let local_artist = "Bill Evans Trio";
        let local_title = "Waltz For Debby [Original Jazz Classics Remasters]";
        let want_artist = norm_match_key(local_artist);
        let want_exact = norm_match_key(local_title);
        let want_base = norm_match_key(strip_bracketed_suffix(local_title));

        let albums = vec![
            mk_album("qobuz:0088807232326", "Bill Evans", "Waltz For Debby"),
            mk_album("qobuz:jw1i54aecp4pa", "Bill Evans Trio", "Waltz For Debby"),
        ];
        assert_eq!(
            pick_matching_album_id(&albums, &want_artist, &want_exact, &want_base, true).as_deref(),
            Some("jw1i54aecp4pa")
        );

        // Falls back to solo/ensemble prefix match ("Bill Evans") when exact artist isn't present.
        let solo_only = vec![mk_album(
            "qobuz:0088807232326",
            "Bill Evans",
            "Waltz For Debby (Remastered)",
        )];
        assert_eq!(
            pick_matching_album_id(&solo_only, &want_artist, &want_exact, &want_base, true)
                .as_deref(),
            Some("0088807232326")
        );

        // Leading parenthetical title is not stripped to empty.
        assert_eq!(
            strip_bracketed_suffix("(What's the Story) Morning Glory?"),
            "(What's the Story) Morning Glory?"
        );
    }
}

#[cfg(test)]
mod api_tests {
    use super::*;
    use crate::qobuz::client::{Client, Config};
    use crate::qobuz::types::{FORMAT_FLAC_16_44, FORMAT_FLAC_192};
    use axum::Router;
    use axum::extract::Query;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
    async fn search_requires_auth_but_skips_blank_query_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move || async move {
                hits_c.fetch_add(1, Ordering::SeqCst);
                axum::Json(serde_json::json!({}))
            }),
        );
        let (base, srv) = spawn_mock(app).await;

        let anon = Client::new(Config::default());
        assert!(matches!(
            anon.search("jazz", 25, 0).await,
            Err(QobuzError::Unauthenticated)
        ));
        let blank = anon.search("   ", 25, 0).await.unwrap();
        assert!(blank.artists.is_empty() && blank.tracks.is_empty() && blank.albums.is_empty());

        let c = client(&base);
        assert!(c.search("", 25, 0).await.is_ok());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn search_clamps_limit_filters_bad_rows_and_caches_by_normalized_query() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/catalog/search",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let hits_c = Arc::clone(&hits_c);
                async move {
                    assert_eq!(q.get("limit").map(String::as_str), Some("25"));
                    assert_eq!(q.get("offset").map(String::as_str), Some("0"));
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({
                        "artists": {"items": [
                            {"id": 5, "name": "John Coltrane"},
                            {"id": 0, "name": "Bad"},
                            {"id": 6, "name": "  "}
                        ]},
                        "tracks": {"items": [
                            {"id": 900, "title": "Blue Train", "duration": 643,
                             "performer": {"id": 5, "name": "John Coltrane"}}
                        ]},
                        "albums": {"items": [
                            {"id": "a1", "title": "Blue Train",
                             "artist": {"id": 5, "name": "John Coltrane"}, "streamable": true},
                            {"id": "a2", "title": "Blocked", "streamable": false}
                        ]}
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        let res = c.search("JAZZ", 0, -5).await.unwrap();
        assert_eq!(res.artists.len(), 1);
        assert_eq!(res.artists[0].name, "John Coltrane");
        assert_eq!(res.tracks.len(), 1);
        assert_eq!(res.tracks[0].qobuz_track_id, 900);
        assert_eq!(res.albums.len(), 1);
        assert_eq!(res.albums[0].id, "qobuz:a1");

        // Cache key normalizes query case, so "jazz" is served without HTTP.
        let _ = c.search("jazz", 25, 0).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn get_album_strips_qobuz_prefix_and_rejects_empty_ids_without_http() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/album/get",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let hits_c = Arc::clone(&hits_c);
                async move {
                    assert_eq!(q.get("album_id").map(String::as_str), Some("alb123"));
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    axum::Json(serde_json::json!({
                        "id": "alb123", "title": "Kind of Blue",
                        "artist": {"id": 10, "name": "Miles Davis"},
                        "tracks": {"items": [{"id": 1, "title": "So What"}]}
                    }))
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        assert!(matches!(
            c.get_album("qobuz:").await,
            Err(QobuzError::NotFound)
        ));
        assert!(matches!(c.get_album("  ").await, Err(QobuzError::NotFound)));
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let alb = c.get_album("qobuz:alb123").await.unwrap();
        assert_eq!(alb.id, "qobuz:alb123");
        assert_eq!(alb.tracks.len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        srv.abort();
    }

    #[tokio::test]
    async fn get_track_rejects_bad_ids_and_caches_valid_lookup() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/track/get",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let hits_c = Arc::clone(&hits_c);
                async move {
                    hits_c.fetch_add(1, Ordering::SeqCst);
                    let id: i64 = q.get("track_id").unwrap().parse().unwrap();
                    if id == 2 {
                        axum::Json(serde_json::json!({"id": 0, "title": "Ghost"})).into_response()
                    } else {
                        axum::Json(serde_json::json!({
                            "id": id, "title": "My Funny Valentine", "duration": 300,
                            "performer": {"id": 5, "name": "Chet Baker"}
                        }))
                        .into_response()
                    }
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        assert!(matches!(c.get_track(0).await, Err(QobuzError::NotFound)));
        assert!(matches!(c.get_track(-7).await, Err(QobuzError::NotFound)));
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        assert!(matches!(c.get_track(2).await, Err(QobuzError::NotFound)));
        let tr = c.get_track(1).await.unwrap();
        assert_eq!(tr.title, "My Funny Valentine");
        assert!(c.cached_track(1).is_some());

        // resolve_track serves from the in-memory track cache (no extra HTTP).
        let again = c.resolve_track(1).await.unwrap();
        assert_eq!(again.id, "qobuz:1");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn stream_url_requires_app_secret() {
        let c = Client::new(Config {
            base_url: "http://127.0.0.1:1".into(),
            app_id: "100".into(),
            auth_token: "tok".into(),
            ..Default::default()
        });
        let err = c.stream_url(1).await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("app_secret")));
    }

    #[tokio::test]
    async fn stream_url_falls_back_to_backup_secret_and_caches_result() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/track/getFileUrl",
            get(move || async move {
                let n = hits_c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (StatusCode::UNAUTHORIZED, "bad sig").into_response()
                } else {
                    axum::Json(serde_json::json!({
                        "url": "https://stream.example/x.flac",
                        "mime_type": "audio/x-flac",
                        "bit_depth": 24,
                        "sampling_rate": 96.0,
                        "duration": 600,
                        "format_id": 27
                    }))
                    .into_response()
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        // First secret (app_secret) is rejected with 401; backup "alt" must succeed.
        c.set_discovered_app_credentials(
            "100".into(),
            vec!["bad".into(), "alt".into()],
            String::new(),
        );

        let info = c.stream_url(55).await.unwrap();
        assert_eq!(info.url, "https://stream.example/x.flac");
        assert_eq!(info.mime, "audio/flac");
        assert_eq!(info.sample_rate, 96_000);
        assert_eq!(info.bit_depth, 24);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Cached for 5 minutes: no further HTTP.
        let again = c.stream_url(55).await.unwrap();
        assert_eq!(again.url, info.url);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn stream_url_as_requests_per_format_cache_and_clamps_to_configured_max() {
        let hits = Arc::new(AtomicUsize::new(0));
        let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = {
            let hits_c = Arc::clone(&hits);
            let seen_c = Arc::clone(&seen);
            Router::new().route(
                "/track/getFileUrl",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let hits = Arc::clone(&hits_c);
                    let seen = Arc::clone(&seen_c);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let fid = params.get("format_id").cloned().unwrap_or_default();
                        seen.lock().unwrap().push(fid.clone());
                        axum::Json(serde_json::json!({
                            "url": format!("https://stream.example/{fid}.flac"),
                            "mime_type": "audio/flac",
                            "bit_depth": 16,
                            "sampling_rate": 44.1,
                            "duration": 300,
                            "format_id": fid.parse::<i32>().unwrap_or(27)
                        }))
                        .into_response()
                    }
                }),
            )
        };
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        // Explicit format 6 (CD FLAC) is requested and cached under (track, 6).
        let info = c.stream_url_as(7, FORMAT_FLAC_16_44).await.unwrap();
        assert_eq!(info.url, "https://stream.example/6.flac");
        // Repeated request hits the per-format cache.
        c.stream_url_as(7, FORMAT_FLAC_16_44).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Requested format 0 selects the configured max (27) as a separate entry.
        let info = c.stream_url_as(7, 0).await.unwrap();
        assert_eq!(info.url, "https://stream.example/27.flac");
        c.stream_url_as(7, FORMAT_FLAC_192).await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Lowering the configured max clears the cache; further over-max requests
        // are clamped down to the new ceiling.
        c.set_max_quality("flac_16_44").unwrap();
        let info = c.stream_url_as(7, FORMAT_FLAC_192).await.unwrap();
        assert_eq!(info.url, "https://stream.example/6.flac");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert_eq!(*seen.lock().unwrap(), vec!["6", "27", "6"]);
        srv.abort();
    }

    #[tokio::test]
    async fn stream_url_stops_on_non_signature_errors_and_empty_urls() {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let mode = Arc::new(AtomicUsize::new(0));
        let mode_c = Arc::clone(&mode);
        let app = Router::new().route(
            "/track/getFileUrl",
            get(move || async move {
                hits_c.fetch_add(1, Ordering::SeqCst);
                match mode_c.load(Ordering::SeqCst) {
                    0 => (axum::http::StatusCode::NOT_FOUND, "nope").into_response(),
                    _ => axum::Json(serde_json::json!({"url": ""})).into_response(),
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;

        let c = client(&base);
        mode.store(0, Ordering::SeqCst);
        assert!(matches!(c.stream_url(1).await, Err(QobuzError::NotFound)));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let c2 = client(&base);
        mode.store(1, Ordering::SeqCst);
        let err = c2.stream_url(2).await.unwrap_err();
        assert!(matches!(err, QobuzError::Other(msg) if msg.contains("empty stream URL")));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        srv.abort();
    }

    #[tokio::test]
    async fn album_match_cache_honours_positive_and_negative_entries_without_http() {
        let app = Router::new().route(
            "/artist/search",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "unexpected http call") }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);

        c.put_cached_album_match("Coltrane", "Blue Train", "alb9");
        assert_eq!(
            c.match_album_id("Coltrane", "Blue Train").await.unwrap(),
            "alb9"
        );

        c.put_cached_album_match("Ghost", "Unknown", "");
        assert!(matches!(
            c.match_album_id("Ghost", "Unknown").await,
            Err(QobuzError::NotFound)
        ));

        assert!(matches!(
            c.match_album_id("", "Blue Train").await,
            Err(QobuzError::NotFound)
        ));
        srv.abort();
    }

    #[tokio::test]
    async fn artist_name_cache_miss_short_circuits_without_http() {
        let app = Router::new().route(
            "/artist/search",
            get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "unexpected http call") }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        c.cache_artist_name("Ghost Band", 0, true);
        assert_eq!(c.cached_artist_id("Ghost Band"), None);
        assert!(matches!(
            c.get_artist_by_name("Ghost Band", 50).await,
            Err(QobuzError::NotFound)
        ));
        assert!(matches!(
            c.get_artist_by_name("  ", 50).await,
            Err(QobuzError::NotFound)
        ));
        srv.abort();
    }
}
