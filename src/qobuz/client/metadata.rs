//! Only explicitly opted-in provider reads enter this cache. The disk key is
//! durable across process restarts; in-flight ownership is deliberately not.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::{Weak, atomic::AtomicBool};

tokio::task_local!(static PREWARM: ());

/// Tag nested provider reads without changing the typed catalog APIs.
pub(crate) async fn prewarm<F: Future>(work: F) -> F::Output {
    PREWARM.scope((), work).await
}

const MAX_FAILURES: usize = 2048;
const DEADLINE: Duration = Duration::from_secs(30);
const DYNAMIC_PATH: &str = "/dynamic/suggest";
const DYNAMIC_TTL: Duration = Duration::from_secs(5 * 60);
const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(86400);

#[derive(Clone, Copy)]
struct Policy {
    label: &'static str,
    fresh: Duration,
    maximum: Duration,
}

impl Policy {
    fn for_read(path: &str, ttl: Duration) -> Self {
        let (label, fresh, maximum) = match path {
            "/album/get" => ("album", ttl, 30 * DAY),
            "/track/get" => ("track", ttl, 30 * DAY),
            "/artist/get" => ("artist", ttl, 30 * DAY),
            "/artist/page" => ("artist_page", ttl, 30 * DAY),
            "/artist/search" | "/catalog/search" => ("search", ttl.min(HOUR), 6 * HOUR),
            "/playlist/search" => ("playlist_search", ttl, 6 * HOUR),
            "/playlist/get" => ("playlist", ttl, DAY),
            "/genre/list" => ("genres", ttl, 7 * DAY),
            "/album/suggest" | "/artist/getSimilarArtists" => ("similar", 6 * HOUR, DAY),
            "/radio/artist" | "/radio/album" | "/radio/track" => ("radio", ttl, HOUR),
            DYNAMIC_PATH => ("dynamic", DYNAMIC_TTL, DYNAMIC_TTL),
            "/discover/index"
            | "/discover/newReleases"
            | "/discover/idealDiscography"
            | "/discover/albumOfTheWeek"
            | "/album/getFeatured" => ("discover", ttl, 6 * HOUR),
            _ => ("other", ttl, ttl),
        };
        Self {
            label,
            fresh: fresh.min(maximum),
            maximum,
        }
    }
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Counters {
    demand: u64,
    prewarm: u64,
    fresh_hits: u64,
    stale_hits: u64,
    misses: u64,
    joined_flights: u64,
    upstream_attempts: u64,
    refresh_successes: u64,
    refresh_failures: u64,
    rate_limits: u64,
    bytes: u64,
    backoffs: u64,
    deferred: u64,
}

struct Failure {
    until_ms: i64,
    exponent: u32,
}

pub(super) struct Metadata {
    owner: Weak<Client>,
    flights: SingleFlight<(u64, String), Arc<Vec<u8>>, Arc<QobuzError>>,
    foreground: Arc<Semaphore>,
    background: Arc<Semaphore>,
    warming: Arc<Semaphore>,
    pub(super) shutdown: CancellationToken,
    failures: Mutex<HashMap<String, Failure>>,
    counters: Mutex<HashMap<&'static str, Counters>>,
    rejected: Mutex<Option<String>>,
    degraded: AtomicBool,
}

impl Metadata {
    pub(super) fn new(owner: Weak<Client>, kv: Option<&Namespaced>) -> Self {
        let revoked = kv.map_or(Ok(None), Namespaced::revoked_epoch);
        let degraded = revoked.is_err();
        Self {
            owner,
            flights: SingleFlight::new(),
            foreground: Arc::new(Semaphore::new(64)),
            background: Arc::new(Semaphore::new(1)),
            warming: Arc::new(Semaphore::new(1)),
            shutdown: CancellationToken::new(),
            failures: Mutex::default(),
            counters: Mutex::default(),
            rejected: Mutex::new(revoked.unwrap_or_default()),
            degraded: AtomicBool::new(degraded),
        }
    }

    fn count(&self, label: &'static str, update: impl FnOnce(&mut Counters)) {
        let mut counters = self.counters.lock().unwrap_or_else(|e| e.into_inner());
        update(counters.entry(label).or_default());
    }

    pub(super) fn degraded(&self) {
        self.degraded.store(true, Ordering::Relaxed);
    }

    pub(super) fn blocked(&self, key: &str, now: i64) -> bool {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .is_some_and(|failure| failure.until_ms > now)
    }

