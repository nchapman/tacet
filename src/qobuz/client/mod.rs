mod artwork;
mod catalog;
mod favorites;
mod metadata;
pub(crate) use metadata::prewarm;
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
use crate::library::store::SessionCredentials;
use crate::library::{Catalog, SOURCE_QOBUZ, Track};
use crate::singleflight::SingleFlight;

use super::types::{
    DEFAULT_BASE_URL, FORMAT_FLAC_192, PersistedCredentials, QobuzError, Result, Status,
    StreamInfo, decode_qobuz_json, md5_hex, norm_match_key, parse_quality, quality_label,
};

pub(super) const MAX_URL_CACHE_ENTRIES: usize = 512;
const MAX_TRACK_CACHE_ENTRIES: usize = 4096;
const TRACK_RAM_TTL: Duration = Duration::from_secs(5 * 60);
const SESSION_EPOCH: &str = "qobuz.cache_epoch";
const SESSION_OWNER: &str = "qobuz.cache_owner";
const SESSION_OVERRIDE: &str = "qobuz.environment_session";

pub(super) const ALBUM_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
pub(super) const ARTIST_CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const ARTIST_NAME_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const ARTIST_MISS_TTL: Duration = Duration::from_secs(24 * 3600);
const ALBUM_MATCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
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

fn new_cache_epoch() -> String {
    hex::encode(rand::random::<[u8; 16]>())
}

// Bind the random public namespace to its owner without storing an environment token.
fn session_owner(epoch: &str, token: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(
        Sha256::new()
            .chain_update(epoch)
            .chain_update(token)
            .finalize(),
    )
}

pub(super) struct ClientInner {
    pub(super) app_id: String,
    pub(super) app_secret: String,
    configured_app_secret: bool,
    pub(super) private_key: String,
    pub(super) alt_secrets: Vec<String>,
    pub(super) auth_token: String,
    pub(super) cache_epoch: String,
    pub(super) user_name: String,
    pub(super) subscription: String,
    pub(super) format_id: i32,
    quality_gen: u64,
    /// Signed stream URLs keyed by `(track_id, format_id)`.
    pub(super) url_cache: HashMap<(i64, i32), StreamInfo>,
    pub(super) track_cache: HashMap<i64, (i64, Track)>,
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
    artwork: RwLock<Option<std::sync::Weak<crate::media::MediaHandler>>>,
    base_url: String,
    http: reqwest::Client,
    pub(super) inner: RwLock<ClientInner>,
    pub(super) kv: Option<Namespaced>,
    _owned_cache: Option<Arc<Cache>>,
    pub(super) auth_gen: AtomicU64,
    metadata: metadata::Metadata,
    on_rejected: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    req_sem: Arc<Semaphore>,
    cooldown_until_ms: AtomicI64,
    consecutive_429: AtomicI32,
    streams: catalog::StreamFlights,
    snapshots: playlists::SnapshotCache,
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

