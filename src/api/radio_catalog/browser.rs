//! Read-only access to Radio Browser. Directory metadata is not evidence of stream format.
mod http;
mod records;
#[cfg(test)]
mod tests;

use std::cmp::Reverse;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Semaphore};
use tokio::time::{Instant, timeout};

use self::http::Mirrors;

const SEARCH_PATH: &str = "/json/stations/search";
const GEO_LIMIT: usize = 2500;
const QUERY_TIMEOUT: Duration = Duration::from_secs(12);

type Result<T> = std::result::Result<T, StatusCode>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Entry {
    pub(super) uuid: String,
    pub(super) name: String,
    pub(super) country_code: String,
    pub(super) region: String,
    pub(super) language: String,
    pub(super) tags: Vec<String>,
    pub(super) lat: Option<f64>,
    pub(super) lon: Option<f64>,
    pub(super) homepage: Option<String>,
    pub(super) urls: Vec<String>,
    pub(super) votes: u64,
    pub(super) clicks: u64,
}

pub(super) fn valid_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

#[derive(PartialEq)]
enum Query {
    Search(String),
    Nearby(f64, f64, u32),
    Region(String, String),
    Lookup(String),
}

struct Cached {
    expires: Instant,
    result: Result<Vec<Entry>>,
}

type Slot = Arc<Mutex<Option<Cached>>>;

pub(super) struct RadioBrowser {
    mirrors: Mirrors,
    cache: Arc<Mutex<VecDeque<(Query, Slot)>>>,
    requests: Semaphore,
}

impl RadioBrowser {
    pub(super) fn new() -> Self {
        Self::with_mirrors(Mirrors::new())
    }

    #[cfg(test)]
    pub(super) fn for_test(base: String) -> Self {
        Self::with_mirrors(Mirrors::fixed(vec![base]))
    }

    fn with_mirrors(mirrors: Mirrors) -> Self {
        Self {
            mirrors,
            cache: Arc::default(),
            requests: Semaphore::new(4),
        }
    }