    pub(super) fn backoff(&self, key: &str, now: i64) {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        let exponent = failures.remove(key).map_or(0, |f| (f.exponent + 1).min(8));
        if failures.len() >= MAX_FAILURES
            && let Some(oldest) = failures
                .iter()
                .min_by_key(|(_, f)| f.until_ms)
                .map(|(k, _)| k.clone())
        {
            failures.remove(&oldest);
        }
        let delay = (rand::random_range(1000..=1250i64) << exponent).min(300_000);
        failures.insert(
            key.to_owned(),
            Failure {
                until_ms: now.saturating_add(delay),
                exponent,
            },
        );
    }
}

#[derive(Clone)]
struct Scope {
    generation: u64,
    epoch: String,
    prefix: String,
}

fn namespace(base_url: &str, epoch: &str) -> String {
    format!("metadata:v2:{}:", digest(&(base_url, epoch)))
}

impl Scope {
    fn capture(client: &Client) -> Result<Self> {
        let g = client.inner.read().unwrap_or_else(|e| e.into_inner());
        if g.auth_token.is_empty() || g.app_id.is_empty() || g.cache_epoch.is_empty() {
            return Err(QobuzError::Unauthenticated);
        }
        let scope = Self {
            generation: client.auth_gen(),
            epoch: g.cache_epoch.clone(),
            prefix: namespace(&client.base_url, &g.cache_epoch),
        };
        scope.check_locked(client, &g)?;
        Ok(scope)
    }

    fn check(&self, client: &Client) -> Result<()> {
        let g = client.inner.read().unwrap_or_else(|e| e.into_inner());
        self.check_locked(client, &g)
    }

    fn check_locked(&self, client: &Client, g: &ClientInner) -> Result<()> {
        if self.generation != client.auth_gen()
            || self.epoch != g.cache_epoch
            || g.auth_token.is_empty()
            || g.app_id.is_empty()
            || client.metadata.shutdown.is_cancelled()
        {
            return Err(QobuzError::Unauthenticated);
        }
        if client.metadata_session_rejected(&self.epoch) {
            return Err(QobuzError::Unauthenticated);
        }
        Ok(())
    }

    fn key(&self, path: &str, params: &[(&str, &str)]) -> String {
        format!("{}{}", self.prefix, cache_key_for_req(path, params))
    }
}

fn digest(value: &impl serde::Serialize) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(value).expect("serialize request tuple"),
    ))
}

pub(super) fn cache_key_for_req(path: &str, params: &[(&str, &str)]) -> String {
    let mut pairs: Vec<_> = params
        .iter()
        .filter(|(k, _)| *k != "app_id")
        .map(|&(k, v)| {
            (
                k,
                if k == "query" {
                    v.trim().to_ascii_lowercase()
                } else {
                    v.to_owned()
                },
            )
        })
        .collect();
    // Stable: repeated names can encode ordered lists.
    pairs.sort_by_key(|(k, _)| *k);
    digest(&(2, "GET", path, pairs))
}

// Keep the original wire JSON intact. A fixed header avoids escaping the body
// or serializing every byte as an integer in a JSON array.
struct Entry {
    fresh: bool,
    raw: Vec<u8>,
}

impl Entry {
    fn encode(raw: &[u8], now: i64, policy: Policy) -> Vec<u8> {
        let mut out = Vec::with_capacity(20 + raw.len());
        out.extend_from_slice(b"QMD2");
        out.extend_from_slice(&now.to_be_bytes());
        out.extend_from_slice(
            &now.saturating_add(policy.fresh.as_millis() as i64)
                .to_be_bytes(),
        );
        out.extend_from_slice(raw);
        out
    }

    fn read(client: &Client, key: &str, policy: Policy) -> Option<Self> {
        if client.metadata.degraded.load(Ordering::Relaxed) {
            return None;
        }
        let kv = client.kv.as_ref()?;
        let mut bytes = kv
            .get(key)
            .inspect_err(|_| client.metadata.degraded())
            .ok()??;
        if bytes.len() <= 20 || !bytes.starts_with(b"QMD2") {
            return None;
        }
        let fetched = i64::from_be_bytes(bytes[4..12].try_into().ok()?);
        let fresh = i64::from_be_bytes(bytes[12..20].try_into().ok()?);
        let now = kv.now_ms();
        let age = now.checked_sub(fetched)?;
        if age < 0
            || fresh < fetched
            || age >= policy.maximum.as_millis() as i64
            || fresh > fetched.saturating_add(policy.maximum.as_millis() as i64)
        {
            return None;
        }
        bytes.drain(..20);
        Some(Self {
            fresh: now < fresh && age < policy.fresh.as_millis() as i64,
            raw: bytes,
        })
    }
}

