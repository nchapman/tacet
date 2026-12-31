mod local;
mod remote;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::Notify;

use super::store::{
    AlbumEnrichmentUpdate, DeviceSettings, EnrichmentStats, EntityTag, LibraryStore,
    ListeningStats, PlayEventRecord, PlayHistoryEntry, PlayOutcome, RecQobuzMapEntry,
    RecentCooldowns, RecentPlayRecency, TrackFeedback,
};
use super::types::{
    Album, AlbumFilter, ArtistSummary, FacetFilter, GenreSummary, HeavyRotationAlbum, LibraryError,
    ProviderSyncStatus, RemoteSource, Result, SOURCE_LOCAL, SOURCE_TYPE_LOCAL, SOURCE_TYPE_REMOTE,
    Status, Track, TrackFilter, UnifiedSearchResult, normalize_isrc,
};

type OnChangeFn = Arc<dyn Fn(Status) + Send + Sync>;

pub(super) struct ScanState {
    pub(super) scanning: bool,
    pub(super) notify: Option<Arc<Notify>>,
    pub(super) last_err: Option<String>,
}

type LocalAlbumMap = Arc<HashMap<String, Album>>;
type LocalTrackMap = Arc<HashMap<String, Vec<Track>>>;

struct LocalLookupCache {
    etag: String,
    albums: LocalAlbumMap,
    albums_by_upc: LocalAlbumMap,
    tracks: LocalTrackMap,
    tracks_by_isrc: LocalTrackMap,
}

#[derive(Clone)]
struct LocalLookupMaps {
    albums: LocalAlbumMap,
    albums_by_upc: LocalAlbumMap,
    tracks: LocalTrackMap,
    tracks_by_isrc: LocalTrackMap,
}