    // Run one sweeper while the cache is populated. Expiry on lookup alone
    // leaves private search terms and coordinates behind on an idle server.
    fn start_cache_cleanup(&self) {
        let cache = Arc::downgrade(&self.cache);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let Some(cache) = cache.upgrade() else { break };
                let mut entries = cache.lock().await;
                let now = Instant::now();
                entries.retain(|(_, slot)| {
                    // A caller may have acquired the slot but not locked it yet.
                    Arc::strong_count(slot) > 1
                        || slot
                            .try_lock()
                            .is_ok_and(|hit| hit.as_ref().is_some_and(|c| c.expires > now))
                });
                if entries.is_empty() {
                    break;
                }
            }
        });
    }

    // Coalesce identical misses, without blocking unrelated hits behind network I/O.
    async fn cached(
        &self,
        query: Query,
        load: impl Future<Output = Result<Vec<Entry>>>,
    ) -> Result<Vec<Entry>> {
        let slot = {
            let mut cache = self.cache.lock().await;
            if let Some((_, slot)) = cache.iter().find(|(key, _)| *key == query) {
                Arc::clone(slot)
            } else {
                if cache.len() >= 32 {
                    let idle = cache
                        .iter()
                        .position(|(_, slot)| Arc::strong_count(slot) == 1)
                        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                    cache.remove(idle);
                }
                if cache.is_empty() {
                    self.start_cache_cleanup();
                }
                let slot = Slot::default();
                cache.push_back((query, Arc::clone(&slot)));
                slot
            }
        };
        let mut cache = slot.lock().await;
        if let Some(hit) = cache.as_ref().filter(|hit| hit.expires > Instant::now()) {
            return hit.result.clone();
        }
        let _permit = self
            .requests
            .try_acquire()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        let result = timeout(QUERY_TIMEOUT, load)
            .await
            .unwrap_or(Err(StatusCode::GATEWAY_TIMEOUT));
        let ttl = match &result {
            Ok(rows) if !rows.is_empty() => 300,
            Ok(_) => 60,
            Err(_) => 5,
        };
        *cache = Some(Cached {
            expires: Instant::now() + Duration::from_secs(ttl),
            result: result.clone(),
        });
        result
    }

    // Reuse a discovery hit for playback/favorites without another request.
    // Skip in-flight queries rather than waiting on unrelated network I/O.
    pub(super) async fn recent(&self, uuid: &str) -> Option<Entry> {
        let cache = self.cache.lock().await;
        cache.iter().rev().find_map(|(_, slot)| {
            let slot = slot.try_lock().ok()?;
            let hit = slot.as_ref().filter(|hit| hit.expires > Instant::now())?;
            hit.result
                .as_ref()
                .ok()?
                .iter()
                .find(|s| s.uuid == uuid)
                .cloned()
        })
    }

    pub(super) async fn lookup(&self, uuid: &str) -> Result<Option<Entry>> {
        if !valid_uuid(uuid) {
            return Ok(None);
        }
        let uuid = uuid.to_ascii_lowercase();
        self.cached(Query::Lookup(uuid.clone()), async {
            let path = format!("/json/stations/byuuid/{uuid}");
            let rows = self.mirrors.fetch(&path, &[], 1).await?.entries;
            Ok(rows
                .into_iter()
                .filter(|entry| entry.uuid == uuid)
                .collect())
        })
        .await
        .map(|rows| rows.into_iter().next())
    }

    pub(super) async fn region(
        &self,
        country_code: &str,
        region: Option<&str>,
    ) -> Result<Vec<Entry>> {
        let country = country_code.trim().to_ascii_uppercase();
        let state = region.unwrap_or_default().trim();
        if !valid_country(&country) || state.len() > 256 || state.contains(char::is_control) {
            return Err(StatusCode::BAD_REQUEST);
        }
        self.cached(
            Query::Region(country.clone(), state.to_lowercase()),
            async {
                let mut params = vec![
                    ("countrycode", country.as_str()),
                    ("order", "votes"),
                    ("reverse", "true"),
                ];
                if !state.is_empty() {
                    params.push(("state", state));
                }
                let mut entries = self.mirrors.fetch(SEARCH_PATH, &params, 200).await?.entries;
                entries.retain(|row| row.country_code == country);
                entries.sort_by_key(popularity);
                Ok(unique(entries, 100))
            },
        )
        .await
    }

    pub(super) async fn search(&self, query: &str) -> Result<Vec<Entry>> {
        if query.len() > 512 {
            return Err(StatusCode::BAD_REQUEST);
        }
        let phrase = query.split_whitespace().collect::<Vec<_>>().join(" ");
        if phrase.is_empty() {
            return Ok(Vec::new());
        }
        self.cached(
            Query::Search(phrase.to_lowercase()),
            self.search_phrase(&phrase),
        )
        .await
    }

    async fn search_phrase(&self, phrase: &str) -> Result<Vec<Entry>> {
        let mut terms = vec![("name", phrase), ("tag", phrase)];
        // Also find non-contiguous names and combinations like "KEXP indie".
        let words = phrase.split_whitespace();
        for word in [words.clone().next(), words.max_by_key(|word| word.len())]
            .into_iter()
            .flatten()
        {
            if !terms.contains(&("name", word)) {
                terms.push(("name", word));
            }
        }
        let pages = futures_util::future::join_all(terms.into_iter().map(|term| async move {
            self.mirrors
                .fetch(
                    SEARCH_PATH,
                    &[term, ("order", "votes"), ("reverse", "true")],
                    250,
                )
                .await
        }))
        .await;
        let mut entries = Vec::new();
        let mut failure = None;
        for page in pages {
            match page {
                Ok(page) => entries.extend(page.entries),
                Err(status) => failure = Some(status),
            }
        }
        let phrase = phrase.to_lowercase();
        let mut ranked: Vec<_> = entries
            .into_iter()
            .filter_map(|entry| relevance(&entry, &phrase).map(|rank| (rank, entry)))
            .collect();
        if ranked.is_empty()
            && let Some(status) = failure
        {
            return Err(status);
        }
        ranked.sort_by_key(|(rank, row)| (*rank, popularity(row)));
        Ok(unique(ranked.into_iter().map(|(_, entry)| entry), 100))
    }

    pub(super) async fn nearby(&self, lat: f64, lon: f64, radius_km: u32) -> Result<Vec<Entry>> {
        if !valid_coords(lat, lon) || !(1..=250).contains(&radius_km) {
            return Err(StatusCode::BAD_REQUEST);
        }
        self.cached(Query::Nearby(lat, lon, radius_km), async {
            let mut ranked = Vec::new();
            let mut meters = u64::from(radius_km) * 1000;
            // The API filters by distance but does not offer distance ordering. If a dense
            // area fills the page, sample smaller circles too, retaining the outer hits.
            for _ in 0..3 {
                let page = self
                    .mirrors
                    .fetch(
                        SEARCH_PATH,
                        &[
                            ("has_geo_info", "true"),
                            ("geo_lat", &lat.to_string()),
                            ("geo_long", &lon.to_string()),
                            ("geo_distance", &meters.to_string()),
                        ],
                        GEO_LIMIT,
                    )
                    .await;
                let page = match page {
                    Err(_) if !ranked.is_empty() => break,
                    result => result?,
                };
                for row in page.entries {
                    if let (Some(y), Some(x)) = (row.lat, row.lon) {
                        let distance = distance_km(lat, lon, y, x);
                        if distance <= f64::from(radius_km) {
                            ranked.push((distance, row));
                        }
                    }
                }
                if page.count < GEO_LIMIT {
                    break;
                }
                meters /= 4;
            }
            ranked.sort_by(|(a, x), (b, y)| {
                a.total_cmp(b)
                    .then_with(|| popularity(x).cmp(&popularity(y)))
            });
            Ok(unique(ranked.into_iter().map(|(_, entry)| entry), 500))
        })
        .await
    }
}