pub(super) fn operation(path: &str) -> &'static str {
    match path {
        "/track/getFileUrl" => "stream",
        "/favorite/getUserFavorites" => "favorites",
        "/playlist/getUserPlaylists" => "owned_playlists",
        _ => Policy::for_read(path, Duration::ZERO).label,
    }
}

impl Metadata {
    pub(super) fn playlist_hit(&self, stale: Option<bool>) {
        self.count("playlist", |c| {
            c.demand += 1;
            match stale {
                Some(true) => c.stale_hits += 1,
                Some(false) => c.fresh_hits += 1,
                None => c.misses += 1,
            }
        });
    }

    pub(super) fn playlist_join(&self) {
        self.count("playlist", |c| c.joined_flights += 1);
    }

    pub(super) fn playlist_result(&self, key: &str, refresh: bool, success: bool) {
        if success {
            self.failures
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(key);
        }
        if refresh {
            self.count("playlist", |c| {
                if success {
                    c.refresh_successes += 1
                } else {
                    c.refresh_failures += 1
                }
            });
        }
    }

    pub(super) fn attempt(&self, label: &'static str) {
        self.count(label, |c| c.upstream_attempts += 1);
    }
    pub(super) fn rate_limited(&self, label: &'static str) {
        self.count(label, |c| c.rate_limits += 1);
    }
    pub(super) fn bytes(&self, label: &'static str, bytes: usize) {
        self.count(label, |c| c.bytes += bytes as u64);
    }
}

// GET parameters stay borrowed on cache hits. Dynamic suggestions are the
// only read-only POST; login and mutations never enter this pipeline.
enum Input<P> {
    Get(P),
    Dynamic { body: Vec<u8>, generation: u64 },
}

impl Input<&[(&str, &str)]> {
    fn key(&self, scope: &Scope, path: &str) -> Result<String> {
        match self {
            Self::Get(params) => Ok(scope.key(path, params)),
            Self::Dynamic { body, generation } => {
                if *generation != scope.generation {
                    return Err(QobuzError::Unauthenticated);
                }
                // Hash the exact serialized request, never the resolved queue.
                let hash = Sha256::new()
                    .chain_update(b"POST ")
                    .chain_update(path)
                    .chain_update([0])
                    .chain_update(body);
                Ok(format!("{}{:x}", scope.prefix, hash.finalize()))
            }
        }
    }

    fn into_owned(self) -> Input<Vec<(String, String)>> {
        match self {
            Self::Get(params) => Input::Get(
                params
                    .iter()
                    .map(|&(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            ),
            Self::Dynamic { body, generation } => Input::Dynamic { body, generation },
        }
    }
}

struct Read {
    scope: Scope,
    key: String,
    path: String,
    input: Input<Vec<(String, String)>>,
    policy: Policy,
    refresh: bool,
}

fn decode<T: DeserializeOwned>(raw: &[u8], valid: &impl Fn(&T) -> bool) -> Result<T> {
    let parsed = decode_qobuz_json(raw)?;
    if !valid(&parsed) {
        return Err(QobuzError::Other("invalid Qobuz metadata response".into()));
    }
    Ok(parsed)
}

// Several provider list DTOs use serde defaults. Check the wire container
// before publication so an error object cannot become a successful empty page.
// Qobuz also represents an explicitly empty recommendation list as null.
fn validate_list(path: &str, raw: &[u8]) -> Result<()> {
    let field = match path {
        "/genre/list" => "genres",
        "/discover/index" => "containers",
        "/discover/newReleases" | "/discover/idealDiscography" | "/discover/albumOfTheWeek" => {
            "items"
        }
        "/album/getFeatured" | "/album/suggest" => "albums",
        "/artist/getSimilarArtists" => "artists",
        "/radio/artist" | "/radio/album" | "/radio/track" | DYNAMIC_PATH => "tracks",
        "/playlist/search" => "playlists",
        _ => return Ok(()),
    };
    let value: serde_json::Value = serde_json::from_slice(raw)?;
    if value.get(field).is_some_and(|container| match field {
        "containers" => container.is_object(),
        "items" => container.is_array(),
        _ if container.is_null() => matches!(field, "albums" | "artists" | "tracks"),
        _ => container["items"].is_array(),
    }) {
        Ok(())
    } else {
        Err(QobuzError::Other("incomplete Qobuz metadata list".into()))
    }
}

fn shared_error(err: Arc<QobuzError>) -> QobuzError {
    match &*err {
        QobuzError::RateLimited => QobuzError::RateLimited,
        QobuzError::Unauthenticated => QobuzError::Unauthenticated,
        QobuzError::NotFound => QobuzError::NotFound,
        QobuzError::Api { status, body } => QobuzError::Api {
            status: *status,
            body: body.clone(),
        },
        _ => QobuzError::Other(err.to_string()),
    }
}

impl Client {
    /// Safe to call under the credentials lock, including during startup.
    pub(crate) fn metadata_session_rejected(&self, epoch: &str) -> bool {
        self.metadata
            .rejected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_deref()
            == Some(epoch)
    }

    pub(super) fn reject_metadata_session(&self, generation: u64) {
        let mut g = self.inner.write().unwrap_or_else(|e| e.into_inner());
        if self.auth_gen() != generation || self.metadata_session_rejected(&g.cache_epoch) {
            return;
        }
        g.track_cache.clear();
        g.url_cache.clear();
        *self
            .metadata
            .rejected
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(g.cache_epoch.clone());
        if let Some(kv) = &self.kv {
            if kv.revoke_epoch(&g.cache_epoch).is_err() {
                self.metadata.degraded();
            }
            let prefix = namespace(&self.base_url, &g.cache_epoch);
            if kv.del_prefix(&prefix).is_err() {
                self.metadata.degraded();
            }
        }
        // Listeners inspect the current session. Never call them under a credentials lock.
        drop(g);
        let callback = self
            .on_rejected
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(notify) = callback {
            notify();
        }
    }

    pub fn metadata_cache_stats(&self) -> serde_json::Value {
        let counters = self
            .metadata
            .counters
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "operations": &*counters,
            "persistent": self.kv.as_ref().is_some_and(Namespaced::is_persistent),
            "degraded": self.kv.is_none() || self.metadata.degraded.load(Ordering::Relaxed),
        })
    }

