use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use super::{
    Client, MAX_PLAYLIST_PAGES, PAGE_SIZE, QPlaylistMeta, QPlaylistTrack, QobuzError,
    QobuzPlaylistSummary, Result, Track,
};
use crate::cache::Ttl;
use crate::qobuz::types::decode_qobuz_json;
use crate::singleflight::SingleFlight;

const FRESH_MS: i64 = 15 * 60_000;
const MAX_AGE: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, PartialEq, Eq, Hash)]
struct Read {
    id: i64,
    epoch: String,
    session: u64,
    version: u64,
}

impl Read {
    fn key(&self) -> String {
        format!("public-playlist:v1:{}:{}", self.epoch, self.id)
    }
}

pub(crate) struct SnapshotCache {
    // API commands are serialized by qobuz_playlist_lock. Odd versions are
    // writes in progress. No network I/O under this publication lock.
    versions: Mutex<HashMap<i64, u64>>,
    flights: SingleFlight<Read, Arc<Snapshot>, Arc<QobuzError>>,
    refresh: Arc<Semaphore>,
    foreground: Arc<Semaphore>,
}

impl Default for SnapshotCache {
    fn default() -> Self {
        Self {
            versions: Mutex::default(),
            flights: SingleFlight::new(),
            refresh: Arc::new(Semaphore::new(1)),
            foreground: Arc::new(Semaphore::new(32)),
        }
    }
}

pub(super) struct Write<'a> {
    client: &'a Client,
    read: Read,
}

impl Drop for Write<'_> {
    fn drop(&mut self) {
        self.client.invalidate_snapshot(&self.read);
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub meta: QobuzPlaylistSummary,
    pub revision: String,
    pub tracks: Vec<Track>,
    // Track's wire representation deliberately skips internal provider IDs.
    identities: Vec<Identity>,
    fetched_ms: i64,
    fresh_until_ms: i64,
    #[serde(skip)]
    version: u64,
}

#[derive(Serialize, Deserialize)]
struct Identity {
    occurrence: i64,
    track: i64,
    artist: i64,
    genre: i64,
    label: i64,
}

impl Snapshot {
    fn revision(&self, read: &Read) -> String {
        let mut digest = Sha256::new();
        digest.update(read.key());
        digest.update([0]);
        // Fixed-width records; the row position distinguishes repeated tracks
        // even when Qobuz omits its playlist_track_id.
        for (ids, track) in self.identities.iter().zip(&self.tracks) {
            digest.update(ids.occurrence.to_be_bytes());
            digest.update(ids.track.to_be_bytes());
            digest.update([u8::from(track.available)]);
        }
        format!("{:x}", digest.finalize())
    }

    fn restore(&mut self, read: &Read, now: i64) -> bool {
        if self.meta.playlist_id != read.id
            || self.meta.name.is_empty()
            || self.fetched_ms > now
            || self.fetched_ms.checked_add(FRESH_MS) != Some(self.fresh_until_ms)
            || now.saturating_sub(self.fetched_ms) >= MAX_AGE.as_millis() as i64
            || self.meta.track_count as usize != self.tracks.len()
            || self.identities.len() != self.tracks.len()
            || self.revision != self.revision(read)
        {
            return false;
        }
        self.version = read.version;
        for (ids, track) in self.identities.iter().zip(&mut self.tracks) {
            if track.id != format!("qobuz:{}", ids.track) || (ids.track <= 0 && track.available) {
                return false;
            }
            track.qobuz_track_id = ids.track;
            track.qobuz_artist_id = ids.artist;
            track.qobuz_genre_id = ids.genre;
            track.qobuz_label_id = ids.label;
        }
        true
    }
}

#[derive(Deserialize)]
struct Page {
    id: Option<i64>,
    tracks_count: Option<usize>,
    updated_at: Option<i64>,
    revision: Option<serde_json::Value>,
    tracks: Rows,
    #[serde(flatten)]
    meta: QPlaylistMeta,
}

#[derive(Deserialize)]
struct Rows {
    total: usize,
    offset: Option<usize>,
    items: Vec<QPlaylistTrack>,
}

fn invalid() -> QobuzError {
    QobuzError::Api {
        status: 502,
        body: "incomplete or inconsistent Qobuz playlist".into(),
    }
}

impl Client {
    fn playlist_read(&self, id: i64) -> Read {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let session = self.auth_gen();
        let epoch = guard.cache_epoch.clone();
        let version = self.playlist_version(id);
        Read {
            id,
            session,
            epoch,
            version,
        }
    }

