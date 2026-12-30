mod catalog;
mod favorites;
mod playlists;

pub(crate) use catalog::strip_bracketed_suffix;
pub use playlists::{QobuzPlaylistSummary, QobuzSyncedPlaylist, QobuzSyncedPlaylistTrack};

use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::cache::{Cache, CacheOptions, Namespaced, Ttl};
use crate::library::{Catalog, SOURCE_QOBUZ, Track};
use crate::singleflight::SingleFlight;

use super::types::{
    DEFAULT_BASE_URL, FORMAT_FLAC_192, PersistedCredentials, QobuzError, Result, Status,
    StreamInfo, decode_qobuz_json, md5_hex, norm_match_key, parse_quality, quality_label,
};

pub(super) const MAX_URL_CACHE_ENTRIES: usize = 512;
const MAX_TRACK_CACHE_ENTRIES: usize = 4096;
const SESSION_OVERRIDE: &str = "qobuz.environment_session";

pub(super) const ALBUM_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
pub(super) const ARTIST_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const ARTIST_NAME_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const ARTIST_MISS_TTL: Duration = Duration::from_secs(24 * 3600);
const ALBUM_MATCH_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const ALBUM_MISS_TTL: Duration = Duration::from_secs(24 * 3600);
pub(super) const SEARCH_CACHE_TTL: Duration = Duration::from_secs(3600);

const MAX_CONCURRENT_REQUESTS: usize = 3;
const MAX_RETRY_ATTEMPTS: usize = 3;

#[derive(Default)]
pub struct Config {
    pub base_url: String,
    pub app_id: String,
    pub app_secret: String,
    pub auth_token: String,
    pub format_id: i32,
    pub cache: Option<Arc<Cache>>,
}

pub(super) struct ClientInner {
    pub(super) app_id: String,
    pub(super) app_secret: String,
    pub(super) private_key: String,
    pub(super) alt_secrets: Vec<String>,
    pub(super) auth_token: String,
    pub(super) user_name: String,
    pub(super) subscription: String,
    pub(super) format_id: i32,
    /// Signed stream URLs keyed by `(track_id, format_id)`.
    pub(super) url_cache: HashMap<(i64, i32), StreamInfo>,
    pub(super) track_cache: HashMap<i64, Track>,
}

impl ClientInner {
    fn switches_account(&self, next: &PersistedCredentials) -> bool {
        self.auth_token != next.auth_token
            || (!self.user_name.is_empty()
                && !next.user_name.is_empty()
                && self.user_name != next.user_name)
    }

    fn install_login(&mut self, login: PersistedCredentials) {
        self.auth_token = login.auth_token;
        self.user_name = login.user_name;
        self.subscription = login.subscription;
        self.url_cache.clear();
    }
}

pub struct Client {
    base_url: String,
    http: reqwest::Client,
    pub(super) inner: RwLock<ClientInner>,
    pub(super) kv: Option<Namespaced>,
    _owned_cache: Option<Arc<Cache>>,
    pub(super) auth_gen: AtomicU64,
    sf: SingleFlight<String, Vec<u8>, String>,
    req_sem: Arc<Semaphore>,
    cooldown_until_ms: AtomicI64,
    consecutive_429: AtomicI32,
    pub(super) prewarm_cancel: Mutex<Option<CancellationToken>>,
}

