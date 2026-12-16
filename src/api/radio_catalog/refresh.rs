//! Only public release assets belong in this cache. Never persist live searches,
//! location queries, signed download URLs or a user's local override here.
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::{
    CATALOG_TTL, CachedCatalog, FAILURE_TTL, FetchError, MAX_CATALOG_BYTES, RadioCatalog,
    index::Index, release,
};
use crate::cache::{Cache, Ttl};

pub(super) const CACHE_KEY: &str = "radio:release:v4";

// One SQLite value so a restart cannot pair stations with another edition's lists.
#[derive(Serialize, Deserialize)]
struct Snapshot {
    fetched_at: i64,
    catalog: String,
    collections: String,
}

impl Snapshot {
    fn index(&self) -> Result<Arc<Index>, FetchError> {
        if self.catalog.len() > MAX_CATALOG_BYTES || self.collections.len() > MAX_CATALOG_BYTES {
            return Err(FetchError::TooLarge);
        }
        let release = release::hosted(
            self.catalog.as_bytes(),
            Ok(self.collections.as_bytes()),
            true,
        )?;
        let index = Index::build(release);
        if !index.playback.values().any(Result::is_ok) {
            return Err(FetchError::Invalid);
        }
        Ok(Arc::new(index))
    }

    fn restore(store: &Cache) -> Option<CachedCatalog> {
        let snapshot: Self = store.get_json(CACHE_KEY).ok()??;
        let age = Utc::now().timestamp().saturating_sub(snapshot.fetched_at);
        // Clock rollback must not postpone checks indefinitely.
        let remaining = u64::try_from(age)
            .map(|seconds| CATALOG_TTL.saturating_sub(Duration::from_secs(seconds)))
            .unwrap_or_default();
        Some(CachedCatalog {
            result: Ok(snapshot.index().ok()?),
            expires_at: Instant::now() + remaining,
        })
    }
}