    fn playlist_version(&self, id: i64) -> u64 {
        self.snapshots
            .versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn snapshot_current(&self, snapshot: &Snapshot, generation: u64) -> bool {
        self.playlist_version(snapshot.meta.playlist_id) == snapshot.version
            && self.metadata_now() < snapshot.fresh_until_ms
            && self.auth_gen() == generation
            && self.is_connected()
    }

    fn check_read(&self, read: &Read) -> Result<()> {
        self.require_auth()?;
        if self.cache_epoch() != read.epoch
            || self.auth_gen() != read.session
            || self.metadata.shutdown.is_cancelled()
        {
            return Err(QobuzError::Unauthenticated);
        }
        if !read.version.is_multiple_of(2) || self.playlist_version(read.id) != read.version {
            return Err(invalid());
        }
        Ok(())
    }

    fn invalidate_snapshot(&self, read: &Read) {
        let mut versions = self
            .snapshots
            .versions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *versions.entry(read.id).or_default() += 1;
        if let Some(kv) = &self.kv
            && kv.del(&read.key()).is_err()
        {
            self.metadata.degraded();
            tracing::warn!("failed to invalidate public playlist snapshot");
        }
    }

    pub(super) fn playlist_write(&self, id: i64) -> Write<'_> {
        let read = self.playlist_read(id);
        self.invalidate_snapshot(&read);
        Write { client: self, read }
    }

    fn cached_snapshot(&self, read: &Read, allow_stale: bool) -> Option<(Arc<Snapshot>, bool)> {
        let kv = self.kv.as_ref()?;
        let mut data: Snapshot = kv.get_json(&read.key()).ok()??;
        let now = kv.now_ms();
        let stale = now >= data.fresh_until_ms;
        if stale && !allow_stale || !data.restore(read, now) {
            return None;
        }
        Some((Arc::new(data), stale))
    }

    pub(crate) async fn public_playlist(
        self: &Arc<Self>,
        id: i64,
        allow_stale: bool,
    ) -> Result<Arc<Snapshot>> {
        if id <= 0 {
            return Err(invalid());
        }
        let read = self.playlist_read(id);
        self.check_read(&read)?;
        let hit = self.cached_snapshot(&read, allow_stale);
        self.metadata
            .playlist_hit(hit.as_ref().map(|(_, stale)| *stale));
        self.check_read(&read)?;
        if let Some((data, false)) = hit {
            return Ok(data);
        }
        let refresh = hit.is_some();
        let key = read.key();
        if self.metadata.blocked(&key, self.metadata_now()) {
            return hit.map(|(data, _)| data).ok_or(QobuzError::RateLimited);
        }
        let client = self.clone();
        let request = read.clone();
        let flight = self.snapshots.flights.try_start(read.clone(), || {
            let slots = if refresh {
                &self.snapshots.refresh
            } else {
                &self.snapshots.foreground
            };
            let permit = slots.clone().try_acquire_owned().ok()?;
            Some(async move {
                let _permit = permit;
                let result = client.produce_snapshot(&request).await;
                client
                    .metadata
                    .playlist_result(&key, refresh, result.is_ok());
                result.map_err(Arc::new)
            })
        });
        if matches!(flight, Some((true, _))) {
            self.metadata.playlist_join();
        }
        // SingleFlight owns the producer even when no browser waits for it.
        if let Some((data, _)) = hit {
            return Ok(data);
        }
        let (_, waiter) = flight.ok_or(QobuzError::RateLimited)?;
        let result = waiter.await;
        self.check_read(&read)?;
        result.map_err(|e| match e.as_ref() {
            QobuzError::Unauthenticated => QobuzError::Unauthenticated,
            QobuzError::RateLimited => QobuzError::RateLimited,
            QobuzError::NotFound => QobuzError::NotFound,
            QobuzError::Api { status, .. } => QobuzError::Api {
                status: *status,
                body: String::new(),
            },
            _ => invalid(),
        })
    }

    async fn produce_snapshot(&self, read: &Read) -> Result<Arc<Snapshot>> {
        self.check_read(read)?;
        if let Some((data, _)) = self.cached_snapshot(read, false) {
            return Ok(data);
        }
        let result = tokio::select! {
            _ = self.metadata.shutdown.cancelled() => return Err(QobuzError::Unauthenticated),
            result = tokio::time::timeout(Duration::from_secs(60), self.build_snapshot(read)) => {
                result.unwrap_or_else(|_| Err(invalid()))
            }
        };
        self.check_read(read)?;
        // Keep the epoch stable between the final generation check and publication.
        let _session = self.inner.read().unwrap_or_else(|e| e.into_inner());
        let versions = self
            .snapshots
            .versions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if versions.get(&read.id).copied().unwrap_or(0) != read.version
            || self.auth_gen() != read.session
        {
            return Err(invalid());
        }
        if let Some(kv) = &self.kv {
            let persisted = match &result {
                Ok(data) => kv.set_json(&read.key(), data, Ttl::After(MAX_AGE)),
                Err(
                    QobuzError::NotFound
                    | QobuzError::Unauthenticated
                    | QobuzError::Api {
                        status: 401 | 403 | 404 | 410,
                        ..
                    },
                ) => kv.del(&read.key()).map(|_| ()),
                Err(_) => {
                    self.metadata.backoff(&read.key(), self.metadata_now());
                    Ok(())
                }
            };
            if persisted.is_err() {
                self.metadata.degraded();
                tracing::warn!("failed to persist public playlist cache change");
            }
        }
        result.map(Arc::new)
    }