        Arc::new_cyclic(|owner| Self {
            artwork: RwLock::new(None),
            base_url,
            http,
            inner: RwLock::new(ClientInner {
                app_id: cfg.app_id.trim().to_string(),
                app_secret: cfg.app_secret.trim().to_string(),
                configured_app_secret: !cfg.app_secret.trim().is_empty(),
                private_key: String::new(),
                alt_secrets: Vec::new(),
                auth_token: cfg.auth_token.trim().to_string(),
                cache_epoch: new_cache_epoch(),
                user_name: String::new(),
                subscription: String::new(),
                format_id,
                quality_gen: 0,
                url_cache: HashMap::new(),
                track_cache: HashMap::new(),
            }),
            metadata: metadata::Metadata::new(owner.clone(), kv.as_ref()),
            kv,
            _owned_cache: owned,
            auth_gen: AtomicU64::new(0),
            on_rejected: RwLock::default(),
            req_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_REQUESTS)),
            cooldown_until_ms: AtomicI64::new(0),
            consecutive_429: AtomicI32::new(0),
            streams: catalog::StreamFlights::new(owner.clone()),
            snapshots: playlists::SnapshotCache::default(),
            prewarm_cancel: Mutex::new(None),
        })
    }

    pub fn close(&self) {
        self.metadata.shutdown.cancel();
        if let Some(tok) = self
            .prewarm_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            tok.cancel();
        }
    }

    pub fn cache_epoch(&self) -> String {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .cache_epoch
            .clone()
    }

    pub fn status(&self) -> Status {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        self.status_locked(&g)
    }

    fn status_locked(&self, g: &ClientInner) -> Status {
        Status {
            cache_epoch: g.cache_epoch.clone(),
            configured: !g.app_id.is_empty() && !g.app_secret.is_empty(),
            auth_gen: self.auth_gen(),
            authenticated: !g.auth_token.is_empty()
                && !g.app_id.is_empty()
                && !self.metadata_session_rejected(&g.cache_epoch),
            user_name: g.user_name.clone(),
            subscription: g.subscription.clone(),
            max_format_id: g.format_id,
            max_quality: quality_label(g.format_id).into(),
        }
    }

    pub(crate) fn set_on_rejected(&self, callback: impl Fn() + Send + Sync + 'static) {
        *self.on_rejected.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(callback));
    }

    pub fn is_connected(&self) -> bool {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        !g.auth_token.is_empty()
            && !g.app_id.is_empty()
            && !self.metadata_session_rejected(&g.cache_epoch)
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
            g.quality_gen += 1;
            g.format_id = fid;
            g.url_cache.clear();
        }
    }

    pub fn logout(&self) -> Status {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        g.install_login(PersistedCredentials::default());
        self.install_epoch(&mut g, new_cache_epoch());
        self.status_locked(&g)
    }

    // Only the namespace changes. Old KV records are unreachable and evicted normally.
    fn install_epoch(&self, g: &mut ClientInner, epoch: String) {
        if g.cache_epoch == epoch {
            return;
        }
        g.cache_epoch = epoch;
        g.track_cache.clear();
        g.url_cache.clear();
        self.auth_gen.fetch_add(1, Ordering::Release);
        if let Some(cancel) = self
            .prewarm_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            cancel.cancel();
        }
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
            self.install_epoch(&mut g, new_cache_epoch());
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
        if !new_tok.is_empty() && new_tok != g.auth_token {
            self.install_epoch(&mut g, new_cache_epoch());
            g.auth_token = new_tok.to_string();
            g.user_name.clear();
            g.subscription.clear();
        }
        g.url_cache.clear();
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
        g.configured_app_secret = false;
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
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        let overridden = g.auth_token != saved_token;
        let previous = catalog.get_pref(SESSION_EPOCH)?.unwrap_or_default();
        let owner = session_owner(&previous, &g.auth_token);
        let verified = !g.auth_token.is_empty()
            && previous.len() == 32
            && previous.bytes().all(|b| b.is_ascii_hexdigit())
            && catalog.get_pref(SESSION_OWNER)?.as_ref() == Some(&owner)
            && catalog.get_pref(SESSION_OVERRIDE)?.as_ref() == overridden.then_some(&owner);
        let epoch = if verified {
            previous
        } else {
            new_cache_epoch()
        };
        let owner = session_owner(&epoch, &g.auth_token);
        catalog.commit_remote_session(
            SOURCE_QOBUZ,
            SessionCredentials::Keep,
            &[
                (SESSION_EPOCH, Some(&epoch)),
                (SESSION_OWNER, Some(&owner)),
                (SESSION_OVERRIDE, overridden.then_some(owner.as_str())),
            ],
            !verified,
        )?;
        self.install_epoch(&mut g, epoch);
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
        let reset = login.as_ref().is_none_or(|next| g.switches_account(next));
        // A validated reauthentication also retires any persisted rejection of
        // the previous session. Keep the mirror when the identity is unchanged.
        let epoch = new_cache_epoch();
        let keep_override = login
            .as_ref()
            .is_some_and(|next| next.auth_token == g.auth_token)
            && catalog.get_pref(SESSION_OVERRIDE)?.is_some();
        // Application credentials supplied by the host are not account data.
        let mut login = login;
        if g.configured_app_secret
            && let Some(next) = &mut login
        {
            next.app_id.clear();
            next.app_secret.clear();
        }
        let data = login.as_ref().map(serde_json::to_string).transpose()?;
        let credentials = if keep_override {
            SessionCredentials::Keep
        } else {
            data.as_deref()
                .map_or(SessionCredentials::Delete, SessionCredentials::Set)
        };
        let next = login.unwrap_or_default();
        let owner = session_owner(&epoch, &next.auth_token);
        catalog.commit_remote_session(
            SOURCE_QOBUZ,
            credentials,
            &[
                (SESSION_EPOCH, Some(&epoch)),
                (SESSION_OWNER, Some(&owner)),
                (SESSION_OVERRIDE, keep_override.then_some(owner.as_str())),
            ],
            reset,
        )?;
        g.install_login(next);
        self.install_epoch(&mut g, epoch);
        let status = self.status_locked(&g);
        drop(g);
        catalog.notify_change();
        Ok(status)
    }

    pub(crate) fn apply_login(&self, login: PersistedCredentials) -> Status {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        self.install_epoch(&mut g, new_cache_epoch());
        g.install_login(login);
        self.status_locked(&g)
    }

    pub(crate) fn require_auth(&self) -> Result<()> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.app_id.is_empty()
            || g.auth_token.is_empty()
            || self.metadata_session_rejected(&g.cache_epoch)
        {
            return Err(QobuzError::Unauthenticated);
        }
        Ok(())
    }

    pub fn is_rate_limited(&self) -> bool {
        now_ms() < self.cooldown_until_ms.load(Ordering::Relaxed)
    }

    pub fn auth_gen(&self) -> u64 {
        self.auth_gen.load(Ordering::Acquire)
    }

    pub fn cached_track(&self, id: i64) -> Option<Track> {
        if id <= 0 {
            return None;
        }
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let (inserted, track) = g.track_cache.get(&id)?;
        let age = self
            .kv
            .as_ref()
            .map_or_else(now_ms, Namespaced::now_ms)
            .checked_sub(*inserted)?;
        (0..TRACK_RAM_TTL.as_millis() as i64)
            .contains(&age)
            .then(|| track.clone())
    }

    #[cfg(test)]
    pub(super) fn cache_track(&self, tr: Track) {
        self.cache_tracks(&[tr]);
    }

    #[cfg(test)]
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
        let inserted = self.kv.as_ref().map_or_else(now_ms, Namespaced::now_ms);
        for tr in tracks.iter().take(MAX_TRACK_CACHE_ENTRIES) {
            if tr.qobuz_track_id > 0 {
                g.track_cache
                    .insert(tr.qobuz_track_id, (inserted, tr.clone()));
            }
        }
        Ok(())
    }

    fn match_key(epoch: &str, kind: &str, fields: &[&str]) -> String {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        for field in fields {
            let normalized = norm_match_key(field);
            digest.update((normalized.len() as u64).to_be_bytes());
            digest.update(normalized);
        }
        format!("match:v3:{epoch}:{kind}:{:x}", digest.finalize())
    }

    #[cfg(test)]
    pub(super) fn cache_artist_name(&self, name: &str, id: i64, overwrite: bool) {
        let _ = self.cache_session_artist_name(self.auth_gen(), name, id, overwrite);
    }

    fn cache_session_artist_name(
        &self,
        generation: u64,
        name: &str,
        id: i64,
        overwrite: bool,
    ) -> Result<()> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if generation != self.auth_gen() {
            return Err(QobuzError::Unauthenticated);
        }
        let Some(kv) = &self.kv else { return Ok(()) };
        if norm_match_key(name).is_empty() || id < 0 {
            return Ok(());
        }
        let k = Self::match_key(&g.cache_epoch, "artist", &[name]);
        if !overwrite
            && let Ok(Some(raw)) = kv.get(&k)
            && std::str::from_utf8(&raw)
                .ok()
                .and_then(|s| s.parse::<i64>().ok())
                .is_some_and(|existing_id| existing_id > 0)
        {
            return Ok(());
        }
        let ttl = if id == 0 {
            ARTIST_MISS_TTL
        } else {
            ARTIST_NAME_TTL
        };
        let _ = kv.set(&k, id.to_string().as_bytes(), Ttl::After(ttl));
        Ok(())
    }

    pub(super) fn get_cached_artist_name(&self, name: &str) -> Option<i64> {
        let kv = self.kv.as_ref()?;
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.auth_token.is_empty() || self.metadata_session_rejected(&g.cache_epoch) {
            return None;
        }
        let k = Self::match_key(&g.cache_epoch, "artist", &[name]);
        let raw = kv.get(&k).ok()??;
        std::str::from_utf8(&raw)
            .ok()?
            .parse()
            .ok()
            .filter(|id| *id >= 0)
    }

    /// Returns a positively cached Qobuz artist ID for `name` (0 HTTP calls).
    pub fn cached_artist_id(&self, name: &str) -> Option<i64> {
        self.get_cached_artist_name(name).filter(|&id| id > 0)
    }

    #[cfg(test)]
    pub(super) fn put_cached_album_match(&self, artist: &str, title: &str, album_id: &str) {
        let _ = self.put_session_album_match(self.auth_gen(), artist, title, album_id);
    }

    fn put_session_album_match(
        &self,
        generation: u64,
        artist: &str,
        title: &str,
        album_id: &str,
    ) -> Result<()> {
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if generation != self.auth_gen() {
            return Err(QobuzError::Unauthenticated);
        }
        let Some(kv) = &self.kv else { return Ok(()) };
        let k = Self::match_key(&g.cache_epoch, "album", &[artist, title]);
        let ttl = if album_id.is_empty() {
            ALBUM_MISS_TTL
        } else {
            ALBUM_MATCH_TTL
        };
        let _ = kv.set(&k, album_id.as_bytes(), Ttl::After(ttl));
        Ok(())
    }

    pub(super) fn get_cached_album_match(&self, artist: &str, title: &str) -> Option<String> {
        let kv = self.kv.as_ref()?;
        let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.auth_token.is_empty() || self.metadata_session_rejected(&g.cache_epoch) {
            return None;
        }
        let k = Self::match_key(&g.cache_epoch, "album", &[artist, title]);
        let raw = kv.get(&k).ok()??;
        String::from_utf8(raw).ok()
    }

    pub(crate) async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        with_auth: bool,
    ) -> Result<T> {
        let generation = self.auth_gen();
        let raw = self
            .get_raw_json(path, params, with_auth, generation)
            .await?;
        let result = decode_qobuz_json(&raw);
        if with_auth && self.auth_gen() != generation {
            return Err(QobuzError::Unauthenticated);
        }
        result
    }

    async fn get_raw_json(
        &self,
        path: &str,
        params: &[(&str, &str)],
        with_auth: bool,
        generation: u64,
    ) -> Result<Vec<u8>> {
        let (app_id, token, epoch) = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            (
                g.app_id.clone(),
                g.auth_token.clone(),
                g.cache_epoch.clone(),
            )
        };
        let label = metadata::operation(path);
        let url = format!("{}{}", self.base_url, path);

        let mut last_err = QobuzError::Other("qobuz request failed".into());
        for attempt in 0..MAX_RETRY_ATTEMPTS {
            let _permit = self.dispatch_permit().await?;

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

            if with_auth
                && (generation != self.auth_gen() || self.metadata_session_rejected(&epoch))
            {
                return Err(QobuzError::Unauthenticated);
            }
            self.metadata.attempt(label);
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    drop(_permit);
                    last_err = QobuzError::Http(e.without_url());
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
                self.metadata.rate_limited(label);
                let delay = self.note_rate_limit(ra);
                drop(_permit);
                if attempt + 1 < MAX_RETRY_ATTEMPTS && delay <= Duration::from_secs(5) {
                    tokio::time::sleep(delay).await;
                    continue;
                }
                return Err(QobuzError::RateLimited);
            }

            if status == 401 {
                // A file URL can reject an app signature, not the account;
                // the stream producer must be able to try a backup secret.
                if with_auth && path != "/track/getFileUrl" {
                    self.reject_metadata_session(generation);
                }
                return Err(QobuzError::Unauthenticated);
            }
            if status == 404 {
                return Err(QobuzError::NotFound);
            }

            let body = resp
                .bytes()
                .await
                .map_err(|e| QobuzError::Http(e.without_url()))?
                .to_vec();
            if with_auth
                && (generation != self.auth_gen() || self.metadata_session_rejected(&epoch))
            {
                return Err(QobuzError::Unauthenticated);
            }
            self.metadata.bytes(label, body.len());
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
        let request = self
            .http
            .post(format!("{}{path}", self.base_url))
            .form(form);
        self.send_post(request, if with_auth { None } else { Some("") }, "mutation")
            .await
    }

    pub(crate) async fn post_form_json_with_token<T: DeserializeOwned>(
        &self,
        path: &str,
        form: &[(&str, &str)],
        token: &str,
    ) -> Result<T> {
        let request = self
            .http
            .post(format!("{}{path}", self.base_url))
            .form(form);
        // A failed login must not revoke the currently installed session.
        self.send_post(request, Some(token), "login").await
    }

    pub(crate) async fn post_json<B: serde::Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let request = self
            .http
            .post(format!("{}{path}", self.base_url))
            .json(body);
        self.send_post(request, None, "dynamic").await
    }

    async fn send_post<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
        explicit_token: Option<&str>,
        label: &'static str,
    ) -> Result<T> {
        let (generation, app_id, token) = {
            let g = self.inner.read().unwrap_or_else(|e| e.into_inner());
            (
                self.auth_gen(),
                g.app_id.clone(),
                explicit_token.unwrap_or(&g.auth_token).to_owned(),
            )
        };
        let check = || {
            if explicit_token.is_none() {
                self.require_auth()?;
                self.check_catalog_generation(generation)?;
            }
            Ok::<_, QobuzError>(())
        };
        check()?;
        let _permit = self.dispatch_permit().await?;
        check()?;
        let mut req = request.header("User-Agent", "Mozilla/5.0");
        if !app_id.is_empty() {
            req = req.header("X-App-Id", &app_id);
        }
        if !token.is_empty() {
            req = req.header("X-User-Auth-Token", token);
        }
        self.metadata.attempt(label);
        let resp = req
            .send()
            .await
            .map_err(|e| QobuzError::Http(e.without_url()))?;
        let status = resp.status().as_u16();
        if status == 429 {
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            self.metadata.rate_limited(label);
            self.note_rate_limit(ra);
            return Err(QobuzError::RateLimited);
        }
        if status == 401 {
            if explicit_token.is_none() {
                self.reject_metadata_session(generation);
            }
            return Err(QobuzError::Unauthenticated);
        }
        if status == 404 {
            return Err(QobuzError::NotFound);
        }
        let body = resp
            .bytes()
            .await
            .map_err(|e| QobuzError::Http(e.without_url()))?;
        check()?;
        self.metadata.bytes(label, body.len());
        if !(200..300).contains(&status) {
            return Err(QobuzError::Api {
                status,
                body: String::from_utf8_lossy(&body).chars().take(200).collect(),
            });
        }
        self.consecutive_429.store(0, Ordering::Relaxed);
        decode_qobuz_json(&body)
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

    async fn dispatch_permit(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        loop {
            self.wait_for_cooldown().await?;
            let permit = self
                .req_sem
                .acquire()
                .await
                .map_err(|_| QobuzError::Other("semaphore closed".into()))?;
            // A different dispatch can extend the cooldown while we queue.
            if !self.is_rate_limited() {
                return Ok(permit);
            }
        }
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
        let delay = Duration::from_secs(secs);
        let target = now_ms().saturating_add(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX));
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
        // Honor the complete provider cooldown, including long outages.
        // A delay beyond the HTTP date range (year 9999) isn't a valid
        // dispatch deadline. Treat it as malformed rather than saturating.
        let latest = 253_402_300_799 - chrono::Utc::now().timestamp();
        return (s > 0 && s <= latest as u64).then_some(s);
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

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::metadata::cache_key_for_req;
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
            cache_key_for_req("/x", &[("a", "2"), ("app_id", "9"), ("z", "1")])
        );
        let key = cache_key_for_req("/s", &[("query", "  Jazz ")]);
        assert_eq!(key, cache_key_for_req("/s", &[("query", "jazz")]));
        assert!(!key.contains("jazz"));
        assert_ne!(
            cache_key_for_req("/s", &[("a", "x&b=y")]),
            cache_key_for_req("/s", &[("a", "x"), ("b", "y")])
        );
        assert_ne!(
            cache_key_for_req("/s", &[("a", "x"), ("a", "y")]),
            cache_key_for_req("/s", &[("a", "y"), ("a", "x")])
        );
    }

    #[test]
    fn retry_after_parses_seconds_http_date_and_rejects_garbage() {
        assert_eq!(parse_retry_after_secs("5"), Some(5));
        assert_eq!(parse_retry_after_secs(" 7 "), Some(7));
        assert_eq!(parse_retry_after_secs("0"), None);
        assert_eq!(parse_retry_after_secs("18446744073709551615"), None);
        assert_eq!(parse_retry_after_secs("3600"), Some(3600));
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
        assert_eq!(c.note_rate_limit("600"), Duration::from_secs(600));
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
        let switch = c.clone();
        let old_page: Result<String> = c
            .get_cached_json_valid("/page", late, ttl, move |_| {
                switch.set_credentials("", "", "second");
                true
            })
            .await;
        assert!(matches!(old_page, Err(QobuzError::Unauthenticated)));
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
        assert_eq!(c.auth_gen(), gen0 + 1);
        let gen0 = c.auth_gen();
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
    fn failed_session_commit_keeps_old_credentials_and_visibility() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        let catalog = Catalog::open(db.to_str().unwrap(), vec![]).unwrap();
        let c = Client::new(Config {
            auth_token: "override".into(),
            ..Default::default()
        });
        c.reconcile_library_session(&catalog, "").unwrap();
        let before = serde_json::to_value(c.status()).unwrap();
        let prefs = catalog.list_prefs().unwrap();
        let album = crate::library::Album {
            id: "qobuz:a".into(),
            available: true,
            ..Default::default()
        };
        catalog
            .store()
            .replace_provider(SOURCE_QOBUZ, "remote", &[album], &[], true)
            .unwrap();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_change BEFORE DELETE ON app_prefs
             WHEN OLD.key = 'qobuz.environment_session'
             BEGIN SELECT RAISE(ABORT, 'simulated failure'); END;",
            )
            .unwrap();
        let login = PersistedCredentials {
            auth_token: "other".into(),
            ..Default::default()
        };
        assert!(c.commit_library_session(&catalog, Some(login)).is_err());
        assert_eq!(c.export_credentials().auth_token, "override");
        assert_eq!(serde_json::to_value(c.status()).unwrap(), before);
        assert_eq!(catalog.list_prefs().unwrap(), prefs);
        assert!(catalog.has_album("qobuz:a"));
        assert!(
            catalog
                .get_provider_credentials::<PersistedCredentials>(SOURCE_QOBUZ)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn epoch_environment_login_commits_only_the_issued_token() {
        let app = axum::Router::new().route(
            "/user/login",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({"user_auth_token": "issued"}))
            }),
        );
        let (base_url, server) = spawn_mock(app).await;
        let catalog = Catalog::open(":memory:", vec![]).unwrap();
        let c = client(&base_url);
        c.reconcile_library_session(&catalog, "").unwrap();
        let previous = c.cache_epoch();
        c.commit_library_session(&catalog, Some(c.export_credentials()))
            .unwrap();
        assert!(
            catalog
                .get_provider_credentials::<PersistedCredentials>(SOURCE_QOBUZ)
                .unwrap()
                .is_none()
        );
        let status = c
            .login_library_session(&catalog, "name", "host-password")
            .await
            .unwrap();
        server.abort();
        assert_ne!(status.cache_epoch, previous);
        assert_eq!(status.cache_epoch, c.cache_epoch());
        assert!(catalog.get_pref(SESSION_OVERRIDE).unwrap().is_none());
        let saved = catalog
            .get_provider_credentials::<PersistedCredentials>(SOURCE_QOBUZ)
            .unwrap()
            .unwrap();
        assert_eq!(saved.auth_token, "issued");
        assert!(saved.app_secret.is_empty());
        let restarted = Client::new(Config::default());
        restarted.restore_credentials(saved);
        restarted
            .reconcile_library_session(&catalog, "issued")
            .unwrap();
        assert_eq!(restarted.cache_epoch(), status.cache_epoch);
        let logged_out = restarted.commit_library_session(&catalog, None).unwrap();
        assert_ne!(logged_out.cache_epoch, status.cache_epoch);
        assert_eq!(
            catalog.get_pref(SESSION_EPOCH).unwrap(),
            Some(logged_out.cache_epoch)
        );
    }

    #[test]
    fn epoch_is_opaque_and_isolates_unreconciled_clients() {
        let epoch = |token: &str| {
            let c = Client::new(Config {
                auth_token: token.into(),
                ..Default::default()
            });
            serde_json::to_value(c.status()).unwrap()["cacheEpoch"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let first = epoch("first");
        assert!(!first.is_empty() && !first.contains("first"));
        assert_ne!(first, epoch("second"));
        assert_ne!(first, epoch("first"));
    }

    #[test]
    fn epoch_restart_and_switch_fence_ram_and_match_caches() {
        let clock = Arc::new(AtomicI64::new(1));
        let now = clock.clone();
        let cache = Cache::open(
            ":memory:",
            CacheOptions {
                now_fn: Some(Arc::new(move || now.load(Ordering::Relaxed))),
                ..Default::default()
            },
        )
        .unwrap();
        let catalog = Catalog::open(":memory:", vec![]).unwrap();
        let open = |token: &str| {
            let c = Client::new(Config {
                cache: Some(cache.clone()),
                app_id: "100".into(),
                auth_token: token.into(),
                ..Default::default()
            });
            c.reconcile_library_session(&catalog, "saved").unwrap();
            c
        };
        let c = open("env");
        let epoch = c.cache_epoch();
        let tr = Track {
            qobuz_track_id: 123,
            ..Default::default()
        };
        c.cache_track(tr.clone());
        assert!(c.cached_track(123).is_some());
        clock.fetch_add(TRACK_RAM_TTL.as_millis() as i64, Ordering::Relaxed);
        assert!(c.cached_track(123).is_none());
        c.cache_artist_name("Artist", 42, true);
        c.put_cached_album_match("Artist", "Title", "id");
        drop(c);
        let c = open("env");
        assert_eq!(c.cache_epoch(), epoch);
        assert_eq!(c.cached_artist_id("Artist"), Some(42));
        assert_eq!(
            c.get_cached_album_match("Artist", "Title").as_deref(),
            Some("id")
        );
        let generation = c.auth_gen();
        c.set_credentials("", "", "other");
        assert!(c.cache_session_tracks(generation, &[tr]).is_err());
        assert!(
            c.cache_session_artist_name(generation, "Artist", 42, true)
                .is_err()
        );
        assert!(
            c.put_session_album_match(generation, "Artist", "Title", "id")
                .is_err()
        );
        assert!(c.cached_track(123).is_none());
        assert!(c.cached_artist_id("Artist").is_none());
        assert!(c.get_cached_album_match("Artist", "Title").is_none());
        catalog.delete_pref(SESSION_OVERRIDE).unwrap();
        let recovered = open("env");
        assert_ne!(recovered.cache_epoch(), epoch);
        assert!(recovered.cached_artist_id("Artist").is_none());
        assert_ne!(open("saved").cache_epoch(), recovered.cache_epoch());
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
        saved.reconcile_library_session(&catalog, "saved").unwrap();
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

#[cfg(test)]
mod metadata_tests;