impl RadioCatalog {
    fn store(&self) -> Option<Arc<Cache>> {
        self.store.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn bootstrap(&self) -> Option<CachedCatalog> {
        #[cfg(test)]
        if self.test_skip_baked {
            return None;
        }
        let store = self.store();
        let seed = tokio::task::spawn_blocking(move || {
            if let Some(saved) = store.as_deref().and_then(Snapshot::restore) {
                return Ok(saved);
            }
            Ok(CachedCatalog {
                result: Ok(Arc::new(Index::build(release::baked()?))),
                expires_at: Instant::now(),
            })
        })
        .await
        .unwrap_or_else(|error| Err(FetchError::Local(std::io::Error::other(error))));
        seed.inspect_err(|error| tracing::warn!(%error, "embedded radio catalog unavailable"))
            .ok()
    }

    pub(super) async fn load(&self) -> Result<Arc<Index>, StatusCode> {
        let mut cache = self.cache.lock().await;
        if cache.is_none() && self.local.is_none() {
            *cache = self.bootstrap().await;
        }
        if let Some(entry) = cache.as_ref() {
            if entry.expires_at > Instant::now() {
                return entry.result.clone();
            }
            if self.local.is_none()
                && let Ok(current) = &entry.result
            {
                self.start_refresh();
                return Ok(Arc::clone(current));
            }
        }

        // Explicit local releases are isolated from both hosted and baked
        // metadata. Only a cold start with no usable seed must wait for HTTP.
        let loaded = if let Some(root) = self.local.clone() {
            tokio::task::spawn_blocking(move || {
                release::local(&root).map(Index::build).map(Arc::new)
            })
            .await
            .unwrap_or_else(|error| Err(FetchError::Local(std::io::Error::other(error))))
        } else {
            fetch(&self.http, &self.url, None, false).await
        };
        let ttl = if loaded.is_ok() {
            CATALOG_TTL
        } else {
            FAILURE_TTL
        };
        let result = loaded.or_else(|error| {
            tracing::warn!(%error, "could not load radio catalog");
            if let Some(entry) = &*cache
                && let Ok(current) = &entry.result
            {
                return Ok(Arc::clone(current));
            }
            Err(match error {
                FetchError::Http(ref error) if error.is_timeout() => StatusCode::GATEWAY_TIMEOUT,
                _ => StatusCode::BAD_GATEWAY,
            })
        });
        *cache = Some(CachedCatalog {
            result: result.clone(),
            expires_at: Instant::now() + ttl,
        });
        result
    }

    fn start_refresh(&self) {
        let Ok(guard) = Arc::clone(&self.refreshing).try_lock_owned() else {
            return;
        };
        let cache = Arc::clone(&self.cache);
        let http = self.http.clone();
        let url = self.url.clone();
        let store = self.store();
        tokio::spawn(async move {
            let _guard = guard;
            let update = fetch(&http, &url, store, true).await;
            let mut cache = cache.lock().await;
            if let Some(entry) = cache.as_mut() {
                entry.expires_at = Instant::now() + CATALOG_TTL;
                match update {
                    Ok(index) => entry.result = Ok(index),
                    Err(error) => tracing::warn!(%error, "keeping previous radio catalog"),
                }
            }
        });
    }
}

// GitHub resolves each /latest/download URL independently. Pin the tag once
// so a publication between the two requests cannot produce a mixed edition.
async fn release_base(http: &reqwest::Client, url: &str) -> Result<String, FetchError> {
    let base = url
        .strip_suffix("/catalog.json")
        .ok_or(FetchError::Invalid)?;
    let Some(releases) = base.strip_suffix("/latest/download") else {
        return Ok(base.to_owned());
    };
    let response = http
        .head(format!("{releases}/latest"))
        .send()
        .await?
        .error_for_status()?;
    let tag = response
        .url()
        .as_str()
        .strip_prefix(&format!("{releases}/tag/"))
        .filter(|tag| {
            !matches!(*tag, "" | "." | "..")
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._+".contains(&b))
        })
        .ok_or(FetchError::Invalid)?;
    Ok(format!("{releases}/download/{tag}"))
}

async fn fetch(
    http: &reqwest::Client,
    url: &str,
    store: Option<Arc<Cache>>,
    require_complete: bool,
) -> Result<Arc<Index>, FetchError> {
    let base = release_base(http, url).await?;
    let catalog_url = format!("{base}/catalog.json");
    let collections_url = format!("{base}/collections.json");
    let (catalog, collections) = tokio::join!(
        fetch_asset(http, &catalog_url),
        fetch_asset(http, &collections_url)
    );
    let catalog = catalog?;
    tokio::task::spawn_blocking(move || {
        if !require_complete {
            let collections = collections.as_deref().map_err(|_| FetchError::Invalid);
            return release::hosted(&catalog, collections, false)
                .map(Index::build)
                .map(Arc::new);
        }
        let snapshot = Snapshot {
            fetched_at: Utc::now().timestamp(),
            catalog: String::from_utf8(catalog).map_err(|_| FetchError::Invalid)?,
            collections: String::from_utf8(collections?).map_err(|_| FetchError::Invalid)?,
        };
        let index = snapshot.index()?;
        if let Some(store) = store
            && let Err(error) = store.set_json(CACHE_KEY, &snapshot, Ttl::Never)
        {
            tracing::warn!(%error, "could not save radio catalog for restart");
        }
        Ok(index)
    })
    .await
    .map_err(std::io::Error::other)?
}

async fn fetch_asset(http: &reqwest::Client, url: &str) -> Result<Vec<u8>, FetchError> {
    let mut response = http.get(url).send().await?;
    if !response.status().is_success() {
        return Err(FetchError::Status(response.status()));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_CATALOG_BYTES as u64)
    {
        return Err(FetchError::TooLarge);
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_CATALOG_BYTES - body.len() {
            return Err(FetchError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