pub(super) fn normalize_upc(raw: &str) -> String {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 8 {
        return String::new();
    }
    let stripped = digits.trim_start_matches('0');
    if stripped.is_empty() {
        digits
    } else {
        stripped.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RemoteSyncKey {
    pub generation: u64,
    favorites: u64,
}

pub struct Catalog {
    roots: RwLock<Vec<PathBuf>>,
    pub(super) store: Arc<LibraryStore>,
    remotes: RwLock<HashMap<String, Arc<dyn RemoteSource>>>,
    pub(super) scan_state: Mutex<ScanState>,
    // A previous account can still be draining requests while the new one syncs.
    pub(super) syncing_provs: Mutex<HashMap<(String, u64), usize>>,
    // Protect only the final SQLite writes, never the provider round trips.
    favorite_revisions: Mutex<HashMap<String, u64>>,
    on_change: RwLock<Option<OnChangeFn>>,
    on_history_change: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    local_lookup: RwLock<LocalLookupCache>,
}

impl Catalog {
    pub fn new_in_memory(roots: Vec<PathBuf>) -> Arc<Self> {
        Self::open(":memory:", roots).expect("open in-memory library store")
    }

    #[cfg(test)]
    pub(crate) fn store(&self) -> &LibraryStore {
        &self.store
    }

    pub fn open(db_path: &str, roots: Vec<PathBuf>) -> Result<Arc<Self>> {
        let store = Arc::new(LibraryStore::open(db_path)?);
        let cleaned: Vec<PathBuf> = roots
            .into_iter()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .collect();
        Ok(Arc::new(Self {
            roots: RwLock::new(cleaned),
            store,
            remotes: RwLock::new(HashMap::new()),
            scan_state: Mutex::new(ScanState {
                scanning: false,
                notify: None,
                last_err: None,
            }),
            syncing_provs: Mutex::new(HashMap::new()),
            favorite_revisions: Mutex::new(HashMap::new()),
            on_change: RwLock::new(None),
            on_history_change: RwLock::new(None),
            local_lookup: RwLock::new(LocalLookupCache {
                etag: String::new(),
                albums: Arc::new(HashMap::new()),
                albums_by_upc: Arc::new(HashMap::new()),
                tracks: Arc::new(HashMap::new()),
                tracks_by_isrc: Arc::new(HashMap::new()),
            }),
        }))
    }

    pub fn set_missing_retention(&self, d: Duration) {
        self.store.set_missing_retention(d);
    }

    pub fn schema_version(&self) -> Result<i32> {
        self.store.schema_version()
    }

    pub fn close(&self) {
        self.store.close();
    }

    pub fn set_on_change(&self, f: OnChangeFn) {
        *self.on_change.write().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    pub(crate) fn notify_change(&self) {
        let cb = self
            .on_change
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(f) = cb {
            f(self.status());
        }
    }

    pub fn register_remote_source(&self, src: Arc<dyn RemoteSource>) {
        let id = src.provider_id().trim().to_ascii_lowercase();
        if id.is_empty() {
            return;
        }
        self.remotes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, src);
    }

    pub(super) fn remote_source(&self, provider: &str) -> Option<Arc<dyn RemoteSource>> {
        self.remotes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&provider.trim().to_ascii_lowercase())
            .cloned()
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        self.roots.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn status(&self) -> Status {
        let local_scanning = self
            .scan_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .scanning;

        let syncing = self
            .syncing_provs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let counts = self.store.counts_and_providers();
        let has_roots = !self
            .roots
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty();
        let remotes = self
            .remotes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut providers: Vec<ProviderSyncStatus> = Vec::with_capacity(remotes.len() + 1);
        if has_roots || counts.local_albums > 0 || counts.local_tracks > 0 {
            let mut ps = counts.states.get(SOURCE_LOCAL).cloned().unwrap_or_default();
            ps.provider = SOURCE_LOCAL.into();
            ps.source_type = SOURCE_TYPE_LOCAL.into();
            ps.connected = has_roots;
            ps.syncing = local_scanning;
            ps.albums = counts.local_albums;
            ps.tracks = counts.local_tracks;
            providers.push(ps);
        }

        let mut remote_ids: Vec<String> = remotes.keys().cloned().collect();
        remote_ids.sort();
        for id in remote_ids {
            if let Some(src) = remotes.get(&id) {
                let mut ps = counts.states.get(&id).cloned().unwrap_or_default();
                ps.provider = id.clone();
                ps.source_type = SOURCE_TYPE_REMOTE.into();
                ps.connected = src.is_connected();
                ps.syncing = ps.connected && syncing.contains_key(&(id, src.auth_gen()));
                providers.push(ps);
            }
        }

        Status {
            configured: has_roots || !remotes.is_empty(),
            scanning: local_scanning || providers.iter().any(|p| p.syncing),
            tracks: counts.total_tracks,
            albums: counts.total_albums,
            local_tracks: counts.local_tracks,
            local_albums: counts.local_albums,
            remote_tracks: counts.remote_tracks,
            remote_albums: counts.remote_albums,
            missing_tracks: counts.missing_tracks,
            missing_albums: counts.missing_albums,
            providers,
            etag: format!(
                "\"lib-{}-{}-{}-{}\"",
                counts.boot_id, counts.generation, counts.total_tracks, counts.total_albums
            ),
        }
    }

    pub fn etag(&self) -> String {
        self.status().etag
    }

    pub fn query_albums(&self, f: &AlbumFilter) -> Result<(Vec<Album>, i32)> {
        self.store.query_albums(f)
    }

    pub fn query_tracks(&self, f: &TrackFilter) -> Result<(Vec<Track>, i32)> {
        self.store.query_tracks(f)
    }

    pub fn list_local_rec_index_rows(
        &self,
        limit: i32,
    ) -> Result<Vec<crate::library::store::LocalRecIndexRow>> {
        self.store.list_local_rec_index_rows(limit)
    }

    pub fn artist_name_by_qobuz_id(&self, qobuz_artist_id: i64) -> Option<String> {
        self.store.artist_name_by_qobuz_id(qobuz_artist_id)
    }

    pub fn list_artists(&self, f: &FacetFilter) -> Result<(Vec<ArtistSummary>, i32)> {
        self.store.list_artists(f)
    }

    pub fn list_genres(&self, f: &FacetFilter) -> Result<(Vec<GenreSummary>, i32)> {
        self.store.list_genres(f)
    }

    pub fn has_album(&self, id: &str) -> bool {
        self.store.has_album(id)
    }

    pub fn album(&self, id: &str) -> Option<Album> {
        self.store.get_album(id).ok().flatten()
    }

    pub fn track(&self, id: &str) -> Option<Track> {
        self.store.get_track(id).ok().flatten()
    }

    pub fn set_primary_version(&self, album_id: &str) -> Result<Album> {
        self.store.set_primary_version(album_id)?;
        self.notify_change();
        self.store
            .get_album(album_id)?
            .ok_or(LibraryError::NotFound)
    }

    pub fn group_versions(&self, album_ids: &[String]) -> Result<String> {
        let gid = self.store.group_versions(album_ids)?;
        self.notify_change();
        Ok(gid)
    }

    pub fn ungroup_version(&self, album_id: &str) -> Result<Album> {
        self.store.ungroup_version(album_id)?;
        self.notify_change();
        self.store
            .get_album(album_id)?
            .ok_or(LibraryError::NotFound)
    }

    pub(crate) fn radio_directory_entry(&self, id: &str) -> Result<Option<String>> {
        self.store.radio_directory_entry(id)
    }

    pub(crate) fn radio_library(
        &self,
        index: &super::store::radio::StationIndex,
        change: Option<super::store::radio::FavoriteChange>,
    ) -> Result<super::store::radio::RadioLibrary> {
        self.store.radio_library(index, change)
    }

    pub(crate) fn record_radio_start(
        &self,
        id: &str,
        uuid: Option<&str>,
        started_at: i64,
        entry: Option<&str>,
    ) -> Result<()> {
        self.store.record_radio_start(id, uuid, started_at, entry)
    }

    // Updating history should not force clients to reload their entire library.
    pub(crate) fn set_on_history_change(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self
            .on_history_change
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    fn notify_history_change(&self) {
        let cb = self
            .on_history_change
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(f) = cb {
            f();
        }
    }

    pub fn record_play(&self, track: &Track) {
        if let Err(e) = self.store.record_play(track) {
            tracing::warn!(track_id = %track.id, error = %e, "library record play failed");
        } else if !track.id.trim().is_empty() {
            self.notify_history_change();
        }
    }

    pub fn record_play_event(&self, event: &PlayEventRecord) {
        if let Err(e) = self.store.record_play_event(event) {
            tracing::warn!(
                track_id = %event.track.id,
                outcome = event.outcome.as_str(),
                error = %e,
                "library record play event failed"
            );
        } else if !event.track.id.trim().is_empty() {
            self.notify_history_change();
        }
    }

    pub(crate) fn repair_history_art(&self, covers: &[(String, String)]) {
        match self.store.repair_history_art(covers) {
            Ok(0) => (),
            Ok(_) => self.notify_history_change(),
            Err(e) => tracing::warn!(error = %e, "failed to update history artwork"),
        }
    }

    pub fn recently_played_albums(&self, limit: usize) -> Result<Vec<Album>> {
        self.store.recently_played_albums(limit)
    }

    pub fn heavy_rotation(&self, days: i32, limit: i32) -> Result<Vec<HeavyRotationAlbum>> {
        self.store.heavy_rotation(days, limit)
    }

    pub fn play_history(
        &self,
        limit: i32,
        offset: i32,
        outcome: Option<PlayOutcome>,
        zone_id: Option<&str>,
    ) -> Result<(Vec<PlayHistoryEntry>, i64)> {
        self.store.play_history(limit, offset, outcome, zone_id)
    }

    pub fn listening_stats(&self, days: i32, top_limit: i32) -> Result<ListeningStats> {
        self.store.listening_stats(days, top_limit)
    }

    pub fn recent_cooldowns(&self, since_unix: i64) -> Result<RecentCooldowns> {
        self.store.recent_cooldowns(since_unix)
    }

    pub fn recent_play_recency(&self, since_unix: i64) -> Result<RecentPlayRecency> {
        self.store.recent_play_recency(since_unix)
    }

    pub fn recent_played_track_ids(&self, since_unix: i64) -> Result<HashSet<String>> {
        self.store.recent_played_track_ids(since_unix)
    }

    /// Album IDs surfaced as daily picks at or after `since_unix` (repeat suppression).
    pub fn recent_picked_album_ids(&self, since_unix: i64) -> HashSet<String> {
        self.store.recent_picked_album_ids(since_unix)
    }

    /// Picks within `[since_unix, before_unix)` ordered by earliest presentation first.
    pub fn recent_picks(&self, since_unix: i64, before_unix: i64) -> Vec<(String, i64)> {
        self.store.recent_picks(since_unix, before_unix)
    }

    pub fn record_daily_picks(
        &self,
        album_ids: &[String],
        at_unix: i64,
        prune_before_unix: i64,
    ) -> Result<()> {
        self.store
            .record_daily_picks(album_ids, at_unix, prune_before_unix)
    }

    pub fn recent_played_artists(&self, since_unix: i64) -> Result<HashMap<String, i64>> {
        self.store.recent_played_artists(since_unix)
    }

    pub fn track_feedback_since(&self, since_unix: i64) -> Result<HashMap<String, TrackFeedback>> {
        self.store.track_feedback_since(since_unix)
    }

    pub fn unified_search(&self, query: &str, limit: i32) -> Result<UnifiedSearchResult> {
        self.store.unified_search(query, limit)
    }

    fn local_lookup_maps(&self) -> LocalLookupMaps {
        let cur_etag = format!("cat-{}", self.store.catalog_generation());
        {
            let g = self.local_lookup.read().unwrap_or_else(|e| e.into_inner());
            if g.etag == cur_etag && !cur_etag.is_empty() {
                return LocalLookupMaps {
                    albums: Arc::clone(&g.albums),
                    albums_by_upc: Arc::clone(&g.albums_by_upc),
                    tracks: Arc::clone(&g.tracks),
                    tracks_by_isrc: Arc::clone(&g.tracks_by_isrc),
                };
            }
        }
        let local_albs = self
            .store
            .query_albums(&AlbumFilter {
                source_type: SOURCE_TYPE_LOCAL.into(),
                limit: 100_000,
                ..Default::default()
            })
            .map(|(v, _)| v)
            .unwrap_or_default();
        let mut alb_map = HashMap::with_capacity(local_albs.len());
        let mut alb_upc_map = HashMap::new();
        for mut la in local_albs {
            la.in_library = true;
            let upc_key = normalize_upc(&la.upc);
            if !upc_key.is_empty() {
                alb_upc_map.entry(upc_key).or_insert_with(|| la.clone());
            }
            let k = format!(
                "{}|{}",
                norm_media_key(&la.artist),
                norm_media_key(&la.title)
            );
            if k != "|" {
                alb_map.entry(k).or_insert(la);
            }
        }
        let local_tracks = self
            .store
            .query_tracks(&TrackFilter {
                source_type: SOURCE_TYPE_LOCAL.into(),
                limit: 100_000,
                ..Default::default()
            })
            .map(|(v, _)| v)
            .unwrap_or_default();
        let mut by_key: HashMap<String, Vec<Track>> = HashMap::new();
        let mut by_isrc: HashMap<String, Vec<Track>> = HashMap::new();
        for mut lt in local_tracks {
            if !lt.available {
                continue;
            }
            lt.in_library = true;
            let isrc_key = normalize_isrc(&lt.isrc);
            if !isrc_key.is_empty() {
                by_isrc.entry(isrc_key).or_default().push(lt.clone());
            }
            let k = format!(
                "{}|{}",
                norm_media_key(&lt.artist),
                norm_media_key(&lt.title)
            );
            if k != "|" {
                by_key.entry(k).or_default().push(lt);
            }
        }
        let albums = Arc::new(alb_map);
        let albums_by_upc = Arc::new(alb_upc_map);
        let tracks = Arc::new(by_key);
        let tracks_by_isrc = Arc::new(by_isrc);
        let mut g = self.local_lookup.write().unwrap_or_else(|e| e.into_inner());
        g.etag = cur_etag;
        g.albums = Arc::clone(&albums);
        g.albums_by_upc = Arc::clone(&albums_by_upc);
        g.tracks = Arc::clone(&tracks);
        g.tracks_by_isrc = Arc::clone(&tracks_by_isrc);
        LocalLookupMaps {
            albums,
            albums_by_upc,
            tracks,
            tracks_by_isrc,
        }
    }

    /// Refresh badges without changing the identity or order of a cached shelf.
    pub(crate) fn refresh_album_membership(&self, albums: &mut [Album]) {
        for album in albums {
            album.in_library = self.has_album(&album.id);
            for track in &mut album.tracks {
                self.refresh_track_membership(track);
            }
        }
    }

    pub(crate) fn refresh_track_membership(&self, track: &mut Track) {
        let current = self.track(&track.id);
        track.in_library = current.as_ref().is_some_and(|t| t.in_library);
        track.saved_individually = current.as_ref().is_some_and(|t| t.saved_individually);
        if let Some(current) = current {
            track.play_count = current.play_count;
            track.last_played_at = current.last_played_at;
        }
    }

    pub fn prefer_local_albums(&self, albums: Vec<Album>) -> Vec<Album> {
        if albums.is_empty() {
            return albums;
        }
        let maps = self.local_lookup_maps();

        albums
            .into_iter()
            .map(|mut a| {
                if a.source == SOURCE_LOCAL {
                    self.refresh_album_membership(std::slice::from_mut(&mut a));
                    return a;
                }
                let upc_key = normalize_upc(&a.upc);
                if !upc_key.is_empty()
                    && let Some(mut matched) = maps.albums_by_upc.get(&upc_key).cloned()
                {
                    if matched.artwork_url.is_empty() {
                        matched.artwork_url = a.artwork_url;
                    }
                    return matched;
                }
                if let Some(mut matched) = match_local_album(&maps.albums, &a.artist, &a.title) {
                    if matched.artwork_url.is_empty() {
                        matched.artwork_url = a.artwork_url;
                    }
                    return matched;
                }
                self.refresh_album_membership(std::slice::from_mut(&mut a));
                a
            })
            .collect()
    }

    pub fn prefer_local_tracks(&self, tracks: Vec<Track>) -> Vec<Track> {
        if tracks.is_empty() {
            return tracks;
        }
        let maps = self.local_lookup_maps();
        let by_key = &maps.tracks;
        let by_isrc = &maps.tracks_by_isrc;

        tracks
            .into_iter()
            .map(|mut tr| {
                if tr.source == SOURCE_LOCAL {
                    self.refresh_track_membership(&mut tr);
                    return tr;
                }
                let isrc_key = normalize_isrc(&tr.isrc);
                if !isrc_key.is_empty()
                    && let Some(cands) = by_isrc.get(&isrc_key)
                    && let Some(mut best) = pick_best_local_track(cands, &tr.album)
                {
                    if best.artwork_url.is_empty() {
                        best.artwork_url = tr.artwork_url;
                    }
                    return best;
                }
                let k = format!(
                    "{}|{}",
                    norm_media_key(&tr.artist),
                    norm_media_key(&tr.title)
                );
                if let Some(cands) = by_key.get(&k)
                    && let Some(mut best) = pick_best_local_track(cands, &tr.album)
                {
                    if best.artwork_url.is_empty() {
                        best.artwork_url = tr.artwork_url;
                    }
                    return best;
                }
                self.refresh_track_membership(&mut tr);
                tr
            })
            .collect()
    }

    pub fn get_pref(&self, key: &str) -> Result<Option<String>> {
        self.store.get_pref(key)
    }

    pub fn set_pref(&self, key: &str, value: &str) -> Result<()> {
        self.store.set_pref(key, value)
    }

    pub(crate) fn set_prefs(&self, prefs: &[(&str, &str)]) -> Result<()> {
        self.store.set_prefs(prefs)
    }

    pub fn delete_pref(&self, key: &str) -> Result<()> {
        self.store.delete_pref(key)
    }

    pub fn list_prefs(&self) -> Result<HashMap<String, String>> {
        self.store.list_prefs()
    }

    pub fn list_device_settings(&self) -> Result<Vec<DeviceSettings>> {
        self.store.list_device_settings()
    }

    pub fn upsert_device_settings(&self, s: &DeviceSettings) -> Result<DeviceSettings> {
        self.store.upsert_device_settings(s)
    }

    pub fn get_provider_credentials<T: DeserializeOwned>(
        &self,
        provider: &str,
    ) -> Result<Option<T>> {
        self.store.get_provider_credentials(provider)
    }

    pub fn set_provider_credentials<T: Serialize>(&self, provider: &str, src: &T) -> Result<()> {
        self.store.set_provider_credentials(provider, src)
    }

    pub fn delete_provider_credentials(&self, provider: &str) -> Result<()> {
        self.store.delete_provider_credentials(provider)
    }

    pub fn local_art_hashes(&self) -> Result<Vec<String>> {
        self.store.list_local_art_hashes()
    }

    pub fn cover_art(&self, track_id: &str) -> Option<(Vec<u8>, String)> {
        let t = self.track(track_id)?;
        local::load_track_cover_art(&t)
    }

    pub fn list_albums_needing_enrichment(&self, now: i64, limit: usize) -> Result<Vec<Album>> {
        self.store.list_albums_needing_enrichment(now, limit)
    }

    pub fn apply_album_enrichment(
        &self,
        album_id: &str,
        update: &AlbumEnrichmentUpdate,
    ) -> Result<()> {
        self.store.apply_album_enrichment(album_id, update)
    }

    pub fn enrichment_stats(&self) -> Result<EnrichmentStats> {
        self.store.get_enrichment_stats()
    }

    pub fn reset_enrichment_for_retry(&self, include_unmatched: bool) -> Result<usize> {
        self.store.reset_enrichment_for_retry(include_unmatched)
    }

    pub fn list_entity_tags(&self, entity_type: &str, entity_id: &str) -> Result<Vec<EntityTag>> {
        self.store.list_entity_tags(entity_type, entity_id)
    }

    pub fn catalog_generation(&self) -> u64 {
        self.store.catalog_generation()
    }

    pub fn get_rec_qobuz_map(
        &self,
        entity_type: &str,
        mbid: &str,
    ) -> Result<Option<RecQobuzMapEntry>> {
        self.store.get_rec_qobuz_map(entity_type, mbid)
    }

    pub fn put_rec_qobuz_map(
        &self,
        entity_type: &str,
        mbid: &str,
        qobuz_id: &str,
        payload_json: &str,
        found: bool,
    ) -> Result<()> {
        self.store
            .put_rec_qobuz_map(entity_type, mbid, qobuz_id, payload_json, found)
    }

    pub fn cover_art_by_hash(&self, hash: &str) -> Option<(Vec<u8>, String)> {
        let h = hash.trim();
        if h.is_empty() {
            return None;
        }
        let t = self
            .store
            .get_track_by_artwork_url(&format!("/media/art/{h}"))
            .ok()
            .flatten()?;
        local::load_track_cover_art(&t)
    }

    // --- Playlists ---

    pub fn list_playlists(&self) -> Result<Vec<super::PlaylistSummary>> {
        self.store.list_playlists()
    }

    pub fn get_playlist(&self, id: &str) -> Result<Option<super::PlaylistDetail>> {
        self.store.get_playlist(id)
    }

    pub fn create_playlist(
        &self,
        name: &str,
        description: &str,
        items: &[super::PlaylistTrackInput],
    ) -> Result<super::PlaylistDetail> {
        self.store.create_playlist(name, description, items)
    }

    pub fn search_playlists(&self, query: &str, limit: i32) -> Result<Vec<super::PlaylistSummary>> {
        self.store.search_playlists(query, limit)
    }

    pub fn import_remote_playlist(
        &self,
        external_id: &str,
        name: &str,
        description: &str,
        artwork_url: &str,
        items: &[super::PlaylistTrackInput],
    ) -> Result<super::PlaylistDetail> {
        self.store
            .import_remote_playlist(external_id, name, description, artwork_url, items)
    }

    pub fn update_playlist(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<super::PlaylistDetail> {
        self.store.update_playlist(id, name, description)
    }

    pub fn delete_playlist(&self, id: &str) -> Result<bool> {
        self.store.delete_playlist(id)
    }

    pub fn add_playlist_items(
        &self,
        playlist_id: &str,
        items: &[super::PlaylistTrackInput],
        allow_duplicates: bool,
    ) -> Result<(super::PlaylistDetail, usize)> {
        self.store
            .add_playlist_items(playlist_id, items, allow_duplicates)
    }

    pub fn remove_playlist_item(
        &self,
        playlist_id: &str,
        item_id: &str,
    ) -> Result<super::PlaylistDetail> {
        self.store.remove_playlist_item(playlist_id, item_id)
    }

    pub fn reorder_playlist_item(
        &self,
        playlist_id: &str,
        item_id: &str,
        to_position: usize,
    ) -> Result<super::PlaylistDetail> {
        self.store
            .reorder_playlist_item(playlist_id, item_id, to_position)
    }

    pub fn touch_playlist_played(&self, playlist_id: &str) -> Result<()> {
        self.store.touch_playlist_played(playlist_id)
    }

    pub fn replace_remote_playlists(
        &self,
        source: &str,
        playlists: &[super::SyncedRemotePlaylist],
    ) -> Result<usize> {
        self.store.replace_remote_playlists(source, playlists)
    }

    pub fn replace_remote_playlist_items(
        &self,
        playlist_id: &str,
        items: &[super::SyncedRemotePlaylistItem],
    ) -> Result<super::PlaylistDetail> {
        self.store.replace_remote_playlist_items(playlist_id, items)
    }

    pub fn clear_remote_playlists(&self, source: &str) -> Result<usize> {
        self.store.clear_remote_playlists(source)
    }

    pub fn get_playlist_synced_external_ids(
        &self,
        playlist_id: &str,
    ) -> Result<std::collections::HashSet<String>> {
        self.store.get_playlist_synced_external_ids(playlist_id)
    }

    pub fn get_playlist_qobuz_id(&self, playlist_id: &str) -> Result<Option<(i64, bool)>> {
        self.store.get_playlist_qobuz_id(playlist_id)
    }

    pub fn link_playlist_to_qobuz(
        &self,
        playlist_id: &str,
        qobuz_id: i64,
        item_ext_links: &[(String, String)],
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<super::store::PlaylistDetail> {
        self.store
            .link_playlist_to_qobuz(playlist_id, qobuz_id, item_ext_links, name, description)
    }

    pub fn unlink_playlist_from_qobuz(
        &self,
        playlist_id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<super::store::PlaylistDetail> {
        self.store
            .unlink_playlist_from_qobuz(playlist_id, name, description)
    }

    pub fn compute_qobuz_move(
        &self,
        playlist_id: &str,
        item_id: &str,
        to_position: usize,
    ) -> Result<Option<(i64, usize)>> {
        self.store
            .compute_qobuz_move(playlist_id, item_id, to_position)
    }

    pub fn get_playlist_item_external_id(
        &self,
        playlist_id: &str,
        item_id: &str,
    ) -> Result<Option<(String, i32)>> {
        self.store
            .get_playlist_item_external_id(playlist_id, item_id)
    }

    pub fn find_qobuz_track_id_by_isrc(&self, isrc: &str) -> Option<i64> {
        self.store.find_qobuz_track_id_by_isrc(isrc)
    }

    pub fn copy_playlist_to_local(
        &self,
        playlist_id: &str,
        new_name: Option<&str>,
    ) -> Result<super::PlaylistDetail> {
        self.store.copy_playlist_to_local(playlist_id, new_name)
    }
}

fn norm_media_key(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn match_local_album(
    local_by_key: &HashMap<String, Album>,
    artist: &str,
    title: &str,
) -> Option<Album> {
    let na = norm_media_key(artist);
    let nt = norm_media_key(title);
    if na.is_empty() || nt.is_empty() {
        return None;
    }
    if let Some(la) = local_by_key.get(&format!("{na}|{nt}")) {
        return Some(la.clone());
    }
    if let Some(idx) = title.find(['(', '['])
        && idx > 0
    {
        let base = norm_media_key(&title[..idx]);
        if !base.is_empty()
            && let Some(la) = local_by_key.get(&format!("{na}|{base}"))
        {
            return Some(la.clone());
        }
    }
    None
}

fn pick_best_local_track(cands: &[Track], want_album: &str) -> Option<Track> {
    let first = cands.first()?;
    let want_key = norm_media_key(want_album);
    let mut best = first;
    let mut best_alb_match = !want_key.is_empty() && norm_media_key(&best.album) == want_key;
    for c in &cands[1..] {
        let alb_match = !want_key.is_empty() && norm_media_key(&c.album) == want_key;
        if alb_match && !best_alb_match {
            best = c;
            best_alb_match = true;
            continue;
        }
        if alb_match == best_alb_match
            && (c.sample_rate > best.sample_rate
                || (c.sample_rate == best.sample_rate && c.bit_depth > best.bit_depth))
        {
            best = c;
        }
    }
    Some(best.clone())
}