impl Client {
    pub fn new(cfg: Config) -> Arc<Self> {
        let base = cfg.base_url.trim().trim_end_matches('/').to_string();
        let base_url = if base.is_empty() {
            DEFAULT_BASE_URL.into()
        } else {
            base
        };
        let format_id = if cfg.format_id == 0 {
            FORMAT_FLAC_192
        } else {
            cfg.format_id
        };

        let (backing, owned) = match cfg.cache {
            Some(c) => (Some(c), None),
            None => match Cache::open(":memory:", CacheOptions::default()) {
                Ok(c) => (Some(Arc::clone(&c)), Some(c)),
                Err(_) => (None, None),
            },
        };
        let kv = backing.map(|c| c.namespace("qobuz"));

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(8)
            .build()
            .expect("build qobuz reqwest client");

        Arc::new(Self {
            base_url,
            http,
            inner: RwLock::new(ClientInner {
                app_id: cfg.app_id.trim().to_string(),
                app_secret: cfg.app_secret.trim().to_string(),
                private_key: String::new(),
                alt_secrets: Vec::new(),
                auth_token: cfg.auth_token.trim().to_string(),
                user_name: String::new(),
                subscription: String::new(),
                format_id,
                url_cache: HashMap::new(),
                track_cache: HashMap::new(),
            }),
            kv,
            _owned_cache: owned,
            auth_gen: AtomicU64::new(0),
            sf: SingleFlight::new(),
            req_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS)),
            cooldown_until_ms: AtomicI64::new(0),
            consecutive_429: AtomicI32::new(0),
            prewarm_cancel: Mutex::new(None),
        })
    }

    pub fn close(&self) {
        if let Some(tok) = self
            .prewarm_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            tok.cancel();
        }
    }

    pub fn status(&self) -> Status {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        Status {
            configured: !g.app_id.is_empty() && !g.app_secret.is_empty(),
            auth_gen: self.auth_gen(),
            authenticated: !g.auth_token.is_empty() && !g.app_id.is_empty(),
            user_name: g.user_name.clone(),
            subscription: g.subscription.clone(),
            max_format_id: g.format_id,
            max_quality: quality_label(g.format_id).into(),
        }
    }

    pub fn is_connected(&self) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        !g.auth_token.is_empty() && !g.app_id.is_empty()
    }

    pub fn max_quality(&self) -> String {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        quality_label(g.format_id).into()
    }

    /// Configured max-quality format id (the ceiling for any per-stream request).
    pub fn configured_format(&self) -> i32 {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.format_id
    }

    pub fn set_max_quality(&self, quality: &str) -> Result<()> {
        self.set_max_format(parse_quality(quality)?);
        Ok(())
    }

    pub(crate) fn set_max_format(&self, fid: i32) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if g.format_id != fid {
            g.format_id = fid;
            g.url_cache.clear();
        }
    }

    pub fn logout(&self) -> Status {
        {
            let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
            g.install_login(PersistedCredentials::default());
            self.clear_account_cache(&mut g);
        }
        self.status()
    }

    // Publish the generation and drop cached responses under the credentials lock,
    // so a request for the new account cannot observe the old account's pages.
    fn clear_account_cache(&self, g: &mut ClientInner) {
        g.track_cache.clear();
        if let Some(kv) = &self.kv {
            let _ = kv.clear();
        }
        self.auth_gen.fetch_add(1, Ordering::Relaxed);
    }

    pub fn export_credentials(&self) -> PersistedCredentials {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        PersistedCredentials {
            app_id: g.app_id.clone(),
            app_secret: g.app_secret.clone(),
            private_key: g.private_key.clone(),
            alt_secrets: g.alt_secrets.clone(),
            auth_token: g.auth_token.clone(),
            user_name: g.user_name.clone(),
            subscription: g.subscription.clone(),
        }
    }

    pub fn restore_credentials(&self, creds: PersistedCredentials) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if !creds.app_id.trim().is_empty() && g.app_id.is_empty() {
            g.app_id = creds.app_id.trim().to_string();
        }
        if !creds.app_secret.trim().is_empty() && g.app_secret.is_empty() {
            g.app_secret = creds.app_secret.trim().to_string();
        }
        if !creds.private_key.trim().is_empty() && g.private_key.is_empty() {
            g.private_key = creds.private_key.trim().to_string();
        }
        if !creds.alt_secrets.is_empty() && g.alt_secrets.is_empty() {
            g.alt_secrets = creds.alt_secrets;
        }
        if !creds.auth_token.trim().is_empty() && g.auth_token.is_empty() {
            g.auth_token = creds.auth_token.trim().to_string();
            g.user_name = creds.user_name.trim().to_string();
            g.subscription = creds.subscription.trim().to_string();
        }
        g.url_cache.clear();
    }

    pub fn set_credentials(&self, app_id: &str, app_secret: &str, auth_token: &str) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if !app_id.trim().is_empty() {
            g.app_id = app_id.trim().to_string();
        }
        if !app_secret.trim().is_empty() {
            g.app_secret = app_secret.trim().to_string();
        }
        let new_tok = auth_token.trim();
        let switched = !new_tok.is_empty() && !g.auth_token.is_empty() && g.auth_token != new_tok;
        if !new_tok.is_empty() {
            g.auth_token = new_tok.to_string();
        }
        g.url_cache.clear();
        if switched {
            self.clear_account_cache(&mut g);
        }
    }

    pub(crate) fn app_id(&self) -> String {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .app_id
            .clone()
    }

    pub(crate) fn private_key(&self) -> String {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .private_key
            .clone()
    }

    pub(crate) fn has_app_credentials(&self) -> (bool, bool) {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        (!g.app_id.is_empty(), !g.app_secret.is_empty())
    }

    pub(crate) fn set_discovered_app_credentials(
        &self,
        app_id: String,
        secrets: Vec<String>,
        priv_key: String,
    ) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        g.app_id = app_id;
        if let Some(first) = secrets.first() {
            g.app_secret = first.clone();
        }
        g.alt_secrets = secrets;
        if !priv_key.is_empty() {
            g.private_key = priv_key;
        }
    }

    /// Reconcile an environment token override without persisting that secret.
    /// The marker is needed when an override is removed on a later restart.
    pub fn reconcile_library_session(
        &self,
        catalog: &Catalog,
        saved_token: &str,
    ) -> crate::library::Result<()> {
        use sha2::{Digest, Sha256};
        let fingerprint = |token: &str| format!("{:x}", Sha256::digest(token.as_bytes()));
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let previous = catalog
            .get_pref(SESSION_OVERRIDE)?
            .unwrap_or_else(|| fingerprint(saved_token));
        let current = fingerprint(&g.auth_token);
        // App credentials can be rediscovered. Only the account token
        // identifies the owner; without one, no saved rows are trusted.
        if previous != current || g.auth_token.is_empty() {
            catalog.reset_remote_account(SOURCE_QOBUZ)?;
            self.clear_account_cache(&mut g);
        }
        if g.auth_token != saved_token {
            catalog.set_pref(SESSION_OVERRIDE, &current)?;
        } else {
            catalog.delete_pref(SESSION_OVERRIDE)?;
        }
        Ok(())
    }

    /// Commit only validated credentials. Exclude sync publication until old rows
    /// are hidden on disk, before either persisting or exposing a new identity.
    pub(crate) fn commit_library_session(
        &self,
        catalog: &Catalog,
        login: Option<PersistedCredentials>,
    ) -> crate::library::Result<Status> {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if login.as_ref().is_none_or(|next| g.switches_account(next)) {
            catalog.reset_remote_account(SOURCE_QOBUZ)?;
            self.clear_account_cache(&mut g);
        }
        if let Some(next) = &login {
            catalog.set_provider_credentials(SOURCE_QOBUZ, next)?;
        } else {
            catalog.delete_provider_credentials(SOURCE_QOBUZ)?;
        }
        g.install_login(login.unwrap_or_default());
        drop(g);
        catalog.delete_pref(SESSION_OVERRIDE)?;
        catalog.notify_change();
        Ok(self.status())
    }

    pub(crate) fn apply_login(&self, login: PersistedCredentials) -> Status {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if !g.auth_token.is_empty() && g.switches_account(&login) {
            self.clear_account_cache(&mut g);
        }
        g.install_login(login);
        drop(g);
        self.status()
    }

    pub(crate) fn require_auth(&self) -> Result<()> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.app_id.is_empty() || g.auth_token.is_empty() {
            return Err(QobuzError::Unauthenticated);
        }
        Ok(())
    }

    pub fn is_rate_limited(&self) -> bool {
        now_ms() < self.cooldown_until_ms.load(Ordering::Relaxed)
    }

    pub fn auth_gen(&self) -> u64 {
        self.auth_gen.load(Ordering::Relaxed)
    }

    pub fn cached_track(&self, id: i64) -> Option<Track> {
        if id <= 0 {
            return None;
        }
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        g.track_cache.get(&id).cloned()
    }

    pub(super) fn cache_track(&self, tr: Track) {
        if tr.qobuz_track_id <= 0 {
            return;
        }
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if g.track_cache.len() >= MAX_TRACK_CACHE_ENTRIES {
            g.track_cache.clear();
        }
        g.track_cache.insert(tr.qobuz_track_id, tr);
    }

    pub(super) fn cache_tracks(&self, tracks: &[Track]) {
        let _ = self.cache_session_tracks(self.auth_gen(), tracks);
    }

    fn cache_session_tracks(&self, generation: u64, tracks: &[Track]) -> Result<()> {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if generation != self.auth_gen() {
            return Err(QobuzError::Unauthenticated);
        }
        if g.track_cache.len() + tracks.len() > MAX_TRACK_CACHE_ENTRIES {
            g.track_cache.clear();
        }
        for tr in tracks {
            if tr.qobuz_track_id > 0 {
                g.track_cache.insert(tr.qobuz_track_id, tr.clone());
            }
        }
        Ok(())
    }

    pub(super) fn cache_artist_name(&self, name: &str, id: i64, overwrite: bool) {
        let Some(kv) = &self.kv else { return };
        let k = format!("aname:{}", norm_match_key(name));
        if k == "aname:" {
            return;
        }
        if !overwrite
            && let Ok(Some(raw)) = kv.get(&k)
            && std::str::from_utf8(&raw)
                .ok()
                .and_then(|s| s.parse::<i64>().ok())
                .is_some_and(|existing_id| existing_id > 0)
        {
            return;
        }
        let ttl = if id == 0 {
            ARTIST_MISS_TTL
        } else {
            ARTIST_NAME_TTL
        };
        let _ = kv.set(&k, id.to_string().as_bytes(), Ttl::After(ttl));
    }

    pub(super) fn get_cached_artist_name(&self, name: &str) -> Option<i64> {
        let kv = self.kv.as_ref()?;
        let k = format!("aname:{}", norm_match_key(name));
        let raw = kv.get(&k).ok()??;
        std::str::from_utf8(&raw).ok()?.parse().ok()
    }

    /// Returns a positively cached Qobuz artist ID for `name` (0 HTTP calls).
    pub fn cached_artist_id(&self, name: &str) -> Option<i64> {
        self.get_cached_artist_name(name).filter(|&id| id > 0)
    }

    pub(super) fn put_cached_album_match(&self, artist: &str, title: &str, album_id: &str) {
        let Some(kv) = &self.kv else { return };
        let k = format!(
            "amatch2:{}|{}",
            norm_match_key(artist),
            norm_match_key(title)
        );
        let ttl = if album_id.is_empty() {
            ALBUM_MISS_TTL
        } else {
            ALBUM_MATCH_TTL
        };
        let _ = kv.set(&k, album_id.as_bytes(), Ttl::After(ttl));
    }

    pub(super) fn get_cached_album_match(&self, artist: &str, title: &str) -> Option<String> {
        let kv = self.kv.as_ref()?;
        let k = format!(
            "amatch2:{}|{}",
            norm_match_key(artist),
            norm_match_key(title)
        );
        let raw = kv.get(&k).ok()??;
        String::from_utf8(raw).ok()
    }

    pub(crate) fn has_cached_json(&self, path: &str, params: &[(&str, &str)]) -> bool {
        let Some(kv) = &self.kv else {
            return false;
        };
        let key = cache_key_for_req(path, params);
        matches!(kv.get(&key), Ok(Some(_)))
    }

    pub(crate) async fn get_cached_json<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        ttl: Duration,
    ) -> Result<T> {
        self.get_cached_json_valid(path, params, ttl, |_| true)
            .await
    }

    pub(crate) async fn get_cached_json_valid<T, F>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        ttl: Duration,
        valid: F,
    ) -> Result<T>
    where
        T: DeserializeOwned,
        F: Fn(&T) -> bool,
    {
        let key = cache_key_for_req(path, params);
        if let Some(kv) = &self.kv
            && let Ok(Some(raw)) = kv.get(&key)
            && let Ok(val) = decode_qobuz_json::<T>(&raw)
            && valid(&val)
        {
            return Ok(val);
        }

        let auth_gen = self.auth_gen.load(Ordering::Relaxed);
        let path_owned = path.to_string();
        let params_owned: Vec<(String, String)> = params
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();

        let sf_key = format!("{auth_gen}:{key}");
        let raw_res = self
            .sf
            .work_inline(sf_key, async {
                let refs: Vec<(&str, &str)> = params_owned
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                self.get_raw_json(&path_owned, &refs, true)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await;

        let raw = raw_res.map_err(|msg| {
            if msg.contains("rate limited") {
                QobuzError::RateLimited
            } else if msg.contains("returned 401") || msg.contains("not authenticated") {
                QobuzError::Unauthenticated
            } else if msg.contains("not found") || msg.contains("returned 404") {
                QobuzError::NotFound
            } else {
                QobuzError::Other(msg)
            }
        })?;

        let parsed: T = decode_qobuz_json(&raw)?;
        if valid(&parsed)
            && let Some(kv) = &self.kv
        {
            let _guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            if self.auth_gen() == auth_gen {
                let _ = kv.set(&key, &raw, Ttl::After(ttl));
            }
        }
        Ok(parsed)
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        with_auth: bool,
    ) -> Result<T> {
        let raw = self.get_raw_json(path, params, with_auth).await?;
        decode_qobuz_json(&raw)
    }

    async fn get_raw_json(
        &self,
        path: &str,
        params: &[(&str, &str)],
        with_auth: bool,
    ) -> Result<Vec<u8>> {
        let (app_id, token) = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            (g.app_id.clone(), g.auth_token.clone())
        };
        let url = format!("{}{}", self.base_url, path);

        let mut last_err = QobuzError::Other("qobuz request failed".into());
        for attempt in 0..MAX_RETRY_ATTEMPTS {
            self.wait_for_cooldown().await?;
            let _permit = self
                .req_sem
                .acquire()
                .await
                .map_err(|_| QobuzError::Other("semaphore closed".into()))?;

            let mut req = self
                .http
                .get(&url)
                .query(params)
                .header("User-Agent", "Mozilla/5.0");
            if !app_id.is_empty() {
                if !params.iter().any(|(k, _)| *k == "app_id") {
                    req = req.query(&[("app_id", app_id.as_str())]);
                }
                req = req.header("X-App-Id", &app_id);
            }
            if with_auth && !token.is_empty() {
                req = req.header("X-User-Auth-Token", &token);
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    last_err = QobuzError::Http(e);
                    if attempt + 1 < MAX_RETRY_ATTEMPTS {
                        tokio::time::sleep(Duration::from_millis(250 * (attempt as u64 + 1))).await;
                        continue;
                    }
                    return Err(last_err);
                }
            };

            let status = resp.status().as_u16();
            if status == 429 {
                let ra = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let delay = self.note_rate_limit(ra);
                drop(_permit);
                if attempt + 1 < MAX_RETRY_ATTEMPTS && delay <= Duration::from_secs(5) {
                    tokio::time::sleep(delay).await;
                    continue;
                }
                return Err(QobuzError::RateLimited);
            }

            if status == 401 {
                return Err(QobuzError::Unauthenticated);
            }
            if status == 404 {
                return Err(QobuzError::NotFound);
            }

            let body = resp.bytes().await.map_err(QobuzError::Http)?.to_vec();
            if (200..300).contains(&status) {
                self.consecutive_429.store(0, Ordering::Relaxed);
                return Ok(body);
            }

            let body_str = String::from_utf8_lossy(&body).chars().take(200).collect();
            last_err = QobuzError::Api {
                status,
                body: body_str,
            };
            if matches!(status, 500 | 502 | 503 | 504) && attempt + 1 < MAX_RETRY_ATTEMPTS {
                drop(_permit);
                tokio::time::sleep(Duration::from_millis(300 * (attempt as u64 + 1))).await;
                continue;
            }
            return Err(last_err);
        }
        Err(last_err)
    }

    pub(crate) async fn post_form_json<T: DeserializeOwned>(
        &self,
        path: &str,
        form: &[(&str, &str)],
        with_auth: bool,
    ) -> Result<T> {
        let token = if with_auth {
            self.inner
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .auth_token
                .clone()
        } else {
            String::new()
        };
        self.post_form_json_with_token(path, form, &token).await
    }

    pub(crate) async fn post_form_json_with_token<T: DeserializeOwned>(
        &self,
        path: &str,
        form: &[(&str, &str)],
        token: &str,
    ) -> Result<T> {
        self.wait_for_cooldown().await?;
        let app_id = self.app_id();
        let url = format!("{}{}", self.base_url, path);
        let _permit = self
            .req_sem
            .acquire()
            .await
            .map_err(|_| QobuzError::Other("semaphore closed".into()))?;

        let mut req = self
            .http
            .post(&url)
            .form(form)
            .header("User-Agent", "Mozilla/5.0");
        if !app_id.is_empty() {
            req = req.header("X-App-Id", &app_id);
        }
        if !token.is_empty() {
            req = req.header("X-User-Auth-Token", token);
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16();
        if status == 429 {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            self.note_rate_limit(ra);
            return Err(QobuzError::RateLimited);
        }
        if status == 401 {
            return Err(QobuzError::Unauthenticated);
        }
        if status == 404 {
            return Err(QobuzError::NotFound);
        }
        let body = resp.bytes().await?;
        if !(200..300).contains(&status) {
            return Err(QobuzError::Api {
                status,
                body: String::from_utf8_lossy(&body).chars().take(200).collect(),
            });
        }
        self.consecutive_429.store(0, Ordering::Relaxed);
        decode_qobuz_json(&body)
    }

    pub(crate) async fn post_json<B: serde::Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let token = self
            .inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .auth_token
            .clone();
        if token.is_empty() {
            return Err(QobuzError::Unauthenticated);
        }
        self.wait_for_cooldown().await?;
        let app_id = self.app_id();
        let url = format!("{}{}", self.base_url, path);
        let _permit = self
            .req_sem
            .acquire()
            .await
            .map_err(|_| QobuzError::Other("semaphore closed".into()))?;

        let mut req = self
            .http
            .post(&url)
            .json(body)
            .header("User-Agent", "Mozilla/5.0")
            .header("X-User-Auth-Token", &token);
        if !app_id.is_empty() {
            req = req.header("X-App-Id", &app_id);
        }
        let resp = req.send().await?;
        let status = resp.status().as_u16();
        if status == 429 {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            self.note_rate_limit(ra);
            return Err(QobuzError::RateLimited);
        }
        if status == 401 {
            return Err(QobuzError::Unauthenticated);
        }
        if status == 404 {
            return Err(QobuzError::NotFound);
        }
        let resp_bytes = resp.bytes().await?;
        if !(200..300).contains(&status) {
            return Err(QobuzError::Api {
                status,
                body: String::from_utf8_lossy(&resp_bytes)
                    .chars()
                    .take(200)
                    .collect(),
            });
        }
        self.consecutive_429.store(0, Ordering::Relaxed);
        decode_qobuz_json(&resp_bytes)
    }

    pub(crate) async fn fetch_text(&self, target_url: &str) -> Result<String> {
        let resp = self
            .http
            .get(target_url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .await?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(QobuzError::Api {
                status,
                body: format!("GET {target_url} returned {status}"),
            });
        }
        Ok(resp.text().await?)
    }

    async fn wait_for_cooldown(&self) -> Result<()> {
        let until = self.cooldown_until_ms.load(Ordering::Relaxed);
        let now = now_ms();
        if until > now {
            let rem_ms = (until - now) as u64;
            if rem_ms > 15_000 {
                return Err(QobuzError::RateLimited);
            }
            tokio::time::sleep(Duration::from_millis(rem_ms)).await;
        }
        Ok(())
    }

    fn note_rate_limit(&self, retry_after: &str) -> Duration {
        let n = self.consecutive_429.fetch_add(1, Ordering::Relaxed) + 1;
        let secs =
            parse_retry_after_secs(retry_after).unwrap_or_else(|| (1u64 << n.min(5)).min(60));
        let delay = Duration::from_secs(secs.min(60));
        let target = now_ms() + delay.as_millis() as i64;
        self.cooldown_until_ms.fetch_max(target, Ordering::Relaxed);
        delay
    }
}

