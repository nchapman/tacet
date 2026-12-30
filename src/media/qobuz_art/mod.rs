//! Public Qobuz artwork only. Source identity survives changes of content;
//! variants share immutable validated bytes, not a provider URL or a user ID.
mod download;
mod store;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

use super::art::{
    ART_FORMAT_JPEG, ART_FORMAT_WEBP, ArtFormat, accepts_webp, decode, resize_and_encode,
};
use crate::singleflight::SingleFlight;
use download::{Cdn, Download, Downloader, MAX_BYTES, Validators};
use store::{Limits, Mapping, Store, valid_hash};

const DAY: i64 = 86400;
const MAX_AGE: i64 = 90 * DAY;
const DENIAL_COOLDOWN: i64 = 5 * 60;
const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const BAD_IMAGE: StatusCode = StatusCode::BAD_GATEWAY;

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Clone)]
struct Source {
    content: String,
    data: Bytes,
    fresh_until: i64,
}

#[derive(Clone)]
struct Variant {
    data: Bytes,
    mime: &'static str,
    etag: String,
}

impl Variant {
    fn new(data: Bytes, mime: &'static str) -> Self {
        Self {
            etag: format!("\"{}\"", digest(&data)),
            data,
            mime,
        }
    }
}

pub(super) struct Service {
    pub(super) store: Store,
    cdn: Arc<dyn Downloader>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    sources: SingleFlight<String, Source, StatusCode>,
    variants: SingleFlight<String, Variant, StatusCode>,
    producers: Arc<Semaphore>,
    network: Semaphore,
    codec: Arc<Semaphore>,
    downloads: AtomicU64,
    encodes: AtomicU64,
    joins: AtomicU64,
    hits: AtomicU64,
    stale: AtomicU64,
    failures: AtomicU64,
}

impl Service {
    pub fn open(dir: &Path) -> Option<Arc<Self>> {
        let clock = Arc::new(|| chrono::Utc::now().timestamp());
        match Store::open(dir, Limits::default(), clock()) {
            Ok(store) => Some(Self::new(store, Arc::new(Cdn), clock)),
            Err(_) => {
                tracing::warn!("artwork index unavailable; public artwork disabled");
                None
            }
        }
    }

