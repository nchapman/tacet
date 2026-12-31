use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::query::{ALBUM_SELECT_COLS_A, row_to_album};
use super::{LibraryStore, unix_to_dt};
use crate::library::types::{
    Album, HeavyRotationAlbum, LibraryError, Result, Track, normalize_isrc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PlayOutcome {
    #[default]
    Completed,
    Skipped,
    Partial,
}

impl PlayOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Skipped => "skipped",
            Self::Partial => "partial",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "completed" => Some(Self::Completed),
            "skipped" => Some(Self::Skipped),
            "partial" => Some(Self::Partial),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PlayContext {
    #[default]
    Manual,
    Album,
    Playlist,
    Radio,
    Autoplay,
    Shuffle,
}

impl PlayContext {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Album => "album",
            Self::Playlist => "playlist",
            Self::Radio => "radio",
            Self::Autoplay => "autoplay",
            Self::Shuffle => "shuffle",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "manual" => Some(Self::Manual),
            "album" => Some(Self::Album),
            "playlist" => Some(Self::Playlist),
            "radio" => Some(Self::Radio),
            "autoplay" => Some(Self::Autoplay),
            "shuffle" => Some(Self::Shuffle),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlayEventRecord {
    pub track: Track,
    pub zone_id: String,
    pub source_context: PlayContext,
    pub started_at: DateTime<Utc>,
    pub played_at: DateTime<Utc>,
    pub listened_sec: i32,
    pub duration_sec: i32,
    pub outcome: PlayOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayHistoryEntry {
    pub id: i64,
    pub track_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album_id: String,
    pub provider: String,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album_artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genre: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub isrc: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb_recording_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb_artist_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qobuz_track_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qobuz_artist_id: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artwork_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zone_id: String,
    pub source_context: PlayContext,
    pub started_at: DateTime<Utc>,
    pub played_at: DateTime<Utc>,
    pub listened_sec: i32,
    pub duration_sec: i32,
    pub outcome: PlayOutcome,
}

/// Cross-provider most-recent `played_at` timestamps for freshness-aware shuffle.
#[derive(Debug, Clone, Default)]
pub struct RecentPlayRecency {
    pub track_last_played: HashMap<String, i64>,
    pub isrc_last_played: HashMap<String, i64>,
    pub qobuz_last_played: HashMap<i64, i64>,
}

impl RecentPlayRecency {
    /// Returns the most recent `played_at` unix timestamp matching this track across
    /// `track.id`, normalized `isrc`, or `qobuz_track_id`.
    pub fn last_played_at(&self, track: &Track) -> Option<i64> {
        let mut best = self.track_last_played.get(&track.id).copied();
        let isrc = normalize_isrc(&track.isrc);
        if !isrc.is_empty()
            && let Some(&ts) = self.isrc_last_played.get(&isrc)
        {
            best = Some(best.map_or(ts, |b| b.max(ts)));
        }
        if track.qobuz_track_id > 0
            && let Some(&ts) = self.qobuz_last_played.get(&track.qobuz_track_id)
        {
            best = Some(best.map_or(ts, |b| b.max(ts)));
        }
        best
    }
}

/// Cross-provider cooldown sets built from recent `play_events`.
/// Used by Radio & Autoplay to avoid repeating the same recording across local + Qobuz.
#[derive(Debug, Clone, Default)]
pub struct RecentCooldowns {
    pub track_ids: HashSet<String>,
    pub isrcs: HashSet<String>,
    pub mb_recording_ids: HashSet<String>,
    pub qobuz_track_ids: HashSet<i64>,
    /// Lowercased artist name -> most recent `played_at` unix timestamp.
    pub artists: HashMap<String, i64>,
}

impl RecentCooldowns {
    pub fn contains_track(&self, track: &Track) -> bool {
        if self.track_ids.contains(&track.id) {
            return true;
        }
        if !track.isrc.is_empty() && self.isrcs.contains(&track.isrc) {
            return true;
        }
        if !track.mb_recording_id.is_empty()
            && self.mb_recording_ids.contains(&track.mb_recording_id)
        {
            return true;
        }
        track.qobuz_track_id > 0 && self.qobuz_track_ids.contains(&track.qobuz_track_id)
    }
}

#[derive(Debug, Clone, Default)]
pub struct TrackFeedback {
    pub completions: i32,
    pub skips: i32,
    pub last_played_at: i64,
    pub last_skipped_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopArtistEntry {
    pub artist: String,
    pub plays: i64,
    pub listened_sec: i64,
    pub last_played_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListeningStats {
    pub days: i32,
    pub total_plays: i64,
    pub total_skips: i64,
    pub total_listened_sec: i64,
    pub top_artists: Vec<TopArtistEntry>,
}

struct TrackSnapshot {
    album_id: String,
    title: String,
    artist: String,
    album_artist: String,
    album: String,
    genre: String,
    isrc: String,
    mb_recording_id: String,
    mb_artist_id: String,
    qobuz_track_id: Option<i64>,
    qobuz_artist_id: Option<i64>,
    artwork_url: String,
    duration_sec: i32,
}

fn resolve_track_snapshot(
    tx: &rusqlite::Transaction<'_>,
    track: &Track,
    duration_override: i32,
) -> Result<TrackSnapshot> {
    let mut snap = TrackSnapshot {
        album_id: track.album_id.clone(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album_artist: track.album_artist.clone(),
        album: track.album.clone(),
        genre: track.genre.clone(),
        isrc: track.isrc.clone(),
        mb_recording_id: track.mb_recording_id.clone(),
        mb_artist_id: track.mb_artist_id.clone(),
        qobuz_track_id: (track.qobuz_track_id > 0).then_some(track.qobuz_track_id),
        qobuz_artist_id: (track.qobuz_artist_id > 0).then_some(track.qobuz_artist_id),
        artwork_url: track.artwork_url.clone(),
        duration_sec: if duration_override > 0 {
            duration_override
        } else {
            track.duration_sec.max(0)
        },
    };

    if let Some(db) = tx
        .query_row(
            "SELECT album_id, title, artist, album_artist, album, genre, isrc,
                    mb_recording_id, mb_artist_id, qobuz_track_id, qobuz_artist_id, duration_sec
             FROM tracks WHERE id = ?1",
            params![track.id],
            |r| {
                Ok(TrackSnapshot {
                    album_id: r.get(0)?,
                    title: r.get(1)?,
                    artist: r.get(2)?,
                    album_artist: r.get(3)?,
                    album: r.get(4)?,
                    genre: r.get(5)?,
                    isrc: r.get(6)?,
                    mb_recording_id: r.get(7)?,
                    mb_artist_id: r.get(8)?,
                    qobuz_track_id: r.get::<_, Option<i64>>(9)?.filter(|&v| v > 0),
                    qobuz_artist_id: r.get::<_, Option<i64>>(10)?.filter(|&v| v > 0),
                    artwork_url: String::new(),
                    duration_sec: r.get(11)?,
                })
            },
        )
        .optional()?
    {
        snap.album_id = non_empty_or(&snap.album_id, &db.album_id);
        snap.title = non_empty_or(&snap.title, &db.title);
        snap.artist = non_empty_or(&snap.artist, &db.artist);
        snap.album_artist = non_empty_or(&snap.album_artist, &db.album_artist);
        snap.album = non_empty_or(&snap.album, &db.album);
        snap.genre = non_empty_or(&snap.genre, &db.genre);
        snap.isrc = non_empty_or(&snap.isrc, &db.isrc);
        snap.mb_recording_id = non_empty_or(&snap.mb_recording_id, &db.mb_recording_id);
        snap.mb_artist_id = non_empty_or(&snap.mb_artist_id, &db.mb_artist_id);
        snap.qobuz_track_id = snap.qobuz_track_id.or(db.qobuz_track_id);
        snap.qobuz_artist_id = snap.qobuz_artist_id.or(db.qobuz_artist_id);
        if snap.duration_sec <= 0 {
            snap.duration_sec = db.duration_sec.max(0);
        }
    }

    if snap.artwork_url.is_empty() && !snap.album_id.is_empty() {
        snap.artwork_url = tx
            .query_row(
                "SELECT artwork_url FROM albums WHERE id = ?1",
                params![snap.album_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_default();
    }

    Ok(snap)
}

impl LibraryStore {
    /// Records a completed, skipped, or partial playback event with full metadata snapshot.
    /// Only `PlayOutcome::Completed` increments `tracks.play_count` and `tracks.last_played_at`.
    pub fn record_play_event(&self, event: &PlayEventRecord) -> Result<()> {
        let track = &event.track;
        if track.id.trim().is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;

        let provider = if track.provider.is_empty() {
            track.source.as_str()
        } else {
            track.provider.as_str()
        };
        let snap = resolve_track_snapshot(&tx, track, event.duration_sec)?;
        let listened_sec = event.listened_sec.max(0);
        let started_unix = event.started_at.timestamp();
        let played_unix = event.played_at.timestamp().max(started_unix);

        if event.outcome == PlayOutcome::Completed {
            tx.execute(
                "UPDATE tracks
                 SET play_count = play_count + 1,
                     last_played_at = MAX(last_played_at, ?1)
                 WHERE id = ?2",
                params![played_unix, track.id],
            )?;
        }

        tx.execute(
            "INSERT INTO play_events (
                track_id, album_id, provider,
                title, artist, album_artist, album, genre, isrc,
                mb_recording_id, mb_artist_id, qobuz_track_id, qobuz_artist_id, artwork_url,
                zone_id, source_context, started_at, played_at, listened_sec, duration_sec, outcome
             ) VALUES (
                ?1, ?2, ?3,
                ?4, ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18, ?19, ?20, ?21
             )",
            params![
                track.id,
                snap.album_id,
                provider,
                snap.title,
                snap.artist,
                snap.album_artist,
                snap.album,
                snap.genre,
                snap.isrc,
                snap.mb_recording_id,
                snap.mb_artist_id,
                snap.qobuz_track_id,
                snap.qobuz_artist_id,
                snap.artwork_url,
                event.zone_id,
                event.source_context.as_str(),
                started_unix,
                played_unix,
                listened_sec,
                snap.duration_sec,
                event.outcome.as_str(),
            ],
        )?;

        tx.commit()?;
        inner.generation += 1;
        Ok(())
    }

    /// Convenience helper recording a completed manual play right now.
    pub fn record_play(&self, track: &Track) -> Result<()> {
        let now = Utc::now();
        let dur = track.duration_sec.max(0);
        let started = now - chrono::Duration::seconds(i64::from(dur));
        self.record_play_event(&PlayEventRecord {
            track: track.clone(),
            zone_id: String::new(),
            source_context: PlayContext::Manual,
            started_at: started,
            played_at: now,
            listened_sec: dur,
            duration_sec: dur,
            outcome: PlayOutcome::Completed,
        })
    }

    /// Returns library albums ranked by recency- and context-weighted completed plays.
    /// Passive autoplay (0.25x) and radio (0.5x) are down-weighted so unattended listening
    /// does not drown out deliberately played albums.
    pub fn heavy_rotation(&self, mut days: i32, mut limit: i32) -> Result<Vec<HeavyRotationAlbum>> {
        if days <= 0 {
            days = 90;
        }
        if limit <= 0 || limit > 100 {
            limit = 20;
        }
        let now = Utc::now().timestamp();
        let since = now - i64::from(days) * 86_400;
        let cut4d = now - 4 * 86_400;
        let cut14d = now - 14 * 86_400;
        let cut30d = now - 30 * 86_400;

        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;

        let mut stmt = conn.prepare(
            "SELECT a.id, a.source_type, a.provider, a.external_id, a.title, a.artist, a.genre, a.year,
                    a.track_count, a.duration_sec, a.artwork_url, a.primary_format,
                    a.max_bit_depth, a.max_sample_rate, a.version_group_id, a.is_primary,
                    a.is_partial, a.available, a.added_at,
                    COUNT(pe.id) AS recent_plays,
                    MAX(pe.played_at) AS last_played,
                    SUM(
                      (CASE
                        WHEN pe.played_at >= ?1 THEN 100.0
                        WHEN pe.played_at >= ?2 THEN 70.0
                        WHEN pe.played_at >= ?3 THEN 50.0
                        ELSE 20.0
                      END) *
                      (CASE pe.source_context
                        WHEN 'autoplay' THEN 0.25
                        WHEN 'radio'    THEN 0.50
                        ELSE 1.0
                      END)
                    ) AS frecency_score
             FROM play_events pe
             JOIN albums a ON a.id = pe.album_id
             WHERE pe.played_at >= ?4 AND pe.outcome = 'completed' AND a.available = 1
             GROUP BY a.id
             ORDER BY frecency_score DESC, last_played DESC
             LIMIT ?5",
        )?;

        let rows = stmt.query_map(params![cut4d, cut14d, cut30d, since, limit], |r| {
            let provider: String = r.get(2)?;
            let added_unix: i64 = r.get(18)?;
            let last_played_unix: i64 = r.get(20)?;
            let is_partial: bool = r.get(16)?;
            let available: bool = r.get(17)?;
            let album = Album {
                id: r.get(0)?,
                source: provider.clone(),
                source_type: r.get(1)?,
                provider,
                external_id: r.get(3)?,
                title: r.get(4)?,
                artist: r.get(5)?,
                genre: r.get(6)?,
                year: r.get(7)?,
                track_count: r.get(8)?,
                duration_sec: r.get(9)?,
                artwork_url: r.get(10)?,
                primary_format: r.get(11)?,
                max_bit_depth: r.get(12)?,
                max_sample_rate: r.get(13)?,
                version_group_id: r.get(14)?,
                is_primary: r.get::<_, i32>(15)? != 0,
                is_partial,
                available,
                added_at: unix_to_dt(added_unix),
                in_library: available && !is_partial,
                ..Default::default()
            };
            Ok(HeavyRotationAlbum {
                album,
                recent_plays: r.get(19)?,
                last_played: unix_to_dt(last_played_unix),
            })
        })?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Patch legacy snapshot covers only; never replace a newer local or
    /// provider reference, change play counts, or add an album to the library.
    pub(crate) fn repair_history_art(&self, covers: &[(String, String)]) -> Result<usize> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        let mut changed = 0;
        for (id, art) in covers {
            changed += tx.execute(
                "UPDATE play_events SET artwork_url = ?2
                 WHERE album_id = ?1 AND (artwork_url = '' OR artwork_url LIKE 'https://%'
                     OR artwork_url LIKE 'http://%' OR artwork_url LIKE '/media/art/remote%')",
                params![id, art],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Walk idx_play_events_recent only until we have enough distinct albums.
    /// Limiting the events first would let repeat plays displace older albums.
    pub fn recently_played_albums(&self, limit: usize) -> Result<Vec<Album>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut history = conn.prepare(
            "SELECT album_id, album, artist, album_artist, artwork_url
             FROM play_events ORDER BY played_at DESC, id DESC",
        )?;
        let mut library = conn.prepare(&format!(
            "SELECT {ALBUM_SELECT_COLS_A}, 0 FROM albums a WHERE a.id = ?1"
        ))?;
        let mut rows = history.query([])?;
        let mut seen = HashSet::new();
        let mut albums = Vec::new();
        while albums.len() < limit {
            let Some(row) = rows.next()? else { break };
            let raw: String = row.get(0)?;
            let id = raw.trim();
            if id.is_empty() || seen.contains(id) {
                continue;
            }
            // Prefer current metadata, but retain non-library streams and removed
            // albums using the latest play snapshot without a provider request.
            let album = match library
                .query_row([id], |r| row_to_album(r, false))
                .optional()?
            {
                Some(mut album) => {
                    // A removed library entry can still have a legacy URL even
                    // after its play snapshot has been repaired.
                    if id.starts_with("qobuz:")
                        && !album.artwork_url.starts_with("/media/art/qobuz/")
                    {
                        let snapshot: String = row.get(4)?;
                        if snapshot.starts_with("/media/art/qobuz/") {
                            album.artwork_url = snapshot;
                        }
                    }
                    album
                }
                None => album_from_play(id, row)?,
            };
            seen.insert(album.id.clone());
            albums.push(album);
        }
        Ok(albums)
    }

    /// Paginated listening history across both local and non-library streaming tracks.
    pub fn play_history(
        &self,
        mut limit: i32,
        mut offset: i32,
        outcome: Option<PlayOutcome>,
        zone_id: Option<&str>,
    ) -> Result<(Vec<PlayHistoryEntry>, i64)> {
        if limit <= 0 || limit > 200 {
            limit = 50;
        }
        if offset < 0 {
            offset = 0;
        }
        let outcome_val = outcome.map(|o| o.as_str());
        let zone_val = zone_id.map(str::trim).filter(|s| !s.is_empty());

        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;

        let mut conds: Vec<&'static str> = Vec::new();
        let mut filter_params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(o) = outcome_val {
            conds.push("outcome = ?");
            filter_params.push(rusqlite::types::Value::Text(o.to_string()));
        }
        if let Some(z) = zone_val {
            conds.push("zone_id = ?");
            filter_params.push(rusqlite::types::Value::Text(z.to_string()));
        }
        let where_clause = if conds.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conds.join(" AND "))
        };

        let count_sql = format!("SELECT COUNT(*) FROM play_events {where_clause}");
        let total: i64 = conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(filter_params.iter()),
            |r| r.get(0),
        )?;

        let query_sql = format!(
            "SELECT id, track_id, album_id, provider,
                    title, artist, album_artist, album, genre, isrc,
                    mb_recording_id, mb_artist_id, qobuz_track_id, qobuz_artist_id, artwork_url,
                    zone_id, source_context, started_at, played_at, listened_sec, duration_sec, outcome
             FROM play_events
             {where_clause}
             ORDER BY played_at DESC, id DESC
             LIMIT ? OFFSET ?"
        );
        let mut query_params = filter_params;
        query_params.push(rusqlite::types::Value::Integer(i64::from(limit)));
        query_params.push(rusqlite::types::Value::Integer(i64::from(offset)));

        let mut stmt = conn.prepare(&query_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(query_params.iter()), |r| {
            let ctx_raw: String = r.get(16)?;
            let started_unix: i64 = r.get(17)?;
            let played_unix: i64 = r.get(18)?;
            let out_raw: String = r.get(21)?;
            Ok(PlayHistoryEntry {
                id: r.get(0)?,
                track_id: r.get(1)?,
                album_id: r.get(2)?,
                provider: r.get(3)?,
                title: r.get(4)?,
                artist: r.get(5)?,
                album_artist: r.get(6)?,
                album: r.get(7)?,
                genre: r.get(8)?,
                isrc: r.get(9)?,
                mb_recording_id: r.get(10)?,
                mb_artist_id: r.get(11)?,
                qobuz_track_id: r.get::<_, Option<i64>>(12)?.filter(|&v| v > 0),
                qobuz_artist_id: r.get::<_, Option<i64>>(13)?.filter(|&v| v > 0),
                artwork_url: r.get(14)?,
                zone_id: r.get(15)?,
                source_context: PlayContext::parse(&ctx_raw).unwrap_or(PlayContext::Manual),
                started_at: unix_to_dt(started_unix).unwrap_or_else(Utc::now),
                played_at: unix_to_dt(played_unix).unwrap_or_else(Utc::now),
                listened_sec: r.get(19)?,
                duration_sec: r.get(20)?,
                outcome: PlayOutcome::parse(&out_raw).unwrap_or(PlayOutcome::Completed),
            })
        })?;

        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok((items, total))
    }

    /// Aggregated listening statistics and top artists over the last `days` days.
    pub fn listening_stats(&self, mut days: i32, mut top_limit: i32) -> Result<ListeningStats> {
        if days <= 0 {
            days = 90;
        }
        if top_limit <= 0 || top_limit > 100 {
            top_limit = 20;
        }
        let now = Utc::now().timestamp();
        let since = now - i64::from(days) * 86_400;

        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;

        let (total_plays, total_skips, total_listened_sec): (i64, i64, i64) = conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN outcome = 'completed' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN outcome = 'skipped' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(listened_sec), 0)
             FROM play_events
             WHERE played_at >= ?1",
            params![since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;

        let mut stmt = conn.prepare(
            "SELECT artist,
                    COUNT(*) AS plays,
                    COALESCE(SUM(listened_sec), 0) AS listened_sec,
                    MAX(played_at) AS last_played
             FROM play_events
             WHERE played_at >= ?1 AND outcome = 'completed' AND artist != ''
             GROUP BY LOWER(artist)
             ORDER BY plays DESC, listened_sec DESC, last_played DESC
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(params![since, top_limit], |r| {
            let last_unix: i64 = r.get(3)?;
            Ok(TopArtistEntry {
                artist: r.get(0)?,
                plays: r.get(1)?,
                listened_sec: r.get(2)?,
                last_played_at: unix_to_dt(last_unix).unwrap_or_else(Utc::now),
            })
        })?;

        let mut top_artists = Vec::new();
        for row in rows {
            top_artists.push(row?);
        }

        Ok(ListeningStats {
            days,
            total_plays,
            total_skips,
            total_listened_sec,
            top_artists,
        })
    }

    /// Cross-provider cooldown sets (track IDs, ISRCs, MB recording IDs, Qobuz IDs, and artists)
    /// for all plays/skips since `since_unix`.
    pub fn recent_cooldowns(&self, since_unix: i64) -> Result<RecentCooldowns> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT track_id, isrc, mb_recording_id, qobuz_track_id, artist, played_at
             FROM play_events
             WHERE played_at >= ?1",
        )?;
        let rows = stmt.query_map(params![since_unix], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        let mut out = RecentCooldowns::default();
        for row in rows {
            let (tid, isrc, mbid, qid, artist, played_at) = row?;
            if !tid.is_empty() {
                out.track_ids.insert(tid);
            }
            if !isrc.is_empty() {
                out.isrcs.insert(isrc);
            }
            if !mbid.is_empty() {
                out.mb_recording_ids.insert(mbid);
            }
            if let Some(q) = qid.filter(|&v| v > 0) {
                out.qobuz_track_ids.insert(q);
            }
            if !artist.is_empty() {
                let key = artist.to_lowercase();
                out.artists
                    .entry(key)
                    .and_modify(|ts| *ts = (*ts).max(played_at))
                    .or_insert(played_at);
            }
        }
        Ok(out)
    }

    /// Track IDs played or skipped since `since_unix` (used for Radio/Autoplay cooldowns).
    pub fn recent_played_track_ids(&self, since_unix: i64) -> Result<HashSet<String>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt =
            conn.prepare("SELECT DISTINCT track_id FROM play_events WHERE played_at >= ?1")?;
        let rows = stmt.query_map(params![since_unix], |r| r.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for row in rows {
            out.insert(row?);
        }
        Ok(out)
    }

    /// Album IDs surfaced as daily picks at or after `since_unix`.
    pub fn recent_picked_album_ids(&self, since_unix: i64) -> HashSet<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = inner.conn.as_ref() else {
            return HashSet::new();
        };
        let mut stmt =
            match conn.prepare("SELECT album_id FROM daily_pick_seen WHERE presented_at >= ?1") {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "daily_pick_seen query failed; repeat suppression disabled"
                    );
                    return HashSet::new();
                }
            };
        let rows = stmt.query_map(params![since_unix], |r| r.get::<_, String>(0));
        let mut out = HashSet::new();
        match rows {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok(id) => {
                            out.insert(id);
                        }
                        Err(e) => tracing::warn!(error = %e, "daily_pick_seen row read failed"),
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "daily_pick_seen iteration failed"),
        }
        out
    }

    /// Album IDs surfaced as daily picks within `[since_unix, before_unix)`, ordered by
    /// earliest presentation first. The upper bound keeps a day's row stable: picks
    /// recorded by today's build must not suppress themselves from today's rebuilds.
    pub fn recent_picks(&self, since_unix: i64, before_unix: i64) -> Vec<(String, i64)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = inner.conn.as_ref() else {
            return Vec::new();
        };
        let mut stmt =
            match conn.prepare("SELECT album_id, presented_at FROM daily_pick_seen WHERE presented_at >= ?1 AND presented_at < ?2 ORDER BY presented_at ASC")
            {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "daily_pick_seen query failed; repeat suppression disabled"
                    );
                    return Vec::new();
                }
            };
        let rows = stmt.query_map(params![since_unix, before_unix], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        });
        let mut out = Vec::new();
        match rows {
            Ok(rows) => {
                for row in rows {
                    match row {
                        Ok(pair) => out.push(pair),
                        Err(e) => tracing::warn!(error = %e, "daily_pick_seen row read failed"),
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "daily_pick_seen iteration failed"),
        }
        out
    }

    /// Records albums surfaced in today's daily picks and prunes entries older than
    /// `prune_before_unix` so the repeat-suppression window stays bounded.
    pub fn record_daily_picks(
        &self,
        album_ids: &[String],
        at_unix: i64,
        prune_before_unix: i64,
    ) -> Result<()> {
        self.record_publication(None, album_ids, at_unix, prune_before_unix)
    }

    fn record_publication(
        &self,
        revision: Option<&str>,
        album_ids: &[String],
        at_unix: i64,
        prune_before_unix: i64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        if let Some(revision) = revision
            && tx.execute(
                "INSERT INTO daily_pick_publications VALUES (?1, ?2)
                 ON CONFLICT(revision) DO NOTHING",
                params![revision, at_unix],
            )? == 0
        {
            return Ok(());
        }
        for id in album_ids
            .iter()
            .map(|id| id.trim())
            .filter(|id| !id.is_empty())
        {
            tx.execute(
                "INSERT INTO daily_pick_seen (album_id, presented_at) VALUES (?1, ?2)
                 ON CONFLICT(album_id) DO UPDATE SET presented_at = MAX(presented_at, excluded.presented_at)",
                params![id, at_unix],
            )?;
        }
        tx.execute(
            "DELETE FROM daily_pick_seen WHERE presented_at < ?1",
            [prune_before_unix],
        )?;
        tx.execute(
            "DELETE FROM daily_pick_publications WHERE presented_at < ?1",
            [prune_before_unix],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Lowercased artist -> most recent `played_at` unix timestamp since `since_unix`.
    pub fn recent_played_artists(&self, since_unix: i64) -> Result<HashMap<String, i64>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT LOWER(artist), MAX(played_at)
             FROM play_events
             WHERE played_at >= ?1 AND artist != ''
             GROUP BY LOWER(artist)",
        )?;
        let rows = stmt.query_map(params![since_unix], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (artist, ts) = row?;
            out.insert(artist, ts);
        }
        Ok(out)
    }

    /// Per-track completion and skip counts since `since_unix` for Radio/Autoplay ranking.
    pub fn track_feedback_since(&self, since_unix: i64) -> Result<HashMap<String, TrackFeedback>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT track_id,
                    SUM(CASE WHEN outcome = 'completed' THEN 1 ELSE 0 END) AS completions,
                    SUM(CASE WHEN outcome = 'skipped' THEN 1 ELSE 0 END) AS skips,
                    MAX(CASE WHEN outcome = 'completed' THEN played_at ELSE 0 END) AS last_played,
                    MAX(CASE WHEN outcome = 'skipped' THEN played_at ELSE 0 END) AS last_skipped
             FROM play_events
             WHERE played_at >= ?1
             GROUP BY track_id",
        )?;
        let rows = stmt.query_map(params![since_unix], |r| {
            Ok((
                r.get::<_, String>(0)?,
                TrackFeedback {
                    completions: r.get(1)?,
                    skips: r.get(2)?,
                    last_played_at: r.get(3)?,
                    last_skipped_at: r.get(4)?,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, fb) = row?;
            out.insert(id, fb);
        }
        Ok(out)
    }

    /// Most recent `played_at` unix timestamp per track/ISRC/Qobuz ID since `since_unix`
    /// (used by freshness-aware "Fewer Repeats" shuffle).
    pub fn recent_play_recency(&self, since_unix: i64) -> Result<RecentPlayRecency> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT track_id, isrc, COALESCE(qobuz_track_id, 0), MAX(played_at)
             FROM play_events
             WHERE played_at >= ?1
             GROUP BY track_id, isrc, COALESCE(qobuz_track_id, 0)",
        )?;
        let rows = stmt.query_map(params![since_unix], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = RecentPlayRecency::default();
        for row in rows {
            let (tid, isrc, qid, ts) = row?;
            if !tid.is_empty() {
                out.track_last_played
                    .entry(tid)
                    .and_modify(|e| *e = (*e).max(ts))
                    .or_insert(ts);
            }
            let norm_isrc = normalize_isrc(&isrc);
            if !norm_isrc.is_empty() {
                out.isrc_last_played
                    .entry(norm_isrc)
                    .and_modify(|e| *e = (*e).max(ts))
                    .or_insert(ts);
            }
            if qid > 0 {
                out.qobuz_last_played
                    .entry(qid)
                    .and_modify(|e| *e = (*e).max(ts))
                    .or_insert(ts);
            }
        }
        Ok(out)
    }
}

