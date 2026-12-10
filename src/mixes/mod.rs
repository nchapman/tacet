//! Mixes — playlist-shaped artifacts built from a seed and materialized into a stable
//! tracklist through the radio engine.
//!
//! A mix is produced by a generator (today: the daily auto-selection in [`daily`], which
//! picks seed artists from taste data) and resolved once into a fixed track list so it can
//! be previewed, played, and saved like any playlist. Mix ids are
//! `<generator>:<date>:<n>`; resolution caches the materialized detail per id for the
//! process lifetime, so a mix's tracklist never changes under the listener mid-day.
//!
//! Additional generators (manual picks, genre mixes) can plug in beside [`daily`] and
//! surface through the same list/detail endpoints without touching the resolution path.

pub mod daily;

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Local;
use serde::Serialize;
use thiserror::Error;
use tokio::sync::Mutex;

use crate::library::Track;
use crate::radio::{RadioEngine, RadioError, RadioRequest, RadioScope, RadioSeed};
use crate::recommend::RecommendService;

/// Tracks materialized per mix (radio station length).
const MIX_TRACK_LIMIT: usize = 30;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixSummary {
    /// Stable per-day id: `<generator>:<date>:<n>`.
    pub id: String,
    /// Generator that produced the mix ("daily").
    pub source: String,
    /// 1-based position within the day's shelf.
    pub mix_number: usize,
    pub artist_name: String,
    pub artwork_url: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixesResponse {
    pub date: String,
    pub mixes: Vec<MixSummary>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixDetail {
    pub id: String,
    pub source: String,
    pub mix_number: usize,
    pub artist_name: String,
    pub artwork_url: String,
    /// The mix's materialized tracklist — previewed and played like a playlist.
    pub tracks: Vec<Track>,
}

#[derive(Debug, Error)]
pub enum MixError {
    #[error("mix not found: {0}")]
    NotFound(String),
    #[error("mix unavailable: {0}")]
    Unavailable(String),
}

/// Lists the day's mixes and resolves each into its materialized tracklist.
pub struct MixService {
    recommend: Arc<RecommendService>,
    /// Today's shelf, frozen once built. Rebuilds happen only on date rotation, so a
    /// mid-day engine readiness flip cannot reshuffle the day's mixes.
    daily_cache: Mutex<Option<CachedMixes>>,
    /// Yesterday's shelf, kept only so ids stay resolvable for a short grace period
    /// after rotation (clients cache the list for an hour).
    previous_shelf: Mutex<Option<CachedMixes>>,
    details: Mutex<HashMap<String, Arc<MixDetail>>>,
}

struct CachedMixes {
    date: String,
    mixes: Vec<MixSummary>,
}

impl MixService {
    pub fn new(recommend: Arc<RecommendService>) -> Self {
        Self {
            recommend,
            daily_cache: Mutex::new(None),
            previous_shelf: Mutex::new(None),
            details: Mutex::new(HashMap::new()),
        }
    }

    /// Today's mixes. Once built, the shelf is frozen for the local day: rescans,
    /// enrichment, and engine readiness flips must not reshuffle it. Empty results
    /// (engine not ready, pool query failure) are never cached, so the shelf is
    /// retried on the next request.
    pub async fn list(&self) -> Arc<MixesResponse> {
        let today = Local::now().date_naive();
        let date = today.format("%Y-%m-%d").to_string();

        if let Some(hit) = self.daily_cache.lock().await.as_ref()
            && hit.date == date
        {
            return Arc::new(MixesResponse {
                date: date.clone(),
                mixes: hit.mixes.clone(),
            });
        }

        let mixes = match self.recommend.engine().as_deref() {
            Some(engine) => {
                daily::generate(&self.recommend.catalog, engine, &self.recommend, today)
                    .into_iter()
                    .map(|seed| MixSummary {
                        id: format!("daily:{}:{}", date, seed.mix_number),
                        source: "daily".to_string(),
                        mix_number: seed.mix_number,
                        artist_name: seed.artist_name,
                        artwork_url: seed.artwork_url,
                    })
                    .collect()
            }
            None => Vec::new(),
        };

        if mixes.is_empty() {
            // Do not freeze a failed/empty build for the day; retry next request.
            return Arc::new(MixesResponse { date, mixes });
        }

        let mut cache = self.daily_cache.lock().await;
        // Rotate: yesterday's shelf stays resolvable for a short grace period.
        if let Some(old) = cache.take() {
            *self.previous_shelf.lock().await = Some(old);
        }
        *cache = Some(CachedMixes {
            date: date.clone(),
            mixes: mixes.clone(),
        });
        Arc::new(MixesResponse { date, mixes })
    }

    /// Resolve a mix into its materialized tracklist via the radio engine. Results are
    /// cached per id, so a mix keeps the same tracks for the process lifetime.
    pub async fn detail(&self, id: &str, radio: &RadioEngine) -> Result<Arc<MixDetail>, MixError> {
        if let Some(hit) = self.details.lock().await.get(id) {
            return Ok(Arc::clone(hit));
        }
        let summary = self
            .summary_for(id)
            .await
            .ok_or_else(|| MixError::NotFound(id.into()))?;
        let req = RadioRequest {
            seed: RadioSeed::Artist {
                id: summary.artist_name.clone(),
            },
            limit: MIX_TRACK_LIMIT,
            scope: RadioScope::All,
            candidate_album_ids: Vec::new(),
            candidate_artist_ids: Vec::new(),
        };
        let station = radio
            .build_station(req)
            .await
            .map_err(|e: RadioError| MixError::Unavailable(e.to_string()))?;
        let detail = Arc::new(MixDetail {
            id: summary.id.clone(),
            source: summary.source,
            mix_number: summary.mix_number,
            artist_name: summary.artist_name,
            artwork_url: summary.artwork_url,
            tracks: station.tracks,
        });
        // First resolution wins: concurrent cold requests must all observe the same
        // tracklist under one id, even though station building is randomized.
        let mut cache = self.details.lock().await;
        if let Some(existing) = cache.get(id) {
            return Ok(Arc::clone(existing));
        }
        cache.insert(id.to_string(), Arc::clone(&detail));
        Ok(detail)
    }

    /// Look a mix up in today's shelf (or yesterday's cached shelf if it rotated over).
    async fn summary_for(&self, id: &str) -> Option<MixSummary> {
        let resp = self.list().await;
        if let Some(m) = resp.mixes.iter().find(|m| m.id == id) {
            return Some(m.clone());
        }
        let prev = self.previous_shelf.lock().await;
        prev.as_ref()?.mixes.iter().find(|m| m.id == id).cloned()
    }
}