    fn new(
        store: Store,
        cdn: Arc<dyn Downloader>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            cdn,
            clock,
            sources: SingleFlight::new(),
            variants: SingleFlight::new(),
            producers: Arc::new(Semaphore::new(16)),
            network: Semaphore::new(4),
            codec: Arc::new(Semaphore::new(1)),
            downloads: AtomicU64::new(0),
            encodes: AtomicU64::new(0),
            joins: AtomicU64::new(0),
            hits: AtomicU64::new(0),
            stale: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        })
    }

    pub fn register(&self, url: &str) -> Option<String> {
        self.store.register(url, (self.clock)())
    }

    pub fn current(&self, id: &str) -> Option<String> {
        let mapping = self.store.mapping(id, (self.clock)())?;
        let mut path = format!("/media/art/qobuz/{id}");
        if let Some(hash) = mapping.content {
            path.push_str(&format!("?v={hash}"));
        }
        Some(path)
    }

    pub fn stats(&self) -> serde_json::Value {
        let mut stats = self.store.stats();
        stats["downloads"] = self.downloads.load(Relaxed).into();
        stats["encodes"] = self.encodes.load(Relaxed).into();
        stats["joinedFlights"] = self.joins.load(Relaxed).into();
        stats["freshHits"] = self.hits.load(Relaxed).into();
        stats["staleHits"] = self.stale.load(Relaxed).into();
        stats["failures"] = self.failures.load(Relaxed).into();
        stats
    }

    // Reserve only for new producers. Keep the permit even if every HTTP
    // waiter cancels, so abandoned requests cannot bypass admission limits.
    async fn share<T, F>(
        &self,
        flights: &SingleFlight<String, T, StatusCode>,
        key: String,
        task: F,
    ) -> Result<T, StatusCode>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, StatusCode>> + Send + 'static,
    {
        let (joined, wait) = flights
            .try_start(key, || {
                let slot = self.producers.clone().try_acquire_owned().ok()?;
                Some(async move {
                    let _permit = slot;
                    task.await
                })
            })
            .ok_or(BUSY)?;
        self.joins.fetch_add(joined as u64, Relaxed);
        wait.await
    }

    pub async fn serve(self: &Arc<Self>, id: &str, width: u32, headers: &HeaderMap) -> Response {
        if !valid_hash(id) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let source = match self
            .share(
                &self.sources,
                id.to_owned(),
                self.clone().source(id.to_owned()),
            )
            .await
        {
            Ok(s) => s,
            Err(status) => return status.into_response(),
        };
        let fmt = if headers
            .get_all(header::ACCEPT)
            .iter()
            .any(|v| v.to_str().is_ok_and(accepts_webp))
        {
            ART_FORMAT_WEBP
        } else {
            ART_FORMAT_JPEG
        };
        let key = variant_key(&source.content, width, fmt);
        let fresh_until = source.fresh_until;
        match self
            .share(
                &self.variants,
                key.clone(),
                self.clone().variant(source, width, fmt, key),
            )
            .await
        {
            Ok(v) => respond(v, headers, fresh_until - (self.clock)()),
            Err(status) => status.into_response(),
        }
    }

    async fn source(self: Arc<Self>, id: String) -> Result<Source, StatusCode> {
        let now = (self.clock)();
        let this = self.clone();
        let (mapping, previous) = spawn_blocking(move || {
            let mapping = this.store.mapping(&id, now).ok_or(StatusCode::NOT_FOUND)?;
            if mapping.missing_until > now {
                return Err(StatusCode::NOT_FOUND);
            }
            let previous = mapping.content.as_deref().and_then(|h| this.store.read(h));
            Ok((mapping, previous))
        })
        .await
        .map_err(|_| BUSY)??;
        let lifetime = if mapping.url.path().starts_with("/images/covers/") {
            30 * DAY
        } else {
            7 * DAY
        };
        let age = now.saturating_sub(mapping.validated);
        if (0..lifetime).contains(&age)
            && let Some(data) = &previous
        {
            self.hits.fetch_add(1, Relaxed);
            return Ok(Source {
                content: mapping.content.unwrap(),
                data: data.clone(),
                fresh_until: mapping.validated + lifetime,
            });
        }
        let validators = if previous.is_some() {
            mapping.validators.clone()
        } else {
            Validators::default()
        };
        let result = {
            let _permit = self.network.acquire().await.map_err(|_| BUSY)?;
            self.downloads.fetch_add(1, Relaxed);
            tokio::time::timeout(
                Duration::from_secs(15),
                self.cdn.fetch(mapping.url.clone(), validators),
            )
            .await
            .ok()
            .flatten()
        };
        // One bounded decoder at a time, including validation of new originals.
        let permit = self.codec.clone().acquire_owned().await.map_err(|_| BUSY)?;
        spawn_blocking(move || {
            let _permit = permit;
            self.refresh(mapping, previous, result, lifetime)
        })
        .await
        .map_err(|_| BUSY)?
    }

    fn refresh(
        &self,
        mapping: Mapping,
        previous: Option<Bytes>,
        result: Option<Download>,
        lifetime: i64,
    ) -> Result<Source, StatusCode> {
        let now = (self.clock)();
        let id = store::source_id(&mapping.url);
        let old = mapping.content.as_deref();
        match result {
            Some(Download::Missing | Download::Denied) => {
                // A CDN denial may lift sooner than a missing image. In both
                // cases drop the old revision and retry without validators.
                let cooldown = if matches!(result, Some(Download::Denied)) {
                    DENIAL_COOLDOWN
                } else {
                    3600
                };
                self.store
                    .publish(&id, old, None, 0, Validators::default(), now + cooldown);
                return Err(StatusCode::NOT_FOUND);
            }
            Some(Download::Unchanged)
                if previous.is_some()
                    && (mapping.validators.etag.is_some()
                        || mapping.validators.modified.is_some()) =>
            {
                self.store
                    .publish(&id, old, old, now, mapping.validators, 0);
                return Ok(Source {
                    content: mapping.content.unwrap(),
                    data: previous.unwrap(),
                    fresh_until: now + lifetime,
                });
            }
            Some(Download::Image(raw, validators)) if valid_image(&raw) => {
                let content = digest(&raw);
                let data = Bytes::from(raw);
                if self.store.write(&content, Some(&content), data.clone()) {
                    self.store
                        .publish(&id, old, Some(&content), now, validators, 0);
                }
                return Ok(Source {
                    content,
                    data,
                    fresh_until: now + lifetime,
                });
            }
            _ => (),
        }
        self.failures.fetch_add(1, Relaxed);
        if (0..MAX_AGE).contains(&now.saturating_sub(mapping.validated))
            && let Some(data) = previous
        {
            self.stale.fetch_add(1, Relaxed);
            return Ok(Source {
                content: mapping.content.unwrap(),
                data,
                fresh_until: now,
            });
        }
        Err(BAD_IMAGE)
    }

    async fn variant(
        self: Arc<Self>,
        source: Source,
        width: u32,
        fmt: ArtFormat,
        key: String,
    ) -> Result<Variant, StatusCode> {
        let this = self.clone();
        if let Some(hit) = spawn_blocking(move || {
            this.store
                .read(&key)
                .map(|data| Variant::new(data, fmt.mime))
                .or_else(|| {
                    if fmt != ART_FORMAT_WEBP {
                        return None;
                    }
                    this.store
                        .read(&fallback_key(&key))
                        .map(|data| Variant::new(data, ART_FORMAT_JPEG.mime))
                })
        })
        .await
        .map_err(|_| BUSY)?
        {
            return Ok(hit);
        }
        let permit = self.codec.clone().acquire_owned().await.map_err(|_| BUSY)?;
        spawn_blocking(move || {
            let _permit = permit;
            self.encodes.fetch_add(1, Relaxed);
            let (encoded, mime) = resize_and_encode(&source.data, width, fmt).ok_or(BAD_IMAGE)?;
            let actual = if mime == ART_FORMAT_WEBP.mime {
                ART_FORMAT_WEBP
            } else {
                ART_FORMAT_JPEG
            };
            let key = if actual != fmt {
                fallback_key(&variant_key(&source.content, width, fmt))
            } else {
                variant_key(&source.content, width, actual)
            };
            let data = Bytes::from(encoded);
            self.store.write(&key, Some(&source.content), data.clone());
            Ok(Variant::new(data, mime))
        })
        .await
        .map_err(|_| BUSY)?
    }
}