    async fn public_page(&self, read: &Read, offset: usize) -> Result<Page> {
        self.check_read(read)?;
        let raw = self
            .get_raw_json(
                "/playlist/get",
                &[
                    ("playlist_id", &read.id.to_string()),
                    ("extra", "tracks"),
                    ("limit", &PAGE_SIZE.to_string()),
                    ("offset", &offset.to_string()),
                ],
                true,
                read.session,
            )
            .await?;
        self.check_read(read)?;
        // The normal Qobuz decoder strips nulls, including array entries. Keep
        // a disabled slot for every missing row before normalizing fields.
        let mut value: serde_json::Value = serde_json::from_slice(&raw)?;
        if let Some(items) = value
            .pointer_mut("/tracks/items")
            .and_then(|v| v.as_array_mut())
        {
            for item in items.iter_mut().filter(|item| item.is_null()) {
                *item = serde_json::json!({});
            }
        }
        decode_qobuz_json(&serde_json::to_vec(&value)?)
    }

    async fn build_snapshot(&self, read: &Read) -> Result<Snapshot> {
        let mut tracks = Vec::new();
        let mut identities = Vec::new();
        let mut occurrences = HashSet::new();
        let mut first = None;
        let mut expected = None;
        for _ in 0..MAX_PLAYLIST_PAGES {
            let page = self.public_page(read, tracks.len()).await?;
            let rows = page.tracks;
            let total = rows.total;
            let stamp = (total, page.updated_at, page.revision);
            if page.id.is_some_and(|id| id != read.id)
                || page.tracks_count.is_some_and(|n| n != total)
                || rows.offset.is_some_and(|n| n != tracks.len())
                || total > PAGE_SIZE * MAX_PLAYLIST_PAGES
                || rows.items.len() > PAGE_SIZE
                || tracks.len() + rows.items.len() > total
                || (rows.items.is_empty() && total != 0)
                || expected.as_ref().is_some_and(|e| e != &stamp)
            {
                return Err(invalid());
            }
            expected = Some(stamp);
            let meta = first.get_or_insert(page.meta);
            if meta.name.trim().is_empty() {
                return Err(invalid());
            }
            for item in rows.items {
                if item.playlist_track_id > 0 && !occurrences.insert(item.playlist_track_id) {
                    return Err(invalid());
                }
                let mut track = self.public_track(item.track.to_library_track(None));
                track.available &= track.qobuz_track_id > 0;
                identities.push(Identity {
                    occurrence: item.playlist_track_id,
                    track: track.qobuz_track_id,
                    artist: track.qobuz_artist_id,
                    genre: track.qobuz_genre_id,
                    label: track.qobuz_label_id,
                });
                tracks.push(track);
            }
            if tracks.len() == total {
                let fetched_ms = self
                    .kv
                    .as_ref()
                    .map_or_else(super::super::now_ms, |kv| kv.now_ms());
                let mut data = Snapshot {
                    meta: QobuzPlaylistSummary {
                        playlist_id: read.id,
                        name: meta.name.trim().into(),
                        description: meta.description.trim().into(),
                        artwork_url: if meta.is_public {
                            self.public_art(meta.best_artwork())
                        } else {
                            String::new()
                        },
                        track_count: total as i32,
                    },
                    tracks,
                    identities,
                    revision: String::new(),
                    fetched_ms,
                    fresh_until_ms: fetched_ms + FRESH_MS,
                    version: read.version,
                };
                data.revision = data.revision(read);
                return Ok(data);
            }
        }
        Err(invalid())
    }
}

#[test]
fn no_storage_does_not_remove_the_action_deadline() {
    let mut client = Arc::try_unwrap(Client::new(crate::qobuz::Config {
        app_id: "100".into(),
        auth_token: "token".into(),
        ..Default::default()
    }))
    .ok()
    .unwrap();
    client.kv = None;
    let snapshot = Snapshot {
        meta: QobuzPlaylistSummary {
            playlist_id: 1,
            name: "P".into(),
            description: String::new(),
            artwork_url: String::new(),
            track_count: 0,
        },
        revision: "old".into(),
        tracks: vec![],
        identities: vec![],
        fetched_ms: 0,
        fresh_until_ms: FRESH_MS,
        version: 0,
    };
    assert!(!client.snapshot_current(&snapshot, client.auth_gen()));
}