pub(super) fn valid_coords(lat: f64, lon: f64) -> bool {
    (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)
}

pub(super) fn valid_country(country: &str) -> bool {
    country.len() == 2 && country.bytes().all(|b| b.is_ascii_alphabetic())
}

pub(super) fn distance_km(lat: f64, lon: f64, y: f64, x: f64) -> f64 {
    let h = ((lat - y).to_radians() / 2.0).sin().powi(2)
        + lat.to_radians().cos()
            * y.to_radians().cos()
            * ((lon - x).to_radians() / 2.0).sin().powi(2);
    12_742.0 * h.sqrt().min(1.0).asin()
}

fn popularity(row: &Entry) -> (Reverse<u64>, Reverse<u64>) {
    (Reverse(row.votes), Reverse(row.clicks))
}

fn unique(entries: impl IntoIterator<Item = Entry>, limit: usize) -> Vec<Entry> {
    let mut seen = HashSet::new();
    entries
        .into_iter()
        .filter(|row| seen.insert(row.uuid.clone()))
        .take(limit)
        .collect()
}

fn relevance(row: &Entry, phrase: &str) -> Option<u8> {
    let name = row.name.to_lowercase();
    if name == phrase {
        return Some(0);
    }
    if name.starts_with(phrase) {
        return Some(1);
    }
    if name.contains(phrase) {
        return Some(2);
    }
    if phrase.split_whitespace().all(|word| name.contains(word)) {
        return Some(3);
    }
    let tags = row.tags.join(" ").to_lowercase();
    phrase
        .split_whitespace()
        .all(|word| name.contains(word) || tags.contains(word))
        .then_some(4)
}