fn parse_retry_after_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(s) = trimmed.parse::<u64>() {
        return (s > 0).then_some(s);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(trimmed) {
        let delta = dt.timestamp() - chrono::Utc::now().timestamp();
        if delta > 0 {
            return Some(delta as u64);
        }
    }
    None
}

/// Computes the Qobuz MD5 request_sig for `/track/getFileUrl`.
pub fn sign_file_url(
    track_id: i64,
    format_id: i32,
    intent: &str,
    unix_ts: i64,
    app_secret: &str,
) -> String {
    let payload = format!(
        "trackgetFileUrlformat_id{format_id}intent{intent}track_id{track_id}{unix_ts}{app_secret}"
    );
    md5_hex(&payload)
}

pub(super) fn cache_key_for_req(path: &str, params: &[(&str, &str)]) -> String {
    let mut pairs: Vec<(String, String)> = params
        .iter()
        .filter(|(k, _)| *k != "app_id")
        .map(|(k, v)| {
            let val = if *k == "query" {
                v.trim().to_ascii_lowercase()
            } else {
                (*v).to_string()
            };
            ((*k).to_string(), val)
        })
        .collect();
    pairs.sort_unstable();
    let mut out = String::from(path);
    out.push('?');
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Track;
    use crate::qobuz::types::FORMAT_MP3_320;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn spawn_mock(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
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

    #[test]
    fn cache_key_sorts_params_excludes_app_id_and_lowercases_query() {
        assert_eq!(
            cache_key_for_req("/x", &[("z", "1"), ("a", "2")]),
            "/x?a=2&z=1"
        );
        assert_eq!(cache_key_for_req("/x", &[("app_id", "9")]), "/x?");
        assert_eq!(
            cache_key_for_req("/s", &[("query", "  Jazz ")]),
            "/s?query=jazz"
        );
    }

    #[test]
    fn retry_after_parses_seconds_http_date_and_rejects_garbage() {
        assert_eq!(parse_retry_after_secs("5"), Some(5));
        assert_eq!(parse_retry_after_secs(" 7 "), Some(7));
        assert_eq!(parse_retry_after_secs("0"), None);
        assert_eq!(parse_retry_after_secs(""), None);
        assert_eq!(parse_retry_after_secs("abc"), None);
        let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc2822();
        assert!(parse_retry_after_secs(&future).is_some());
        let past = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc2822();
        assert_eq!(parse_retry_after_secs(&past), None);
    }

    #[tokio::test]
    async fn rate_limit_backoff_exponentially_grows_without_retry_after() {
        let c = Client::new(Config::default());
        assert!(!c.is_rate_limited());
        assert_eq!(c.note_rate_limit(""), Duration::from_secs(2));
        assert!(c.is_rate_limited());
        assert_eq!(c.note_rate_limit(""), Duration::from_secs(4));
        // An explicit retry-after header wins over the backoff schedule.
        assert_eq!(c.note_rate_limit("9"), Duration::from_secs(9));
    }

    #[tokio::test]
    async fn requests_fail_fast_while_cooldown_exceeds_threshold() {
        use axum::{Router, routing::get};
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/x",
            get(move || async move {
                hits_c.fetch_add(1, Ordering::SeqCst);
                "ok"
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        c.note_rate_limit("20");
        let err = c
            .get_json::<serde_json::Value>("/x", &[], false)
            .await
            .unwrap_err();
        assert!(matches!(err, QobuzError::RateLimited));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        srv.abort();
    }

    #[tokio::test]
    async fn server_errors_are_retried_until_success() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use axum::routing::get;
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_c = Arc::clone(&hits);
        let app = Router::new().route(
            "/flaky",
            get(move || async move {
                let n = hits_c.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response()
                } else {
                    axum::Json(serde_json::json!({"ok": true})).into_response()
                }
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let val: serde_json::Value = c.get_json("/flaky", &[], false).await.unwrap();
        assert_eq!(val["ok"], true);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        srv.abort();
    }

    #[tokio::test]
    async fn account_switch_clears_cached_pages_and_rejects_late_cache_writes() {
        use axum::{Json, Router, http::HeaderMap, routing::get};
        let app = Router::new().route(
            "/page",
            get(|headers: HeaderMap| async move {
                Json(headers["X-User-Auth-Token"].to_str().unwrap().to_owned())
            }),
        );
        let (base, srv) = spawn_mock(app).await;
        let c = client(&base);
        let ttl = Duration::from_secs(60);
        let warm = &[("page", "1")];
        let late = &[("page", "2")];
        assert_eq!(
            c.get_cached_json::<String>("/page", warm, ttl)
                .await
                .unwrap(),
            "tok"
        );
        assert!(c.has_cached_json("/page", warm));

        // On a miss, validation runs after the HTTP response but before the KV write.
        let old_page: String = c
            .get_cached_json_valid("/page", late, ttl, |_| {
                c.set_credentials("", "", "second");
                true
            })
            .await
            .unwrap();
        assert_eq!(old_page, "tok");
        for params in [warm, late] {
            assert!(!c.has_cached_json("/page", params));
            assert_eq!(
                c.get_cached_json::<String>("/page", params, ttl)
                    .await
                    .unwrap(),
                "second"
            );
        }
        srv.abort();
    }

    #[tokio::test]
    async fn switching_auth_token_bumps_generation_only_on_real_change() {
        let c = Client::new(Config::default());
        let gen0 = c.auth_gen();
        c.set_credentials("100", "sec", "tokA");
        assert_eq!(c.auth_gen(), gen0);
        c.set_credentials("", "", "tokB");
        assert_eq!(c.auth_gen(), gen0 + 1);
        // Same token or empty token does not count as a switch.
        c.set_credentials("", "", "tokB");
        assert_eq!(c.auth_gen(), gen0 + 1);
        c.set_credentials("", "", "  ");
        assert_eq!(c.auth_gen(), gen0 + 1);
        assert!(c.is_connected());
    }

    #[test]
    fn library_session_restart_preserves_only_matching_favorites() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        let open = || Catalog::open(db.to_str().unwrap(), vec![]).unwrap();
        let session = |token: &str| {
            Client::new(Config {
                app_id: "100".into(),
                auth_token: token.into(),
                ..Default::default()
            })
        };
        let seed = |catalog: &Catalog| {
            let album = crate::library::Album {
                id: "qobuz:a".into(),
                available: true,
                ..Default::default()
            };
            catalog
                .store()
                .replace_provider(SOURCE_QOBUZ, "remote", &[album], &[], true)
                .unwrap();
        };
        let catalog = open();
        let saved = session("saved");
        catalog
            .set_provider_credentials(SOURCE_QOBUZ, &saved.export_credentials())
            .unwrap();
        seed(&catalog);
        drop(catalog);
        // Missing application credentials do not change the saved account.
        Client::new(Config {
            auth_token: "saved".into(),
            ..Default::default()
        })
        .reconcile_library_session(&open(), "saved")
        .unwrap();
        for (token, visible) in [
            ("saved", true),
            ("env", false),
            ("env", true),
            ("saved", false),
        ] {
            let catalog = open();
            session(token)
                .reconcile_library_session(&catalog, "saved")
                .unwrap();
            assert_eq!(catalog.has_album("qobuz:a"), visible);
            seed(&catalog);
        }
        saved.commit_library_session(&open(), None).unwrap();
        let catalog = open();
        assert!(!catalog.has_album("qobuz:a"));
        assert!(
            catalog
                .get_provider_credentials::<PersistedCredentials>(SOURCE_QOBUZ)
                .unwrap()
                .is_none()
        );
        saved
            .commit_library_session(&catalog, Some(session("saved").export_credentials()))
            .unwrap();
        assert!(!catalog.has_album("qobuz:a"));
    }

    #[test]
    fn logout_clears_auth_state_caches_and_bumps_generation() {
        let c = Client::new(Config {
            app_id: "100".into(),
            app_secret: "sec".into(),
            auth_token: "tok".into(),
            ..Default::default()
        });
        c.cache_track(Track {
            qobuz_track_id: 42,
            ..Default::default()
        });
        assert!(c.cached_track(42).is_some());
        let gen0 = c.auth_gen();
        let st = c.logout();
        assert!(!st.authenticated);
        // App credentials survive logout; only the session is cleared.
        assert!(st.configured);
        assert!(!c.is_connected());
        assert_eq!(c.auth_gen(), gen0 + 1);
        assert!(c.cached_track(42).is_none());
    }

    #[test]
    fn quality_setting_rejects_unknown_labels_and_defaults_to_192k() {
        let c = Client::new(Config::default());
        assert_eq!(c.max_quality(), "flac_24_192");
        assert!(matches!(
            c.set_max_quality("vorbis"),
            Err(QobuzError::InvalidQuality)
        ));
        c.set_max_quality("MP3_320").unwrap();
        assert_eq!(c.max_quality(), "mp3_320");
        assert_eq!(c.status().max_format_id, FORMAT_MP3_320);
    }

    #[test]
    fn require_auth_needs_both_app_id_and_token() {
        let no_token = Client::new(Config {
            app_id: "100".into(),
            ..Default::default()
        });
        assert!(matches!(
            no_token.require_auth(),
            Err(QobuzError::Unauthenticated)
        ));
        let no_id = Client::new(Config {
            auth_token: "tok".into(),
            ..Default::default()
        });
        assert!(no_id.require_auth().is_err());
        let ok = Client::new(Config {
            app_id: "100".into(),
            auth_token: "tok".into(),
            ..Default::default()
        });
        assert!(ok.require_auth().is_ok());
    }

    #[test]
    fn track_cache_ignores_non_positive_ids_and_evicts_when_full() {
        let c = Client::new(Config::default());
        c.cache_track(Track {
            qobuz_track_id: 0,
            ..Default::default()
        });
        assert!(c.cached_track(0).is_none());
        assert!(c.cached_track(-1).is_none());

        let many: Vec<Track> = (1..=MAX_TRACK_CACHE_ENTRIES)
            .map(|i| Track {
                qobuz_track_id: i as i64,
                ..Default::default()
            })
            .collect();
        c.cache_tracks(&many);
        assert!(c.cached_track(1).is_some());
        c.cache_tracks(&[Track {
            qobuz_track_id: MAX_TRACK_CACHE_ENTRIES as i64 + 1,
            ..Default::default()
        }]);
        assert!(c.cached_track(1).is_none());
        assert!(c.cached_track(MAX_TRACK_CACHE_ENTRIES as i64 + 1).is_some());
    }
}