    pub(super) fn metadata_now(&self) -> i64 {
        self.kv.as_ref().map_or_else(now_ms, Namespaced::now_ms)
    }

    pub(crate) fn peek_cached_json<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Option<T> {
        let scope = Scope::capture(self).ok()?;
        let entry = Entry::read(
            self,
            &scope.key(path, params),
            Policy::for_read(path, ALBUM_CACHE_TTL),
        )?;
        let result = decode_qobuz_json(&entry.raw).ok()?;
        scope.check(self).ok()?;
        Some(result)
    }

    pub(crate) fn has_cached_json(&self, path: &str, params: &[(&str, &str)]) -> bool {
        self.peek_cached_json::<serde_json::Value>(path, params)
            .is_some()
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
        F: Fn(&T) -> bool + Send + Sync + 'static,
    {
        self.read_metadata(path, Input::Get(params), ttl, valid, true)
            .await
    }

    pub(crate) async fn get_fresh_json_valid<T, F>(
        &self,
        path: &str,
        params: &[(&str, &str)],
        ttl: Duration,
        valid: F,
    ) -> Result<T>
    where
        T: DeserializeOwned,
        F: Fn(&T) -> bool + Send + Sync + 'static,
    {
        self.read_metadata(path, Input::Get(params), ttl, valid, false)
            .await
    }

    pub(crate) async fn dynamic_candidates<T: DeserializeOwned>(
        &self,
        generation: u64,
        body: Vec<u8>,
    ) -> Result<T> {
        self.read_metadata(
            DYNAMIC_PATH,
            Input::Dynamic { body, generation },
            DYNAMIC_TTL,
            |_| true,
            false,
        )
        .await
    }

    async fn read_metadata<T, F>(
        &self,
        path: &str,
        input: Input<&[(&str, &str)]>,
        ttl: Duration,
        valid: F,
        allow_stale: bool,
    ) -> Result<T>
    where
        T: DeserializeOwned,
        F: Fn(&T) -> bool + Send + Sync + 'static,
    {
        let scope = Scope::capture(self)?;
        let key = input.key(&scope, path)?;
        let policy = Policy::for_read(path, ttl);
        let warming = PREWARM.try_with(|_| ()).is_ok();
        self.metadata.count(policy.label, |c| {
            if warming {
                c.prewarm += 1;
            } else {
                c.demand += 1;
            }
        });
        let hit = Entry::read(self, &key, policy).and_then(|entry| {
            // A background consumer has no foreground latency to hide and
            // may persist its output for the rest of the day.
            if !entry.fresh && (warming || !allow_stale) {
                return None;
            }
            decode(&entry.raw, &valid).ok().map(|v| (v, entry.fresh))
        });
        if let Some((value, true)) = hit {
            self.metadata.count(policy.label, |c| c.fresh_hits += 1);
            scope.check(self)?;
            return Ok(value);
        }
        let refresh = hit.is_some();
        self.metadata.count(policy.label, |c| {
            if refresh {
                c.stale_hits += 1;
            } else {
                c.misses += 1;
            }
        });
        if self.metadata.blocked(&key, self.metadata_now()) {
            self.metadata.count(policy.label, |c| c.backoffs += 1);
            scope.check(self)?;
            return hit.map(|(v, _)| v).ok_or(QobuzError::RateLimited);
        }
        let request = Read {
            scope: scope.clone(),
            key: key.clone(),
            path: path.into(),
            input: input.into_owned(),
            policy,
            refresh,
        };
        let owner = self
            .metadata
            .owner
            .upgrade()
            .ok_or(QobuzError::Unauthenticated)?;
        let valid = Arc::new(valid);
        let validator = valid.clone();
        let flight = self
            .metadata
            .flights
            .try_start((scope.generation, key), || {
                let slots = if warming {
                    if self.req_sem.available_permits() < 2
                        || self.metadata.background.available_permits() == 0
                    {
                        return None;
                    }
                    &self.metadata.warming
                } else if refresh {
                    &self.metadata.background
                } else {
                    &self.metadata.foreground
                };
                let slot = slots.clone().try_acquire_owned().ok()?;
                Some(async move {
                    let _slot = slot;
                    let work = owner.produce_metadata(request, &*validator);
                    let result = if warming {
                        prewarm(work).await
                    } else {
                        work.await
                    };
                    result.map(Arc::new).map_err(Arc::new)
                })
            });
        let Some((joined, waiter)) = flight else {
            self.metadata.count(policy.label, |c| c.deferred += 1);
            scope.check(self)?;
            return hit.map(|(v, _)| v).ok_or(QobuzError::RateLimited);
        };
        if joined {
            self.metadata.count(policy.label, |c| c.joined_flights += 1);
        }
        if let Some((value, _)) = hit {
            scope.check(self)?;
            return Ok(value);
        }
        let raw = waiter.await.map_err(shared_error)?;
        let value = decode(&raw, &*valid)?;
        scope.check(self)?;
        Ok(value)
    }

    async fn produce_metadata<T: DeserializeOwned>(
        &self,
        read: Read,
        valid: &impl Fn(&T) -> bool,
    ) -> Result<Vec<u8>> {
        let state = &self.metadata;
        let label = read.policy.label;
        read.scope.check(self)?;
        if let Some(entry) = Entry::read(self, &read.key, read.policy)
            && entry.fresh
            && decode(&entry.raw, valid).is_ok()
        {
            read.scope.check(self)?;
            return Ok(entry.raw);
        }
        if state.blocked(&read.key, self.metadata_now()) {
            return Err(QobuzError::RateLimited);
        }
        let fetch = async {
            match read.input {
                Input::Get(params) => {
                    let pairs: Vec<_> = params
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    self.get_raw_json(&read.path, &pairs, true, read.scope.generation)
                        .await
                }
                Input::Dynamic { body, generation } => {
                    let request = self
                        .http
                        .post(format!("{}{DYNAMIC_PATH}", self.base_url))
                        .header("Content-Type", "application/json")
                        .body(body);
                    self.send_post(request, None, label, generation).await
                }
            }
        };
        let result = tokio::select! {
            biased;
            _ = state.shutdown.cancelled() => return Err(QobuzError::Unauthenticated),
            r = tokio::time::timeout(DEADLINE, fetch) => r.unwrap_or(Err(QobuzError::RateLimited)),
        }
        .and_then(|raw| {
            validate_list(&read.path, &raw)?;
            decode(&raw, valid)?;
            Ok(raw)
        });
        // Fence publication against both an account change and a simultaneous
        // rejection. Never run caller validation under the credentials lock.
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        if read.refresh && result.is_err() {
            state.count(label, |c| c.refresh_failures += 1);
        }
        read.scope.check_locked(self, &guard)?;
        match &result {
            Ok(raw) => {
                state
                    .failures
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&read.key);
                if let Some(kv) = &self.kv
                    && !read.policy.maximum.is_zero()
                {
                    let bytes = Entry::encode(raw, kv.now_ms(), read.policy);
                    if kv
                        .set(&read.key, &bytes, Ttl::After(read.policy.maximum))
                        .is_err()
                    {
                        state.degraded();
                    }
                }
            }
            Err(
                QobuzError::NotFound
                | QobuzError::Api {
                    status: 403 | 410, ..
                },
            ) => {
                if let Some(kv) = &self.kv
                    && kv.del(&read.key).is_err()
                {
                    state.degraded();
                }
            }
            Err(_) => state.backoff(&read.key, self.metadata_now()),
        }
        if read.refresh && result.is_ok() {
            state.count(label, |c| c.refresh_successes += 1);
        }
        result
    }
}