fn album_from_play(id: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<Album> {
    use crate::library::types::{
        SOURCE_LOCAL, SOURCE_QOBUZ, SOURCE_TYPE_LOCAL, SOURCE_TYPE_REMOTE,
    };

    let title: String = row.get(1)?;
    let artist: String = row.get(2)?;
    let album_artist: String = row.get(3)?;
    let remote_id = id.strip_prefix("qobuz:");
    let (provider, source_type) = if remote_id.is_some() {
        (SOURCE_QOBUZ, SOURCE_TYPE_REMOTE)
    } else {
        (SOURCE_LOCAL, SOURCE_TYPE_LOCAL)
    };
    Ok(Album {
        id: id.into(),
        source: provider.into(),
        source_type: source_type.into(),
        provider: provider.into(),
        external_id: remote_id.unwrap_or_default().into(),
        title: non_empty_or(title.trim(), "Unknown album"),
        artist: [artist.trim(), album_artist.trim()]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or("Unknown artist")
            .into(),
        artwork_url: row.get(4)?,
        available: remote_id.is_some(),
        ..Default::default()
    })
}

fn non_empty_or(primary: &str, fallback: &str) -> String {
    if !primary.trim().is_empty() {
        primary.to_string()
    } else {
        fallback.to_string()
    }
}

impl crate::library::Catalog {
    /// Even unavailable remote versions can supply metadata to grouped queries.
    /// Fail closed rather than using an account's catalog after losing authorization.
    pub(crate) fn clean_local_home_inputs(&self) -> Result<bool> {
        let inner = self.store.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        Ok(conn.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM albums WHERE source_type = 'remote')
                AND NOT EXISTS(SELECT 1 FROM albums WHERE provider = 'qobuz')
                AND NOT EXISTS(SELECT 1 FROM tracks WHERE provider = 'qobuz')",
            [],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn record_pick_publication(
        &self,
        revision: &str,
        album_ids: &[String],
        at_unix: i64,
        prune_before_unix: i64,
    ) -> Result<()> {
        self.store
            .record_publication(Some(revision), album_ids, at_unix, prune_before_unix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::types::{SOURCE_LOCAL, SOURCE_TYPE_LOCAL};

    fn mk_track(id: &str, album_id: &str, title: &str, artist: &str, album: &str) -> Track {
        Track {
            id: id.into(),
            album_id: album_id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            duration_sec: 180,
            available: true,
            ..Default::default()
        }
    }

    fn mk_album(id: &str, title: &str, artist: &str) -> Album {
        Album {
            id: id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: title.into(),
            artist: artist.into(),
            available: true,
            ..Default::default()
        }
    }

    fn seed(store: &LibraryStore, albums: &[Album], tracks: &[Track]) {
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, albums, tracks, true)
            .unwrap();
    }

    fn event_at(
        track: &Track,
        outcome: PlayOutcome,
        context: PlayContext,
        played_at: DateTime<Utc>,
    ) -> PlayEventRecord {
        PlayEventRecord {
            track: track.clone(),
            zone_id: String::new(),
            source_context: context,
            started_at: played_at - chrono::Duration::seconds(180),
            played_at,
            listened_sec: 180,
            duration_sec: 0,
            outcome,
        }
    }

    fn at_now_minus(secs: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(Utc::now().timestamp() - secs, 0).unwrap()
    }

    #[test]
    fn outcome_and_context_parse_round_trip() {
        for outcome in [
            PlayOutcome::Completed,
            PlayOutcome::Skipped,
            PlayOutcome::Partial,
        ] {
            assert_eq!(PlayOutcome::parse(outcome.as_str()), Some(outcome));
        }
        assert_eq!(
            PlayOutcome::parse(" COMPLETED "),
            Some(PlayOutcome::Completed)
        );
        assert_eq!(PlayOutcome::parse("nonsense"), None);

        for ctx in [
            PlayContext::Manual,
            PlayContext::Album,
            PlayContext::Playlist,
            PlayContext::Radio,
            PlayContext::Autoplay,
            PlayContext::Shuffle,
        ] {
            assert_eq!(PlayContext::parse(ctx.as_str()), Some(ctx));
        }
        assert_eq!(PlayContext::parse(""), None);
    }

    #[test]
    fn completed_play_increments_counters_skip_and_partial_do_not() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        seed(&store, &[alb], std::slice::from_ref(&tr));

        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Completed,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        let got = store.get_track("local:t1").unwrap().unwrap();
        assert_eq!(got.play_count, 1);
        assert!(got.last_played_at.is_some());

        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Skipped,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Partial,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        let got = store.get_track("local:t1").unwrap().unwrap();
        assert_eq!(got.play_count, 1, "only completed plays bump play_count");

        let (items, total) = store.play_history(0, 0, None, None).unwrap();
        assert_eq!(total, 3);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].outcome, PlayOutcome::Partial);
        assert_eq!(items[1].outcome, PlayOutcome::Skipped);
        assert_eq!(items[2].outcome, PlayOutcome::Completed);
    }

    #[test]
    fn empty_track_id_is_ignored() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut tr = mk_track("", "local:a1", "So What", "Miles Davis", "Kind of Blue");
        tr.id = "   ".into();
        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Completed,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        let (items, total) = store.play_history(10, 0, None, None).unwrap();
        assert_eq!(total, 0);
        assert!(items.is_empty());
    }

    #[test]
    fn play_event_snapshots_metadata_from_library_rows() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        alb.artwork_url = "/media/art/0123456789abcdef".into();
        let mut tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        tr.isrc = "USBN15900001".into();
        tr.qobuz_track_id = 777;
        tr.duration_sec = 545;
        seed(&store, &[alb], std::slice::from_ref(&tr));

        // Sparse event track: everything falls back to the library row.
        let sparse = Track {
            id: "local:t1".into(),
            ..Default::default()
        };
        store
            .record_play_event(&event_at(
                &sparse,
                PlayOutcome::Completed,
                PlayContext::Album,
                Utc::now(),
            ))
            .unwrap();

        let (items, _) = store.play_history(10, 0, None, None).unwrap();
        assert_eq!(items.len(), 1);
        let e = &items[0];
        assert_eq!(e.title, "So What");
        assert_eq!(e.artist, "Miles Davis");
        assert_eq!(e.album, "Kind of Blue");
        assert_eq!(e.album_id, "local:a1");
        assert_eq!(e.isrc, "USBN15900001");
        assert_eq!(e.qobuz_track_id, Some(777));
        assert_eq!(e.artwork_url, "/media/art/0123456789abcdef");
        assert_eq!(e.duration_sec, 545);
        assert_eq!(e.source_context, PlayContext::Album);
    }

    #[test]
    fn play_event_clamps_negative_listened_and_backdated_played_at() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        seed(&store, &[alb], std::slice::from_ref(&tr));

        let played = Utc::now();
        let started = played - chrono::Duration::seconds(60);
        store
            .record_play_event(&PlayEventRecord {
                track: tr.clone(),
                zone_id: String::new(),
                source_context: PlayContext::Manual,
                started_at: started,
                played_at: started - chrono::Duration::seconds(120),
                listened_sec: -5,
                duration_sec: 0,
                outcome: PlayOutcome::Completed,
            })
            .unwrap();

        let (items, _) = store.play_history(10, 0, None, None).unwrap();
        assert_eq!(items[0].listened_sec, 0);
        assert_eq!(items[0].played_at, items[0].started_at);
    }

    #[test]
    fn record_play_helper_logs_completed_manual_play() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let mut tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        tr.duration_sec = 200;
        seed(&store, &[alb], std::slice::from_ref(&tr));

        store.record_play(&tr).unwrap();
        assert_eq!(store.get_track("local:t1").unwrap().unwrap().play_count, 1);

        let (items, _) = store.play_history(10, 0, None, None).unwrap();
        assert_eq!(items[0].outcome, PlayOutcome::Completed);
        assert_eq!(items[0].source_context, PlayContext::Manual);
        assert_eq!(items[0].listened_sec, 200);
    }

    #[test]
    fn play_history_orders_filters_and_pages() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        seed(&store, &[alb], std::slice::from_ref(&tr));

        let mut ev_old = event_at(
            &tr,
            PlayOutcome::Completed,
            PlayContext::Manual,
            at_now_minus(300),
        );
        ev_old.zone_id = "kitchen".into();
        let mut ev_mid = event_at(
            &tr,
            PlayOutcome::Skipped,
            PlayContext::Manual,
            at_now_minus(200),
        );
        ev_mid.zone_id = "bedroom".into();
        let ev_new = event_at(
            &tr,
            PlayOutcome::Completed,
            PlayContext::Manual,
            at_now_minus(100),
        );
        for ev in [&ev_old, &ev_mid, &ev_new] {
            store.record_play_event(ev).unwrap();
        }

        // Newest first, default limit.
        let (items, total) = store.play_history(10, 0, None, None).unwrap();
        assert_eq!(total, 3);
        assert_eq!(items[0].outcome, PlayOutcome::Completed);
        assert_eq!(items[0].zone_id, "");
        assert_eq!(items[2].zone_id, "kitchen");

        // Outcome and zone filters.
        let (items, total) = store
            .play_history(10, 0, Some(PlayOutcome::Skipped), None)
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(items[0].zone_id, "bedroom");

        let (items, total) = store.play_history(10, 0, None, Some("kitchen")).unwrap();
        assert_eq!(total, 1);
        assert_eq!(items[0].outcome, PlayOutcome::Completed);

        // Blank zone filter is treated as "no filter".
        let (_, total) = store.play_history(10, 0, None, Some("   ")).unwrap();
        assert_eq!(total, 3);

        // Paging.
        let (items, total) = store.play_history(1, 1, None, None).unwrap();
        assert_eq!(total, 3);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].zone_id, "bedroom");
    }

    #[test]
    fn heavy_rotation_downweights_autoplay_and_excludes_skips() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb1 = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let alb2 = mk_album("local:a2", "Bitches Brew", "Miles Davis");
        let t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        let t2 = mk_track(
            "local:t2",
            "local:a2",
            "Phony Puppy",
            "Miles Davis",
            "Bitches Brew",
        );
        seed(&store, &[alb1, alb2], &[t1.clone(), t2.clone()]);

        store
            .record_play_event(&event_at(
                &t1,
                PlayOutcome::Completed,
                PlayContext::Manual,
                at_now_minus(3600),
            ))
            .unwrap();
        store
            .record_play_event(&event_at(
                &t1,
                PlayOutcome::Completed,
                PlayContext::Manual,
                at_now_minus(7200),
            ))
            .unwrap();
        store
            .record_play_event(&event_at(
                &t2,
                PlayOutcome::Completed,
                PlayContext::Autoplay,
                at_now_minus(3600),
            ))
            .unwrap();
        store
            .record_play_event(&event_at(
                &t2,
                PlayOutcome::Skipped,
                PlayContext::Manual,
                at_now_minus(1800),
            ))
            .unwrap();

        let hr = store.heavy_rotation(30, 10).unwrap();
        assert_eq!(hr.len(), 2);
        assert_eq!(hr[0].album.id, "local:a1");
        assert_eq!(hr[0].recent_plays, 2);
        assert_eq!(hr[1].album.id, "local:a2");
        assert_eq!(hr[1].recent_plays, 1);

        // Limit is honored.
        assert_eq!(store.heavy_rotation(30, 1).unwrap().len(), 1);

        // Unavailable albums drop out.
        store
            .replace_provider(
                SOURCE_LOCAL,
                SOURCE_TYPE_LOCAL,
                &[mk_album("local:a1", "Kind of Blue", "Miles Davis")],
                &[t1],
                true,
            )
            .unwrap();
        let hr = store.heavy_rotation(30, 10).unwrap();
        assert_eq!(hr.len(), 1);
        assert_eq!(hr[0].album.id, "local:a1");
    }

    #[test]
    fn heavy_rotation_respects_day_window() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        seed(&store, &[alb], std::slice::from_ref(&tr));

        let old = at_now_minus(200 * 86_400);
        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Completed,
                PlayContext::Manual,
                old,
            ))
            .unwrap();

        assert!(store.heavy_rotation(90, 10).unwrap().is_empty());
        assert_eq!(store.heavy_rotation(300, 10).unwrap().len(), 1);
        // days <= 0 falls back to the 90-day default.
        assert!(store.heavy_rotation(0, 10).unwrap().is_empty());
    }

    #[test]
    fn listening_stats_aggregate_and_window() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        seed(&store, &[alb], std::slice::from_ref(&tr));

        let md = tr.clone();
        for _ in 0..3 {
            store
                .record_play_event(&event_at(
                    &md,
                    PlayOutcome::Completed,
                    PlayContext::Manual,
                    Utc::now(),
                ))
                .unwrap();
        }
        store
            .record_play_event(&event_at(
                &md,
                PlayOutcome::Skipped,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        let mut mingus = tr.clone();
        mingus.artist = "Charles Mingus".into();
        store
            .record_play_event(&event_at(
                &mingus,
                PlayOutcome::Completed,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        let mut old = tr.clone();
        old.artist = "Old Artist".into();
        store
            .record_play_event(&event_at(
                &old,
                PlayOutcome::Completed,
                PlayContext::Manual,
                at_now_minus(200 * 86_400),
            ))
            .unwrap();

        let stats = store.listening_stats(90, 10).unwrap();
        assert_eq!(stats.total_plays, 4);
        assert_eq!(stats.total_skips, 1);
        assert_eq!(stats.total_listened_sec, 4 * 180 + 180);
        assert_eq!(stats.top_artists.len(), 2);
        assert_eq!(stats.top_artists[0].artist, "Miles Davis");
        assert_eq!(stats.top_artists[0].plays, 3);
        assert_eq!(stats.top_artists[1].artist, "Charles Mingus");
        assert!(!stats.top_artists.iter().any(|a| a.artist == "Old Artist"));

        // days <= 0 falls back to 90.
        assert_eq!(store.listening_stats(0, 0).unwrap().total_plays, 4);
    }

    #[test]
    fn cooldowns_and_recency_window_by_since() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let mut tr = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        tr.isrc = "USBN15900001".into();
        tr.mb_recording_id = "rec-1".into();
        tr.qobuz_track_id = 777;
        seed(&store, &[alb], std::slice::from_ref(&tr));

        let now = Utc::now().timestamp();
        let recent = at_now_minus(60);
        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Completed,
                PlayContext::Manual,
                recent,
            ))
            .unwrap();
        let old = at_now_minus(2 * 86_400);
        store
            .record_play_event(&event_at(
                &tr,
                PlayOutcome::Skipped,
                PlayContext::Manual,
                old,
            ))
            .unwrap();

        let since = now - 3600;
        let cd = store.recent_cooldowns(since).unwrap();
        assert!(cd.track_ids.contains("local:t1"));
        assert!(cd.isrcs.contains("USBN15900001"));
        assert!(cd.mb_recording_ids.contains("rec-1"));
        assert!(cd.qobuz_track_ids.contains(&777));
        assert_eq!(cd.artists.get("miles davis"), Some(&recent.timestamp()));

        assert!(
            store
                .recent_played_track_ids(since)
                .unwrap()
                .contains("local:t1")
        );
        assert!(
            !store
                .recent_played_track_ids(now + 60)
                .unwrap()
                .contains("local:t1")
        );

        let artists = store.recent_played_artists(since).unwrap();
        assert_eq!(artists.get("miles davis"), Some(&recent.timestamp()));

        let recency = store.recent_play_recency(since).unwrap();
        assert_eq!(
            recency.track_last_played.get("local:t1"),
            Some(&recent.timestamp())
        );
        assert_eq!(
            recency.isrc_last_played.get("USBN15900001"),
            Some(&recent.timestamp())
        );
        assert_eq!(
            recency.qobuz_last_played.get(&777),
            Some(&recent.timestamp())
        );
    }

    #[test]
    fn track_feedback_counts_outcomes_within_window() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        let t2 = mk_track(
            "local:t2",
            "local:a1",
            "Blue in Green",
            "Miles Davis",
            "Kind of Blue",
        );
        seed(&store, &[alb], &[t1.clone(), t2.clone()]);

        for _ in 0..2 {
            store
                .record_play_event(&event_at(
                    &t1,
                    PlayOutcome::Completed,
                    PlayContext::Manual,
                    Utc::now(),
                ))
                .unwrap();
        }
        store
            .record_play_event(&event_at(
                &t1,
                PlayOutcome::Skipped,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();
        store
            .record_play_event(&event_at(
                &t2,
                PlayOutcome::Partial,
                PlayContext::Manual,
                Utc::now(),
            ))
            .unwrap();

        let fb = store
            .track_feedback_since(Utc::now().timestamp() - 3600)
            .unwrap();
        let f1 = fb.get("local:t1").unwrap();
        assert_eq!((f1.completions, f1.skips), (2, 1));
        assert!(f1.last_played_at > 0 && f1.last_skipped_at > 0);
        let f2 = fb.get("local:t2").unwrap();
        assert_eq!(
            (f2.completions, f2.skips),
            (0, 0),
            "partial plays count as neither"
        );
        assert_eq!(f2.last_played_at, 0);
    }

    #[test]
    fn recency_lookup_takes_max_across_ids_and_normalizes_isrc() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        // Same recording under two provider rows sharing a normalized ISRC.
        let mut local = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        local.isrc = "us-bn1-59-00001".into();
        let mut remote = mk_track(
            "qobuz:t2",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        remote.isrc = "USBN15900001".into();
        remote.qobuz_track_id = 777;
        remote.source = crate::library::types::SOURCE_QOBUZ.into();
        remote.provider = crate::library::types::SOURCE_QOBUZ.into();
        remote.source_type = crate::library::types::SOURCE_TYPE_REMOTE.into();
        seed(&store, &[alb], &[local.clone()]);

        let old_play = at_now_minus(7200);
        let new_play = at_now_minus(60);
        store
            .record_play_event(&event_at(
                &local,
                PlayOutcome::Completed,
                PlayContext::Manual,
                old_play,
            ))
            .unwrap();
        store
            .record_play_event(&event_at(
                &remote,
                PlayOutcome::Completed,
                PlayContext::Manual,
                new_play,
            ))
            .unwrap();

        let recency = store
            .recent_play_recency(Utc::now().timestamp() - 3600)
            .unwrap();
        let probe = Track {
            id: "unknown:id".into(),
            isrc: "us-bn1-59-00001".into(),
            ..Default::default()
        };
        // ISRC links the two provider rows; the newer play wins.
        assert_eq!(recency.last_played_at(&probe), Some(new_play.timestamp()));
        assert_eq!(
            recency.isrc_last_played.get("USBN15900001"),
            Some(&new_play.timestamp())
        );

        // Unknown track with no identifiers has no recency.
        let none = Track {
            id: "unknown:id".into(),
            isrc: "short".into(),
            ..Default::default()
        };
        assert_eq!(recency.last_played_at(&none), None);
    }

    #[test]
    fn recency_and_cooldown_struct_lookups() {
        let recency = RecentPlayRecency {
            track_last_played: [("t1".to_string(), 5i64)].into(),
            isrc_last_played: [("USBN15900001".to_string(), 9i64)].into(),
            qobuz_last_played: [(777i64, 3i64)].into(),
        };
        // Max across track id and ISRC.
        let t = Track {
            id: "t1".into(),
            isrc: "us-bn1-59-00001".into(),
            ..Default::default()
        };
        assert_eq!(recency.last_played_at(&t), Some(9));
        // Invalid ISRCs are ignored, so only the track id matches.
        let t_bad_isrc = Track {
            id: "t1".into(),
            isrc: "nope".into(),
            ..Default::default()
        };
        assert_eq!(recency.last_played_at(&t_bad_isrc), Some(5));
        // Qobuz id match and zero-id guard.
        let t_q = Track {
            id: "other".into(),
            qobuz_track_id: 777,
            ..Default::default()
        };
        assert_eq!(recency.last_played_at(&t_q), Some(3));
        let t_zero = Track {
            id: "other".into(),
            qobuz_track_id: 0,
            ..Default::default()
        };
        assert_eq!(recency.last_played_at(&t_zero), None);
        assert_eq!(
            RecentPlayRecency::default().last_played_at(&Track::default()),
            None
        );

        let cd = RecentCooldowns {
            track_ids: ["t1".into()].into(),
            isrcs: ["USBN15900001".into()].into(),
            mb_recording_ids: ["rec-1".into()].into(),
            qobuz_track_ids: [777].into(),
            artists: [("miles davis".to_string(), 5i64)].into(),
        };
        assert!(cd.contains_track(&Track {
            id: "t1".into(),
            ..Default::default()
        }));
        assert!(cd.contains_track(&Track {
            id: "x".into(),
            isrc: "USBN15900001".into(),
            ..Default::default()
        }));
        assert!(cd.contains_track(&Track {
            id: "x".into(),
            mb_recording_id: "rec-1".into(),
            ..Default::default()
        }));
        assert!(cd.contains_track(&Track {
            id: "x".into(),
            qobuz_track_id: 777,
            ..Default::default()
        }));
        assert!(!cd.contains_track(&Track {
            id: "x".into(),
            qobuz_track_id: 0,
            ..Default::default()
        }));
        assert!(!cd.contains_track(&Track::default()));
        assert_eq!(cd.artists.get("miles davis"), Some(&5));
    }
}

#[cfg(test)]
mod daily_publication_tests {
    use crate::library::Catalog;

    #[test]
    fn publication_marker_deduplicates_retries_not_replacements() {
        let catalog = Catalog::new_in_memory(vec![]);
        let ids = ["local:a".to_string()];
        catalog
            .record_pick_publication("first", &ids, 10, 0)
            .unwrap();
        catalog
            .record_pick_publication("first", &ids, 20, 0)
            .unwrap();
        assert_eq!(catalog.recent_picks(0, 30), [(ids[0].clone(), 10)]);
        catalog
            .record_pick_publication("second", &ids, 25, 0)
            .unwrap();
        assert_eq!(catalog.recent_picks(0, 30), [(ids[0].clone(), 25)]);
    }

    #[test]
    fn older_replay_does_not_roll_back_presentation() {
        let catalog = Catalog::new_in_memory(vec![]);
        let ids = ["local:a".to_string()];
        catalog.record_daily_picks(&ids, 20, 0).unwrap();
        catalog.record_daily_picks(&ids, 10, 0).unwrap();
        assert_eq!(catalog.recent_picks(0, 30), [(ids[0].clone(), 20)]);
    }
}