fn valid_image(raw: &[u8]) -> bool {
    raw.len() <= MAX_BYTES
        && matches!(
            image::guess_format(raw),
            Ok(image::ImageFormat::Jpeg | image::ImageFormat::Png | image::ImageFormat::WebP)
        )
        && decode(raw).is_some()
}

fn variant_key(content: &str, width: u32, fmt: ArtFormat) -> String {
    format!("{content}-{width}-v1.{}", fmt.ext)
}

// Preserve the failed negotiation across restart without poisoning a .webp entry.
fn fallback_key(webp_key: &str) -> String {
    format!("{}-fallback.jpg", webp_key.trim_end_matches(".webp"))
}

fn respond(variant: Variant, headers: &HeaderMap, remaining: i64) -> Response {
    let matches = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|v| v == "*" || v.strip_prefix("W/").unwrap_or(v) == variant.etag);
    let control = if remaining <= 0 {
        "no-cache, max-age=0, must-revalidate".to_owned()
    } else {
        format!("public, max-age={}", DAY.min(remaining))
    };
    let response = Response::builder()
        .header(header::ETAG, variant.etag)
        .header(header::VARY, "Accept")
        .header(header::CACHE_CONTROL, control)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let response = if matches {
        response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
    } else {
        response
            .header(header::CONTENT_TYPE, variant.mime)
            .header(header::CONTENT_LENGTH, variant.data.len())
            .body(Body::from(variant.data))
    };
    response.unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}
