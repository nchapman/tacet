use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::query::normalize_search_text;
use super::{LibraryStore, TRACK_SELECT_COLS, row_to_track, unix_to_dt};
use crate::library::types::{
    LibraryError, Result, SOURCE_LOCAL, SOURCE_QOBUZ, SOURCE_TYPE_LOCAL, SOURCE_TYPE_REMOTE, Track,
};

pub const MAX_PLAYLIST_NAME_LEN: usize = 160;
pub const MAX_PLAYLIST_DESC_LEN: usize = 2000;
pub const MAX_PLAYLIST_ITEMS: usize = 2000;

fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 8];
    rand::fill(&mut bytes);
    format!("{prefix}:{}", hex::encode(bytes))
}

#[derive(Debug, Clone)]
pub struct SyncedRemotePlaylistItem {
    pub external_item_id: String,
    pub track: Track,
}

#[derive(Debug, Clone)]
pub struct SyncedRemotePlaylist {
    pub external_id: String,
    pub name: String,
    pub description: String,
    pub artwork_url: String,
    pub is_read_only: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub items: Vec<SyncedRemotePlaylistItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistTrackInput {
    pub track_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub album_id: String,
    #[serde(default)]
    pub duration_sec: i32,
    #[serde(default)]
    pub artwork_url: String,
    #[serde(default)]
    pub isrc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub source: String,
    /// Numeric Qobuz playlist id when the row mirrors a Qobuz playlist
    /// (synced rows or imported public playlists); empty otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub external_id: String,
    pub is_read_only: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artwork_url: String,
    #[serde(default)]
    pub mosaic_artwork_urls: Vec<String>,
    pub track_count: i32,
    pub duration_sec: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_played_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistItem {
    pub id: String,
    pub position: i32,
    pub track_id: String,
    pub added_at: DateTime<Utc>,
    pub available: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_synced: bool,
    pub track: Track,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistDetail {
    #[serde(flatten)]
    pub summary: PlaylistSummary,
    pub items: Vec<PlaylistItem>,
}

struct RawPlaylistRow {
    id: String,
    source: String,
    external_id: String,
    is_read_only: bool,
    name: String,
    description: String,
    artwork_url: String,
    created_at: i64,
    updated_at: i64,
    last_played_at: Option<i64>,
}

struct RawItemRow {
    id: String,
    position: i32,
    track_id: String,
    external_item_id: String,
    added_at: i64,
    title: String,
    artist: String,
    album: String,
    album_id: String,
    duration_sec: i32,
    artwork_url: String,
    isrc: String,
}

pub fn validate_playlist_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LibraryError::InvalidArgument(
            "playlist name is required".into(),
        ));
    }
    if trimmed.chars().count() > MAX_PLAYLIST_NAME_LEN {
        return Err(LibraryError::InvalidArgument(format!(
            "playlist name exceeds {MAX_PLAYLIST_NAME_LEN} characters"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_playlist_description(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_PLAYLIST_DESC_LEN {
        return Err(LibraryError::InvalidArgument(format!(
            "playlist description exceeds {MAX_PLAYLIST_DESC_LEN} characters"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_name(raw: &str) -> Result<String> {
    validate_playlist_name(raw)
}

fn validate_description(raw: &str) -> Result<String> {
    validate_playlist_description(raw)
}

fn fetch_raw_playlist(conn: &Connection, id: &str) -> Result<Option<RawPlaylistRow>> {
    let row = conn
        .query_row(
            "SELECT id, source, external_id, is_read_only, name, description, artwork_url,
                    created_at, updated_at, last_played_at
             FROM playlists
             WHERE id = ?1",
            params![id],
            |r| {
                Ok(RawPlaylistRow {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    external_id: r.get(2)?,
                    is_read_only: r.get::<_, i64>(3)? != 0,
                    name: r.get(4)?,
                    description: r.get(5)?,
                    artwork_url: r.get(6)?,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                    last_played_at: r.get(9)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

fn fetch_raw_items(conn: &Connection, playlist_id: &str) -> Result<Vec<RawItemRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, position, track_id, external_item_id, added_at, title, artist, album, album_id,
                duration_sec, artwork_url, isrc
         FROM playlist_items
         WHERE playlist_id = ?1
         ORDER BY position ASC, added_at ASC",
    )?;
    let rows = stmt.query_map(params![playlist_id], |r| {
        Ok(RawItemRow {
            id: r.get(0)?,
            position: r.get(1)?,
            track_id: r.get(2)?,
            external_item_id: r.get(3)?,
            added_at: r.get(4)?,
            title: r.get(5)?,
            artist: r.get(6)?,
            album: r.get(7)?,
            album_id: r.get(8)?,
            duration_sec: r.get(9)?,
            artwork_url: r.get(10)?,
            isrc: r.get(11)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn fetch_tracks_map(conn: &Connection, track_ids: &[String]) -> Result<HashMap<String, Track>> {
    let mut map = HashMap::new();
    if track_ids.is_empty() {
        return Ok(map);
    }
    let unique: Vec<&str> = {
        let mut seen = HashSet::new();
        track_ids
            .iter()
            .map(String::as_str)
            .filter(|id| !id.is_empty() && seen.insert(*id))
            .collect()
    };
    if unique.is_empty() {
        return Ok(map);
    }
    // Query in chunks well under SQLite's bind variable limit.
    for chunk in unique.chunks(250) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT {TRACK_SELECT_COLS} FROM tracks WHERE id IN ({placeholders}) AND available = 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), row_to_track)?;
        for r in rows {
            let tr = r?;
            map.insert(tr.id.clone(), tr);
        }
    }
    Ok(map)
}

fn build_snapshot_track(raw: &RawItemRow) -> (Track, bool) {
    let (source, source_type, provider, external_id, qobuz_track_id, available) =
        if let Some(ext) = raw.track_id.strip_prefix("qobuz:") {
            let parsed = ext.parse::<i64>().ok().filter(|&n| n > 0);
            (
                SOURCE_QOBUZ.to_string(),
                SOURCE_TYPE_REMOTE.to_string(),
                SOURCE_QOBUZ.to_string(),
                ext.to_string(),
                parsed.unwrap_or(0),
                parsed.is_some(),
            )
        } else {
            (
                SOURCE_LOCAL.to_string(),
                SOURCE_TYPE_LOCAL.to_string(),
                SOURCE_LOCAL.to_string(),
                String::new(),
                0,
                false,
            )
        };

    let is_qobuz = source == SOURCE_QOBUZ;
    let track = Track {
        id: raw.track_id.clone(),
        source,
        source_type,
        provider,
        external_id,
        qobuz_track_id,
        title: if raw.title.is_empty() {
            raw.track_id.clone()
        } else {
            raw.title.clone()
        },
        artist: raw.artist.clone(),
        album: raw.album.clone(),
        album_id: raw.album_id.clone(),
        duration_sec: raw.duration_sec,
        artwork_url: raw.artwork_url.clone(),
        isrc: raw.isrc.clone(),
        channels: if is_qobuz { 2 } else { 0 },
        mime: if is_qobuz {
            "audio/flac".to_string()
        } else {
            String::new()
        },
        ext: if is_qobuz {
            ".flac".to_string()
        } else {
            String::new()
        },
        available,
        ..Default::default()
    };
    (track, available)
}

fn build_detail(conn: &Connection, pl: RawPlaylistRow) -> Result<PlaylistDetail> {
    let raw_items = fetch_raw_items(conn, &pl.id)?;
    let track_ids: Vec<String> = raw_items.iter().map(|i| i.track_id.clone()).collect();
    let hydrated = fetch_tracks_map(conn, &track_ids)?;

    let mut items = Vec::with_capacity(raw_items.len());
    let mut duration_sec: i32 = 0;
    let mut mosaic: Vec<String> = Vec::new();
    let mut seen_art: HashSet<String> = HashSet::new();

    for raw in raw_items {
        let (track, available) = if let Some(live) = hydrated.get(&raw.track_id) {
            (live.clone(), true)
        } else {
            build_snapshot_track(&raw)
        };
        duration_sec = duration_sec.saturating_add(track.duration_sec.max(0));
        if mosaic.len() < 4
            && !track.artwork_url.is_empty()
            && seen_art.insert(track.artwork_url.clone())
        {
            mosaic.push(track.artwork_url.clone());
        }
        let not_synced = pl.source == SOURCE_QOBUZ && raw.external_item_id.is_empty();
        items.push(PlaylistItem {
            id: raw.id,
            position: raw.position,
            track_id: raw.track_id,
            added_at: unix_to_dt(raw.added_at).unwrap_or_else(Utc::now),
            available,
            not_synced,
            track,
        });
    }

    let summary = PlaylistSummary {
        id: pl.id,
        source: pl.source,
        external_id: pl.external_id,
        is_read_only: pl.is_read_only,
        name: pl.name,
        description: pl.description,
        artwork_url: pl.artwork_url,
        mosaic_artwork_urls: mosaic,
        track_count: items.len() as i32,
        duration_sec,
        created_at: unix_to_dt(pl.created_at).unwrap_or_else(Utc::now),
        updated_at: unix_to_dt(pl.updated_at).unwrap_or_else(Utc::now),
        last_played_at: pl.last_played_at.and_then(unix_to_dt),
    };
    Ok(PlaylistDetail { summary, items })
}

/// Insert playlist items with catalog-resolved snapshot columns, in order.
fn insert_playlist_items(
    tx: &rusqlite::Transaction<'_>,
    playlist_id: &str,
    items: &[PlaylistTrackInput],
) -> Result<()> {
    let now = Utc::now().timestamp();
    for (idx, item) in items.iter().enumerate() {
        let tid = item.track_id.trim();
        let (title, artist, album, album_id, dur, art, isrc) =
            fill_snapshot_from_catalog(tx, item)?;
        let item_id = new_id("pli");
        tx.execute(
            "INSERT INTO playlist_items
                (id, playlist_id, position, track_id, added_at,
                 title, artist, album, album_id, duration_sec, artwork_url, isrc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                item_id,
                playlist_id,
                idx as i32,
                tid,
                now,
                title,
                artist,
                album,
                album_id,
                dur,
                art,
                isrc
            ],
        )?;
    }
    Ok(())
}

fn fill_snapshot_from_catalog(
    conn: &Connection,
    input: &PlaylistTrackInput,
) -> Result<(String, String, String, String, i32, String, String)> {
    let tid = input.track_id.trim();
    if tid.is_empty() {
        return Err(LibraryError::InvalidArgument(
            "trackId must not be empty".into(),
        ));
    }
    let live: Option<(String, String, String, String, i32, String, String)> = conn
        .query_row(
            "SELECT title, artist, album, album_id, duration_sec, artwork_url, isrc
             FROM tracks WHERE id = ?1",
            params![tid],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;

    let pick = |a: &str, b: String| {
        let t = a.trim();
        if !t.is_empty() { t.to_string() } else { b }
    };

    if let Some((t, ar, al, aid, dur, art, isrc)) = live {
        Ok((
            pick(&input.title, t),
            pick(&input.artist, ar),
            pick(&input.album, al),
            pick(&input.album_id, aid),
            if input.duration_sec > 0 {
                input.duration_sec
            } else {
                dur
            },
            pick(&input.artwork_url, art),
            pick(&input.isrc, isrc),
        ))
    } else {
        Ok((
            input.title.trim().to_string(),
            input.artist.trim().to_string(),
            input.album.trim().to_string(),
            input.album_id.trim().to_string(),
            input.duration_sec.max(0),
            input.artwork_url.trim().to_string(),
            input.isrc.trim().to_string(),
        ))
    }
}

fn reindex_positions(conn: &Connection, playlist_id: &str) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position ASC, added_at ASC",
    )?;
    let ids: Vec<String> = stmt
        .query_map(params![playlist_id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (idx, item_id) in ids.iter().enumerate() {
        conn.execute(
            "UPDATE playlist_items SET position = ?1 WHERE id = ?2",
            params![idx as i32, item_id],
        )?;
    }
    Ok(())
}

fn is_numeric_qobuz_ptid(ext: &str) -> bool {
    ext.parse::<i64>().ok().is_some_and(|n| n > 0)
}

/// Demote a remote playlist to local (preserving its local-only items) if it contains any
/// local-only (`external_item_id = ''`) tracks; otherwise delete it outright.
fn demote_or_delete_remote_playlist(tx: &rusqlite::Transaction<'_>, pid: &str) -> Result<bool> {
    let has_local_only: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM playlist_items WHERE playlist_id = ?1 AND external_item_id = '')",
            params![pid],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| v != 0)?;
    if has_local_only {
        let now = Utc::now().timestamp();
        tx.execute(
            "DELETE FROM playlist_items WHERE playlist_id = ?1 AND external_item_id != ''",
            params![pid],
        )?;
        tx.execute(
            "UPDATE playlists
             SET source = ?1, external_id = '', is_read_only = 0, updated_at = ?2
             WHERE id = ?3",
            params![SOURCE_LOCAL, now, pid],
        )?;
        reindex_positions(tx, pid)?;
        Ok(true)
    } else {
        let n = tx.execute("DELETE FROM playlists WHERE id = ?1", params![pid])?;
        Ok(n > 0)
    }
}

/// Replace remote items for `pid` using canonical item IDs (`pli:{pid}:{ext}`), while:
/// 1. Preserving matched `local:...` track IDs/metadata for existing synced items.
/// 2. Preserving local-only (`external_item_id = ''`) items at their interleaved anchors.
#[expect(clippy::too_many_lines)]
fn sync_remote_items_preserving_local(
    tx: &rusqlite::Transaction<'_>,
    pid: &str,
    remote_items: &[SyncedRemotePlaylistItem],
    added_at: i64,
) -> Result<()> {
    let existing = fetch_raw_items(tx, pid)?;
    let mut local_by_ext: HashMap<String, RawItemRow> = HashMap::new();
    let mut anchored_locals: Vec<(Option<String>, RawItemRow)> = Vec::new();
    let mut last_synced_ext: Option<String> = None;

    for row in existing {
        if row.external_item_id.is_empty() {
            anchored_locals.push((last_synced_ext.clone(), row));
        } else {
            let ext = row.external_item_id.clone();
            if row.track_id.starts_with("local:") {
                local_by_ext.insert(ext.clone(), row);
            }
            last_synced_ext = Some(ext);
        }
    }

    tx.execute(
        "DELETE FROM playlist_items WHERE playlist_id = ?1",
        params![pid],
    )?;

    let mut pos: i32 = 0;
    let insert_local = |row: &RawItemRow, p: &mut i32| -> Result<()> {
        tx.execute(
            "INSERT INTO playlist_items
                (id, playlist_id, position, track_id, external_item_id, added_at,
                 title, artist, album, album_id, duration_sec, artwork_url, isrc)
             VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                row.id,
                pid,
                *p,
                row.track_id,
                row.added_at,
                row.title,
                row.artist,
                row.album,
                row.album_id,
                row.duration_sec,
                row.artwork_url,
                row.isrc,
            ],
        )?;
        *p += 1;
        Ok(())
    };

    let mut used = vec![false; anchored_locals.len()];
    // Emit local-only items anchored at the top (before any synced item).
    for (idx, (anchor, row)) in anchored_locals.iter().enumerate() {
        if anchor.is_none() {
            insert_local(row, &mut pos)?;
            used[idx] = true;
        }
    }

    let mut seen_ext_ids: HashSet<&str> = HashSet::with_capacity(remote_items.len());
    for item in remote_items {
        // Deduplicate canonical external_item_id values so a duplicate remote entry never
        // violates playlist_items.id PRIMARY KEY and aborts the sync transaction.
        if !item.external_item_id.is_empty() && !seen_ext_ids.insert(item.external_item_id.as_str())
        {
            continue;
        }
        let item_id = if !item.external_item_id.is_empty() {
            format!("pli:{pid}:{}", item.external_item_id)
        } else {
            new_id("pli")
        };
        if let Some(prev_local) = local_by_ext.get(&item.external_item_id) {
            tx.execute(
                "INSERT INTO playlist_items
                    (id, playlist_id, position, track_id, external_item_id, added_at,
                     title, artist, album, album_id, duration_sec, artwork_url, isrc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    item_id,
                    pid,
                    pos,
                    prev_local.track_id,
                    item.external_item_id,
                    prev_local.added_at,
                    prev_local.title,
                    prev_local.artist,
                    prev_local.album,
                    prev_local.album_id,
                    prev_local.duration_sec,
                    prev_local.artwork_url,
                    prev_local.isrc,
                ],
            )?;
        } else {
            tx.execute(
                "INSERT INTO playlist_items
                    (id, playlist_id, position, track_id, external_item_id, added_at,
                     title, artist, album, album_id, duration_sec, artwork_url, isrc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    item_id,
                    pid,
                    pos,
                    item.track.id,
                    item.external_item_id,
                    added_at,
                    item.track.title,
                    item.track.artist,
                    item.track.album,
                    item.track.album_id,
                    item.track.duration_sec,
                    item.track.artwork_url,
                    item.track.isrc,
                ],
            )?;
        }
        pos += 1;

        for (idx, (anchor, row)) in anchored_locals.iter().enumerate() {
            if !used[idx] && anchor.as_deref() == Some(item.external_item_id.as_str()) {
                insert_local(row, &mut pos)?;
                used[idx] = true;
            }
        }
    }

    // Any local-only items whose anchor was removed remotely stay at the end (never lost).
    for (idx, (_, row)) in anchored_locals.iter().enumerate() {
        if !used[idx] {
            insert_local(row, &mut pos)?;
        }
    }
    Ok(())
}

impl LibraryStore {
    pub fn list_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        playlist_summaries(conn)
    }

    /// Name/description matches against every playlist, ranked by relevance.
    pub fn search_playlists(&self, query: &str, limit: i32) -> Result<Vec<PlaylistSummary>> {
        let q = normalize_search_text(query);
        if q.is_empty() || limit <= 0 {
            return Ok(Vec::new());
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        rank_playlist_matches(conn, &q, limit as usize)
    }

    pub fn get_playlist(&self, id: &str) -> Result<Option<PlaylistDetail>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let Some(pl) = fetch_raw_playlist(conn, id)? else {
            return Ok(None);
        };
        build_detail(conn, pl).map(Some)
    }
}

/// Ranked matches for an already-normalized query, using the same scoring
/// ladder as artist/album/track search: name hits first (exact name boosted),
/// description hits discounted so they never outrank any name hit. Ties keep
/// list order (most recently updated first).
pub(super) fn rank_playlist_matches(
    conn: &Connection,
    q_norm: &str,
    limit: usize,
) -> Result<Vec<PlaylistSummary>> {
    if q_norm.is_empty() {
        return Ok(Vec::new());
    }
    let q_tokens: Vec<&str> = q_norm.split_whitespace().collect();
    let hits = playlist_summaries(conn)?;
    let mut scored: Vec<(i32, PlaylistSummary)> = hits
        .into_iter()
        .filter_map(|p| {
            let name_sc = super::query::score_search_text(&p.name, q_norm, &q_tokens);
            let sc = if name_sc > 0 {
                name_sc
                    + if normalize_search_text(&p.name) == q_norm {
                        40
                    } else {
                        0
                    }
            } else {
                // Mirror the artist/album-metadata discount used for tracks.
                super::query::score_search_text(&p.description, q_norm, &q_tokens) / 4
            };
            (sc > 0).then_some((sc, p))
        })
        .collect();
    scored.sort_by_key(|(sc, _)| std::cmp::Reverse(*sc));
    scored.truncate(limit);
    Ok(scored.into_iter().map(|(_, p)| p).collect())
}

/// All playlist rows as summaries (item counts, durations, mosaic artwork).
pub(super) fn playlist_summaries(conn: &Connection) -> Result<Vec<PlaylistSummary>> {
    let mut stmt = conn.prepare(
        "SELECT id, source, external_id, is_read_only, name, description, artwork_url,
                created_at, updated_at, last_played_at
         FROM playlists
         ORDER BY updated_at DESC, name COLLATE NOCASE ASC",
    )?;
    let raw_playlists: Vec<RawPlaylistRow> = stmt
        .query_map([], |r| {
            Ok(RawPlaylistRow {
                id: r.get(0)?,
                source: r.get(1)?,
                external_id: r.get(2)?,
                is_read_only: r.get::<_, i64>(3)? != 0,
                name: r.get(4)?,
                description: r.get(5)?,
                artwork_url: r.get(6)?,
                created_at: r.get(7)?,
                updated_at: r.get(8)?,
                last_played_at: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);

    if raw_playlists.is_empty() {
        return Ok(Vec::new());
    }

    // Single query for item stats + artwork URLs across all playlists.
    let mut stats: HashMap<String, (i32, i32, Vec<String>, HashSet<String>)> = HashMap::new();
    let mut item_stmt = conn.prepare(
        "SELECT pi.playlist_id,
                    COALESCE(NULLIF(t.duration_sec, 0), pi.duration_sec),
                    COALESCE(NULLIF(t.artwork_url, ''), pi.artwork_url)
             FROM playlist_items pi
             LEFT JOIN tracks t ON t.id = pi.track_id AND t.available = 1
             ORDER BY pi.playlist_id, pi.position ASC, pi.added_at ASC",
    )?;
    let item_rows = item_stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i32>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for r in item_rows {
        let (pid, dur, art) = r?;
        let entry = stats
            .entry(pid)
            .or_insert_with(|| (0, 0, Vec::new(), HashSet::new()));
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(dur.max(0));
        if entry.2.len() < 4 && !art.is_empty() && entry.3.insert(art.clone()) {
            entry.2.push(art);
        }
    }
    drop(item_stmt);

    let mut out = Vec::with_capacity(raw_playlists.len());
    for pl in raw_playlists {
        let (track_count, duration_sec, mosaic_artwork_urls) = stats
            .remove(&pl.id)
            .map(|(c, d, m, _)| (c, d, m))
            .unwrap_or_default();
        out.push(PlaylistSummary {
            id: pl.id,
            source: pl.source,
            external_id: pl.external_id,
            is_read_only: pl.is_read_only,
            name: pl.name,
            description: pl.description,
            artwork_url: pl.artwork_url,
            mosaic_artwork_urls,
            track_count,
            duration_sec,
            created_at: unix_to_dt(pl.created_at).unwrap_or_else(Utc::now),
            updated_at: unix_to_dt(pl.updated_at).unwrap_or_else(Utc::now),
            last_played_at: pl.last_played_at.and_then(unix_to_dt),
        });
    }
    Ok(out)
}

impl LibraryStore {
    pub fn create_playlist(
        &self,
        name: &str,
        description: &str,
        items: &[PlaylistTrackInput],
    ) -> Result<PlaylistDetail> {
        let name = validate_name(name)?;
        let description = validate_description(description)?;
        if items.len() > MAX_PLAYLIST_ITEMS {
            return Err(LibraryError::InvalidArgument(format!(
                "playlist exceeds maximum of {MAX_PLAYLIST_ITEMS} items"
            )));
        }

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        let id = new_id(SOURCE_LOCAL);

        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO playlists (id, source, name, description, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id, SOURCE_LOCAL, name, description, now],
        )?;
        insert_playlist_items(&tx, &id, items)?;
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, &id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    /// Save a public Qobuz playlist into the library as an editable local
    /// playlist. Idempotent: re-importing the same Qobuz id returns the
    /// existing playlist untouched.
    pub fn import_remote_playlist(
        &self,
        external_id: &str,
        name: &str,
        description: &str,
        artwork_url: &str,
        items: &[PlaylistTrackInput],
    ) -> Result<PlaylistDetail> {
        let external_id = external_id.trim().to_string();
        if external_id.is_empty() || !external_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(LibraryError::InvalidArgument(
                "external_id must be a numeric Qobuz playlist id".into(),
            ));
        }
        let name = validate_name(name)?;
        let description = validate_description(description)?;
        if items.len() > MAX_PLAYLIST_ITEMS {
            return Err(LibraryError::InvalidArgument(format!(
                "playlist exceeds maximum of {MAX_PLAYLIST_ITEMS} items"
            )));
        }

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;

        // Match any synced (source='qobuz') or previously imported
        // (source='local') copy so re-imports never duplicate rows.
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM playlists WHERE external_id = ?1 AND source IN (?2, ?3)",
                params![external_id, SOURCE_LOCAL, SOURCE_QOBUZ],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            let pl = fetch_raw_playlist(conn, &id)?.ok_or(LibraryError::NotFound)?;
            return build_detail(conn, pl);
        }

        let now = Utc::now().timestamp();
        let id = new_id(SOURCE_LOCAL);
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO playlists (id, source, external_id, name, description, artwork_url, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![id, SOURCE_LOCAL, external_id, name, description, artwork_url.trim(), now],
        )?;
        insert_playlist_items(&tx, &id, items)?;
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, &id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    pub fn update_playlist(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, id)? else {
            return Err(LibraryError::NotFound);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }

        let new_name = match name {
            Some(n) => validate_name(n)?,
            None => existing.name,
        };
        let new_desc = match description {
            Some(d) => validate_description(d)?,
            None => existing.description,
        };
        let now = Utc::now().timestamp();

        conn.execute(
            "UPDATE playlists SET name = ?1, description = ?2, updated_at = ?3 WHERE id = ?4",
            params![new_name, new_desc, now, id],
        )?;

        let pl = fetch_raw_playlist(conn, id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    pub fn delete_playlist(&self, id: &str) -> Result<bool> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, id)? else {
            return Ok(false);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }
        let n = conn.execute("DELETE FROM playlists WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    pub fn add_playlist_items(
        &self,
        playlist_id: &str,
        items: &[PlaylistTrackInput],
        allow_duplicates: bool,
    ) -> Result<(PlaylistDetail, usize)> {
        if items.is_empty() {
            return Err(LibraryError::InvalidArgument(
                "tracks must not be empty".into(),
            ));
        }

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }

        let tx = conn.transaction()?;
        let current_count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM playlist_items WHERE playlist_id = ?1",
            params![playlist_id],
            |r| r.get(0),
        )?;
        let max_pos: i32 = tx.query_row(
            "SELECT COALESCE(MAX(position), -1) FROM playlist_items WHERE playlist_id = ?1",
            params![playlist_id],
            |r| r.get(0),
        )?;

        let mut existing_ids: HashSet<String> = if !allow_duplicates {
            let mut stmt =
                tx.prepare("SELECT track_id FROM playlist_items WHERE playlist_id = ?1")?;
            let rows = stmt.query_map(params![playlist_id], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        } else {
            HashSet::new()
        };

        let now = Utc::now().timestamp();
        let mut next_pos = max_pos + 1;
        let mut added: usize = 0;

        for item in items {
            let tid = item.track_id.trim();
            if tid.is_empty() {
                return Err(LibraryError::InvalidArgument(
                    "trackId must not be empty".into(),
                ));
            }
            if !allow_duplicates && !existing_ids.insert(tid.to_string()) {
                continue;
            }
            if (current_count as usize + added) >= MAX_PLAYLIST_ITEMS {
                return Err(LibraryError::InvalidArgument(format!(
                    "playlist exceeds maximum of {MAX_PLAYLIST_ITEMS} items"
                )));
            }
            let (title, artist, album, album_id, dur, art, isrc) =
                fill_snapshot_from_catalog(&tx, item)?;
            let item_id = new_id("pli");
            tx.execute(
                "INSERT INTO playlist_items
                    (id, playlist_id, position, track_id, added_at,
                     title, artist, album, album_id, duration_sec, artwork_url, isrc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    item_id,
                    playlist_id,
                    next_pos,
                    tid,
                    now,
                    title,
                    artist,
                    album,
                    album_id,
                    dur,
                    art,
                    isrc
                ],
            )?;
            next_pos += 1;
            added += 1;
        }

        if added > 0 {
            tx.execute(
                "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                params![now, playlist_id],
            )?;
        }
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, playlist_id)?.ok_or(LibraryError::NotFound)?;
        let detail = build_detail(conn, pl)?;
        Ok((detail, added))
    }

    pub fn remove_playlist_item(&self, playlist_id: &str, item_id: &str) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }

        let tx = conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM playlist_items WHERE id = ?1 AND playlist_id = ?2",
            params![item_id, playlist_id],
        )?;
        if deleted == 0 {
            return Err(LibraryError::NotFound);
        }
        reindex_positions(&tx, playlist_id)?;
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![Utc::now().timestamp(), playlist_id],
        )?;
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, playlist_id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    pub fn reorder_playlist_item(
        &self,
        playlist_id: &str,
        item_id: &str,
        to_position: usize,
    ) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }

        let tx = conn.transaction()?;
        let mut stmt = tx.prepare(
            "SELECT id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position ASC, added_at ASC",
        )?;
        let mut ids: Vec<String> = stmt
            .query_map(params![playlist_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);

        let Some(from_idx) = ids.iter().position(|id| id == item_id) else {
            return Err(LibraryError::NotFound);
        };
        let target_idx = to_position.min(ids.len().saturating_sub(1));
        if from_idx != target_idx {
            let moved = ids.remove(from_idx);
            ids.insert(target_idx, moved);
            for (idx, id) in ids.iter().enumerate() {
                tx.execute(
                    "UPDATE playlist_items SET position = ?1 WHERE id = ?2",
                    params![idx as i32, id],
                )?;
            }
            tx.execute(
                "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                params![Utc::now().timestamp(), playlist_id],
            )?;
        }
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, playlist_id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    pub fn touch_playlist_played(&self, playlist_id: &str) -> Result<()> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        conn.execute(
            "UPDATE playlists SET last_played_at = ?1 WHERE id = ?2",
            params![Utc::now().timestamp(), playlist_id],
        )?;
        Ok(())
    }

    pub fn replace_remote_playlists(
        &self,
        source: &str,
        playlists: &[SyncedRemotePlaylist],
    ) -> Result<usize> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        let tx = conn.transaction()?;

        // Map existing remote playlists by external_id so local-created playlists
        // toggled ON to Qobuz keep their stable id instead of duplicating.
        let mut ext_to_id: HashMap<String, String> = HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, external_id FROM playlists WHERE source = ?1 AND external_id != ''",
            )?;
            let rows = stmt.query_map(params![source], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, ext) = row?;
                ext_to_id.insert(ext, id);
            }
        }

        let mut keep_ids = HashSet::with_capacity(playlists.len());
        for pl in playlists {
            let pid = if let Some(id) = ext_to_id.get(&pl.external_id) {
                id.clone()
            } else {
                // A demoted or relinked playlist can still own the original mirror ID.
                let mut id = format!("{source}:{}", pl.external_id);
                while fetch_raw_playlist(&tx, &id)?.is_some() {
                    id = new_id(SOURCE_LOCAL);
                }
                ext_to_id.insert(pl.external_id.clone(), id.clone());
                id
            };
            keep_ids.insert(pid.clone());
            let created = if pl.created_at > 0 {
                pl.created_at
            } else {
                now
            };
            let updated = if pl.updated_at > 0 {
                pl.updated_at
            } else {
                now
            };
            let name = if pl.name.trim().is_empty() {
                format!("Playlist {}", pl.external_id)
            } else {
                pl.name.trim().to_string()
            };
            tx.execute(
                "INSERT INTO playlists
                    (id, source, external_id, is_read_only, name, description, artwork_url, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    is_read_only = excluded.is_read_only,
                    name = excluded.name,
                    description = excluded.description,
                    artwork_url = excluded.artwork_url,
                    updated_at = excluded.updated_at",
                params![
                    pid,
                    source,
                    pl.external_id,
                    i32::from(pl.is_read_only),
                    name,
                    pl.description.trim(),
                    pl.artwork_url.trim(),
                    created,
                    updated,
                ],
            )?;

            sync_remote_items_preserving_local(&tx, &pid, &pl.items, updated)?;
        }

        // Remove stale playlists for this remote source (demoting any with local-only tracks).
        let mut stmt = tx.prepare("SELECT id FROM playlists WHERE source = ?1")?;
        let existing_ids: Vec<String> = stmt
            .query_map(params![source], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for old_id in existing_ids {
            if !keep_ids.contains(&old_id) {
                demote_or_delete_remote_playlist(&tx, &old_id)?;
            }
        }

        tx.commit()?;
        Ok(playlists.len())
    }

    pub fn replace_remote_playlist_items(
        &self,
        playlist_id: &str,
        items: &[SyncedRemotePlaylistItem],
    ) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(_) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        let now = Utc::now().timestamp();
        let tx = conn.transaction()?;
        sync_remote_items_preserving_local(&tx, playlist_id, items, now)?;
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![now, playlist_id],
        )?;
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, playlist_id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    pub fn get_playlist_synced_external_ids(&self, playlist_id: &str) -> Result<HashSet<String>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT external_item_id FROM playlist_items
             WHERE playlist_id = ?1 AND external_item_id != ''",
        )?;
        let ids: HashSet<String> = stmt
            .query_map(params![playlist_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    pub fn get_playlist_qobuz_id(&self, playlist_id: &str) -> Result<Option<(i64, bool)>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let Some(pl) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        if pl.source != SOURCE_QOBUZ {
            return Ok(None);
        }
        let Some(qid) = pl.external_id.parse::<i64>().ok().filter(|&n| n > 0) else {
            return Ok(None);
        };
        Ok(Some((qid, pl.is_read_only)))
    }

    /// Link an existing local playlist to a newly created Qobuz playlist in place,
    /// attaching canonical IDs & `external_item_id`s to matched items while keeping unmatched
    /// local-only items intact (and optionally updating name/description atomically).
    pub fn link_playlist_to_qobuz(
        &self,
        playlist_id: &str,
        qobuz_id: i64,
        item_ext_links: &[(String, String)],
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }
        if qobuz_id <= 0 {
            return Err(LibraryError::InvalidArgument(
                "qobuz_id must be positive".into(),
            ));
        }
        let next_name = match name {
            Some(n) => validate_name(n)?,
            None => existing.name,
        };
        let next_desc = match description {
            Some(d) => validate_description(d)?,
            None => existing.description,
        };
        let now = Utc::now().timestamp();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE playlists
             SET source = ?1, external_id = ?2, is_read_only = 0,
                 name = ?3, description = ?4, updated_at = ?5
             WHERE id = ?6",
            params![
                SOURCE_QOBUZ,
                qobuz_id.to_string(),
                next_name,
                next_desc,
                now,
                playlist_id
            ],
        )?;
        tx.execute(
            "UPDATE playlist_items SET external_item_id = '' WHERE playlist_id = ?1",
            params![playlist_id],
        )?;
        let mut seen_ext_ids: HashSet<&str> = HashSet::with_capacity(item_ext_links.len());
        for (item_id, ext_item_id) in item_ext_links {
            if ext_item_id.is_empty() || !seen_ext_ids.insert(ext_item_id.as_str()) {
                continue;
            }
            let canonical_id = format!("pli:{playlist_id}:{ext_item_id}");
            tx.execute(
                "UPDATE playlist_items SET id = ?1, external_item_id = ?2
                 WHERE id = ?3 AND playlist_id = ?4",
                params![canonical_id, ext_item_id, item_id, playlist_id],
            )?;
        }
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, playlist_id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    /// Convert a Qobuz-synced playlist back to a local-only playlist in place
    /// (optionally updating name/description atomically).
    pub fn unlink_playlist_from_qobuz(
        &self,
        playlist_id: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(existing) = fetch_raw_playlist(conn, playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        if existing.is_read_only {
            return Err(LibraryError::InvalidArgument(
                "playlist is read-only".into(),
            ));
        }
        let next_name = match name {
            Some(n) => validate_name(n)?,
            None => existing.name,
        };
        let next_desc = match description {
            Some(d) => validate_description(d)?,
            None => existing.description,
        };
        let now = Utc::now().timestamp();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE playlists
             SET source = ?1, external_id = '', is_read_only = 0,
                 name = ?2, description = ?3, updated_at = ?4
             WHERE id = ?5",
            params![SOURCE_LOCAL, next_name, next_desc, now, playlist_id],
        )?;
        tx.execute(
            "UPDATE playlist_items SET external_item_id = '' WHERE playlist_id = ?1",
            params![playlist_id],
        )?;
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, playlist_id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }

    /// Compute `(qobuz_playlist_track_id, qobuz_insert_before)` for moving an item in a Qobuz-synced
    /// playlist that may also contain local-only unsynced items. Returns `None` if the item itself
    /// is local-only or if its relative order among synced items does not change.
    pub fn compute_qobuz_move(
        &self,
        playlist_id: &str,
        item_id: &str,
        to_position: usize,
    ) -> Result<Option<(i64, usize)>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let items = fetch_raw_items(conn, playlist_id)?;
        let Some(from_idx) = items.iter().position(|i| i.id == item_id) else {
            return Err(LibraryError::NotFound);
        };
        let Some(ptid) = items[from_idx]
            .external_item_id
            .parse::<i64>()
            .ok()
            .filter(|&n| n > 0)
        else {
            // Local-only unsynced item — no Qobuz call needed.
            return Ok(None);
        };
        let target = to_position.min(items.len().saturating_sub(1));
        if target == from_idx {
            return Ok(None);
        }
        // Build the pre-removal list of synced items and find where `item_id` lands among them.
        let mut order: Vec<&RawItemRow> = items.iter().collect();
        let moved = order.remove(from_idx);
        order.insert(target, moved);

        let old_synced_pos = items[..from_idx]
            .iter()
            .filter(|i| is_numeric_qobuz_ptid(&i.external_item_id))
            .count();
        let new_synced_pos = order[..target]
            .iter()
            .filter(|i| is_numeric_qobuz_ptid(&i.external_item_id))
            .count();
        if old_synced_pos == new_synced_pos {
            return Ok(None);
        }
        let insert_before = if new_synced_pos > old_synced_pos {
            new_synced_pos + 1
        } else {
            new_synced_pos
        };
        Ok(Some((ptid, insert_before)))
    }

    pub fn clear_remote_playlists(&self, source: &str) -> Result<usize> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        let changed = Self::clear_remote_playlists_tx(&tx, source)?;
        tx.commit()?;
        Ok(changed)
    }

    pub(super) fn clear_remote_playlists_tx(
        tx: &rusqlite::Transaction<'_>,
        source: &str,
    ) -> Result<usize> {
        let mut stmt = tx.prepare("SELECT id FROM playlists WHERE source = ?1")?;
        let ids: Vec<String> = stmt
            .query_map(params![source], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let mut changed = 0usize;
        for pid in ids {
            if demote_or_delete_remote_playlist(tx, &pid)? {
                changed += 1;
            }
        }
        Ok(changed)
    }

    pub fn get_playlist_item_external_id(
        &self,
        playlist_id: &str,
        item_id: &str,
    ) -> Result<Option<(String, i32)>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let row = conn
            .query_row(
                "SELECT external_item_id, position FROM playlist_items WHERE id = ?1 AND playlist_id = ?2",
                params![item_id, playlist_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i32>(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    pub fn find_qobuz_track_id_by_isrc(&self, isrc: &str) -> Option<i64> {
        let norm = crate::library::normalize_isrc(isrc);
        if norm.is_empty() {
            return None;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref()?;
        conn.query_row(
            "SELECT qobuz_track_id FROM tracks
             WHERE isrc = ?1 AND provider = ?2 AND available = 1 AND qobuz_track_id > 0
             LIMIT 1",
            params![norm, SOURCE_QOBUZ],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn copy_playlist_to_local(
        &self,
        source_playlist_id: &str,
        new_name: Option<&str>,
    ) -> Result<PlaylistDetail> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let Some(src) = fetch_raw_playlist(conn, source_playlist_id)? else {
            return Err(LibraryError::NotFound);
        };
        let raw_items = fetch_raw_items(conn, source_playlist_id)?;
        let name = match new_name {
            Some(n) => validate_name(n)?,
            None => {
                let suffix = " (Copy)";
                let max_base = MAX_PLAYLIST_NAME_LEN.saturating_sub(suffix.chars().count());
                let base: String = src.name.trim().chars().take(max_base).collect();
                let candidate = if base.trim().is_empty() {
                    "Playlist (Copy)".to_string()
                } else {
                    format!("{}{}", base.trim_end(), suffix)
                };
                validate_name(&candidate)?
            }
        };
        let description: String = src
            .description
            .trim()
            .chars()
            .take(MAX_PLAYLIST_DESC_LEN)
            .collect();
        let now = Utc::now().timestamp();
        let new_pl_id = new_id(SOURCE_LOCAL);

        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO playlists (id, source, name, description, artwork_url, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
            params![
                new_pl_id,
                SOURCE_LOCAL,
                name,
                description,
                src.artwork_url,
                now
            ],
        )?;
        for (idx, item) in raw_items.iter().enumerate() {
            let item_id = new_id("pli");
            tx.execute(
                "INSERT INTO playlist_items
                    (id, playlist_id, position, track_id, added_at,
                     title, artist, album, album_id, duration_sec, artwork_url, isrc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    item_id,
                    new_pl_id,
                    idx as i32,
                    item.track_id,
                    now,
                    item.title,
                    item.artist,
                    item.album,
                    item.album_id,
                    item.duration_sec,
                    item.artwork_url,
                    item.isrc,
                ],
            )?;
        }
        tx.commit()?;

        let pl = fetch_raw_playlist(conn, &new_pl_id)?.ok_or(LibraryError::NotFound)?;
        build_detail(conn, pl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_input(track_id: &str, title: &str) -> PlaylistTrackInput {
        PlaylistTrackInput {
            track_id: track_id.to_string(),
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            album_id: String::new(),
            duration_sec: 180,
            artwork_url: String::new(),
            isrc: String::new(),
        }
    }

    #[test]
    fn link_and_unlink_enforce_read_only_and_positive_qobuz_id_and_dedup_ext_ids() {
        let store = LibraryStore::open(":memory:").unwrap();

        // Sync a read-only Qobuz playlist and verify both link and unlink reject it.
        store
            .replace_remote_playlists(
                SOURCE_QOBUZ,
                &[SyncedRemotePlaylist {
                    external_id: "42".to_string(),
                    name: "Read Only".to_string(),
                    description: String::new(),
                    artwork_url: String::new(),
                    is_read_only: true,
                    created_at: 1,
                    updated_at: 1,
                    items: Vec::new(),
                }],
            )
            .unwrap();
        let ro_id = "qobuz:42";
        assert!(matches!(
            store.link_playlist_to_qobuz(ro_id, 99, &[], None, None),
            Err(LibraryError::InvalidArgument(_))
        ));
        assert!(matches!(
            store.unlink_playlist_from_qobuz(ro_id, None, None),
            Err(LibraryError::InvalidArgument(_))
        ));

        // Editable local playlist: non-positive qobuz_id is rejected.
        let pl = store
            .create_playlist(
                "My Mix",
                "",
                &[mk_input("local:1", "One"), mk_input("local:2", "Two")],
            )
            .unwrap();
        assert!(matches!(
            store.link_playlist_to_qobuz(&pl.summary.id, 0, &[], None, None),
            Err(LibraryError::InvalidArgument(_))
        ));
        assert!(matches!(
            store.link_playlist_to_qobuz(&pl.summary.id, -5, &[], None, None),
            Err(LibraryError::InvalidArgument(_))
        ));

        // Duplicate external_item_id values are deduplicated without violating UNIQUE.
        let links = vec![
            (pl.items[0].id.clone(), "7001".to_string()),
            (pl.items[1].id.clone(), "7001".to_string()),
        ];
        let linked = store
            .link_playlist_to_qobuz(&pl.summary.id, 555, &links, None, None)
            .unwrap();
        assert_eq!(linked.summary.source, SOURCE_QOBUZ);
        assert_eq!(linked.items.len(), 2);
        assert!(!linked.items[0].not_synced);
        assert!(linked.items[1].not_synced);

        // Unlinking an editable Qobuz playlist succeeds and restores local source.
        let unlinked = store
            .unlink_playlist_from_qobuz(&pl.summary.id, None, None)
            .unwrap();
        assert_eq!(unlinked.summary.source, SOURCE_LOCAL);
        assert_eq!(unlinked.items.len(), 2);
    }

    #[test]
    fn repeated_remote_sync_keeps_demoted_playlist_and_its_items_separate() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut remote = [SyncedRemotePlaylist {
            external_id: "42".into(),
            name: "Remote".into(),
            description: String::new(),
            artwork_url: String::new(),
            is_read_only: false,
            created_at: 1,
            updated_at: 1,
            items: vec![SyncedRemotePlaylistItem {
                external_item_id: "9001".into(),
                track: Track {
                    id: "qobuz:10".into(),
                    ..Default::default()
                },
            }],
        }];
        store
            .replace_remote_playlists(SOURCE_QOBUZ, &remote)
            .unwrap();
        let local_id = "qobuz:42";
        store
            .add_playlist_items(local_id, &[mk_input("local:1", "One")], false)
            .unwrap();
        store.clear_remote_playlists(SOURCE_QOBUZ).unwrap();
        let demoted = store
            .update_playlist(local_id, Some("Keep me"), None)
            .unwrap();
        assert_eq!(demoted.summary.source, SOURCE_LOCAL);
        assert_eq!(demoted.items.len(), 1);

        let mut mirror_id = None;
        for name in ["Remote", "Updated remote"] {
            remote[0].name = name.into();
            store
                .replace_remote_playlists(SOURCE_QOBUZ, &remote)
                .unwrap();

            let local = store.get_playlist(local_id).unwrap().unwrap();
            assert_eq!(local.summary.name, "Keep me");
            assert_eq!(local.summary.source, SOURCE_LOCAL);
            assert!(local.summary.external_id.is_empty());
            assert_eq!(local.items.len(), 1);
            assert_eq!(local.items[0].id, demoted.items[0].id);
            assert_eq!(local.items[0].track_id, "local:1");

            let playlists = store.list_playlists().unwrap();
            assert_eq!(playlists.len(), 2);
            let mirror = playlists.iter().find(|p| p.source == SOURCE_QOBUZ).unwrap();
            assert_eq!(mirror.external_id, "42");
            assert_eq!(mirror.name, name);
            assert_ne!(mirror.id, local_id);
            assert_eq!(mirror_id.get_or_insert(mirror.id.clone()), &mirror.id);
            let detail = store.get_playlist(&mirror.id).unwrap().unwrap();
            assert_eq!(detail.items.len(), 1);
            assert_eq!(detail.items[0].track_id, "qobuz:10");
            assert_eq!(
                store
                    .get_playlist_item_external_id(&mirror.id, &detail.items[0].id)
                    .unwrap(),
                Some(("9001".into(), 0))
            );
        }
    }

    #[test]
    fn sync_remote_items_preserving_local_dedups_duplicate_remote_item_ids() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mk_remote_track = |id: &str, title: &str| Track {
            id: id.to_string(),
            source: SOURCE_QOBUZ.to_string(),
            source_type: SOURCE_TYPE_REMOTE.to_string(),
            provider: SOURCE_QOBUZ.to_string(),
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            duration_sec: 180,
            available: true,
            ..Default::default()
        };
        store
            .replace_remote_playlists(
                SOURCE_QOBUZ,
                &[SyncedRemotePlaylist {
                    external_id: "888".to_string(),
                    name: "Dupes".to_string(),
                    description: String::new(),
                    artwork_url: String::new(),
                    is_read_only: false,
                    created_at: 1,
                    updated_at: 1,
                    items: vec![
                        SyncedRemotePlaylistItem {
                            external_item_id: "9001".to_string(),
                            track: mk_remote_track("qobuz:10", "Track A"),
                        },
                        SyncedRemotePlaylistItem {
                            external_item_id: "9001".to_string(),
                            track: mk_remote_track("qobuz:10", "Track A"),
                        },
                        SyncedRemotePlaylistItem {
                            external_item_id: "9002".to_string(),
                            track: mk_remote_track("qobuz:20", "Track B"),
                        },
                    ],
                }],
            )
            .unwrap();
        let detail = store.get_playlist("qobuz:888").unwrap().unwrap();
        assert_eq!(detail.items.len(), 2);
        assert_eq!(detail.items[0].track_id, "qobuz:10");
        assert_eq!(detail.items[1].track_id, "qobuz:20");
    }

    #[test]
    fn search_playlists_matches_name_first_then_description() {
        let store = LibraryStore::open(":memory:").unwrap();
        store
            .create_playlist("Late Night Jazz", "", &[mk_input("t1", "A")])
            .unwrap();
        store
            .create_playlist(
                "Morning Coffee",
                "best jazz for focus",
                &[mk_input("t2", "B")],
            )
            .unwrap();
        store
            .create_playlist("Road Trip", "jazz and rock", &[])
            .unwrap();
        store.create_playlist("Rock Hits", "", &[]).unwrap();

        let hits = store.search_playlists("jazz", 10).unwrap();
        // "jazz" appears in names of the first two and descriptions of the
        // others; name matches come first, description matches after.
        let names: Vec<&str> = hits.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Late Night Jazz"));
        assert!(names.contains(&"Morning Coffee"));
        assert!(names.contains(&"Road Trip"));
        assert!(!names.contains(&"Rock Hits"));
        let name_hit_idx = names.iter().position(|n| *n == "Late Night Jazz").unwrap();
        let desc_only_idx = names.iter().position(|n| *n == "Road Trip").unwrap();
        assert!(name_hit_idx < desc_only_idx);

        // Limit applies across all groups.
        assert_eq!(store.search_playlists("jazz", 1).unwrap().len(), 1);
        assert!(store.search_playlists("  ", 10).unwrap().is_empty());
    }

    #[test]
    fn import_remote_playlist_is_idempotent() {
        let store = LibraryStore::open(":memory:").unwrap();
        let items = [
            mk_input("qobuz:10", "Track A"),
            mk_input("qobuz:20", "Track B"),
        ];

        let first = store
            .import_remote_playlist("555", "Public Mix", "a mix", "https://img/x.jpg", &items)
            .unwrap();
        assert_eq!(first.summary.source, SOURCE_LOCAL);
        assert!(!first.summary.is_read_only);
        assert_eq!(first.summary.track_count, 2);
        assert_eq!(first.items[0].track_id, "qobuz:10");

        // Re-importing the same Qobuz id returns the same playlist without
        // creating a duplicate row.
        let second = store
            .import_remote_playlist("555", "Public Mix", "a mix", "https://img/x.jpg", &items)
            .unwrap();
        assert_eq!(second.summary.id, first.summary.id);
        assert_eq!(store.list_playlists().unwrap().len(), 1);

        // A synced copy of the same Qobuz id also counts as existing, so
        // importing never duplicates a playlist sync already brought over.
        store
            .replace_remote_playlists(
                SOURCE_QOBUZ,
                &[SyncedRemotePlaylist {
                    external_id: "777".to_string(),
                    name: "Synced Copy".to_string(),
                    description: String::new(),
                    artwork_url: String::new(),
                    is_read_only: true,
                    created_at: 1,
                    updated_at: 1,
                    items: Vec::new(),
                }],
            )
            .unwrap();
        let synced = store
            .import_remote_playlist("777", "Public Mix", "a mix", "", &items)
            .unwrap();
        assert_eq!(synced.summary.id, "qobuz:777");

        // Non-numeric external ids are rejected.
        assert!(matches!(
            store.import_remote_playlist("not-a-number", "X", "", "", &[]),
            Err(LibraryError::InvalidArgument(_))
        ));
    }
}
