use std::collections::{HashMap, HashSet};

use chrono::Utc;
use rusqlite::{OptionalExtension, Transaction, params};

use super::versions::recompute_versions_tx;
use super::{CachedLocalFile, LibraryStore, TRACK_SELECT_COLS, row_to_track};
use crate::library::types::{
    Album, LibraryError, Result, SOURCE_LOCAL, SOURCE_TYPE_LOCAL, Track,
    format_name_from_mime_or_ext, is_lossless_format, sort_key, version_key,
};

impl LibraryStore {
    pub fn load_local_file_cache(&self) -> Result<HashMap<String, CachedLocalFile>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {TRACK_SELECT_COLS} FROM tracks WHERE provider = ?1 AND file_path != ''"
        ))?;
        let rows = stmt.query_map(params![SOURCE_LOCAL], row_to_track)?;
        let mut out = HashMap::new();
        for r in rows {
            let t = r?;
            let key = t.file_path.clone();
            out.insert(
                key,
                CachedLocalFile {
                    size: t.size,
                    mtime_ns: t.file_mtime_ns,
                    track: t,
                },
            );
        }
        Ok(out)
    }

    pub fn touch_provider_sync(
        &self,
        provider: &str,
        source_type: &str,
        last_error: &str,
    ) -> Result<()> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        conn.execute(
            "INSERT INTO provider_state(provider, source_type, last_sync_at, last_error)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(provider) DO UPDATE SET
               source_type = excluded.source_type,
               last_sync_at = excluded.last_sync_at,
               last_error = excluded.last_error",
            params![provider, source_type, now, last_error],
        )?;
        Ok(())
    }

    pub fn replace_provider(
        &self,
        provider: &str,
        source_type: &str,
        albums: &[Album],
        tracks: &[Track],
        soft_delete_missing: bool,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let retention_secs = inner.missing_retention.as_secs() as i64;
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();

        let tx = conn.transaction()?;

        let mut seen_albums = HashSet::with_capacity(albums.len());
        for a in albums {
            seen_albums.insert(a.id.clone());
            upsert_album_row(&tx, a, provider, source_type, now)?;
        }

        let mut seen_tracks = HashSet::with_capacity(tracks.len());
        for t in tracks {
            seen_tracks.insert(t.id.clone());
            upsert_track_row(&tx, t, provider, source_type, now, false)?;
        }

        reconcile_missing_rows(
            &tx,
            "tracks",
            provider,
            &seen_tracks,
            soft_delete_missing,
            now,
            retention_secs,
        )?;
        reconcile_missing_rows(
            &tx,
            "albums",
            provider,
            &seen_albums,
            soft_delete_missing,
            now,
            retention_secs,
        )?;
        rebuild_provider_fts(&tx, provider)?;

        tx.execute(
            "INSERT INTO provider_state(provider, source_type, last_sync_at, last_error)
             VALUES (?1, ?2, ?3, '')
             ON CONFLICT(provider) DO UPDATE SET
               source_type = excluded.source_type,
               last_sync_at = excluded.last_sync_at,
               last_error = ''",
            params![provider, source_type, now],
        )?;

        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }

    pub fn upsert_album_with_tracks(&self, album: &Album, tracks: &[Track]) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        let tx = conn.transaction()?;

        let provider = if album.provider.is_empty() {
            album.source.as_str()
        } else {
            album.provider.as_str()
        };
        let source_type = if album.source_type.is_empty() {
            if provider == SOURCE_LOCAL {
                SOURCE_TYPE_LOCAL
            } else {
                "remote"
            }
        } else {
            album.source_type.as_str()
        };

        // A track add supplies only a fallback album. Never downgrade a saved
        // album or replace its metadata with a track summary.
        let use_existing = album.is_partial
            && !tracks.is_empty()
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM albums WHERE id = ?1 AND available = 1)",
                [&album.id],
                |r| r.get::<_, bool>(0),
            )?;
        if !use_existing {
            upsert_album_row(&tx, album, provider, source_type, now)?;
            tx.execute(
                "DELETE FROM albums_fts WHERE album_id = ?1",
                params![album.id],
            )?;
            if album.available {
                tx.execute(
                    "INSERT INTO albums_fts(album_id, title, artist, genre)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![album.id, album.title, album.artist, album.genre],
                )?;
            }
        }
        for t in tracks {
            upsert_track_row(&tx, t, provider, source_type, now, true)?;
            tx.execute("DELETE FROM tracks_fts WHERE track_id = ?1", params![t.id])?;
            if t.available {
                tx.execute(
                    "INSERT INTO tracks_fts(track_id, title, artist, album_artist, album, genre)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![t.id, t.title, t.artist, t.album_artist, t.album, t.genre],
                )?;
            }
        }

        if !tracks.is_empty() {
            refresh_album_aggregates_tx(&tx, &album.id)?;
        }
        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }

    pub fn delete_album(&self, album_id: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;

        tx.execute(
            "DELETE FROM tracks_fts WHERE track_id IN (
                SELECT id FROM tracks WHERE album_id = ?1 AND (saved_individually = 0 OR available = 0))",
            [album_id],
        )?;
        tx.execute(
            "DELETE FROM tracks WHERE album_id = ?1 AND (saved_individually = 0 OR available = 0)",
            [album_id],
        )?;
        let retained = tx.execute(
            "UPDATE albums SET is_partial = 1 WHERE id = ?1 AND EXISTS (
                SELECT 1 FROM tracks WHERE album_id = ?1)",
            [album_id],
        )?;
        if retained > 0 {
            refresh_album_aggregates_tx(&tx, album_id)?;
        } else {
            tx.execute("DELETE FROM albums_fts WHERE album_id = ?1", [album_id])?;
            if tx.execute("DELETE FROM albums WHERE id = ?1", [album_id])? == 0 {
                return Err(LibraryError::NotFound);
            }
        }
        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }

    pub fn delete_track(&self, track_id: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;

        let album_id: Option<String> = tx
            .query_row(
                "SELECT album_id FROM tracks WHERE id = ?1",
                params![track_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(album_id) = album_id else {
            return Err(LibraryError::NotFound);
        };

        // Removing a track favorite from a full remote album changes only its provenance.
        let retained = tx.execute(
            "UPDATE tracks SET saved_individually = 0 WHERE id = ?1 AND album_id IN (
                SELECT id FROM albums WHERE id = ?2 AND source_type = 'remote' AND is_partial = 0 AND available = 1)",
            params![track_id, album_id],
        )?;
        if retained == 0 {
            tx.execute(
                "DELETE FROM tracks_fts WHERE track_id = ?1",
                params![track_id],
            )?;
            tx.execute("DELETE FROM tracks WHERE id = ?1", params![track_id])?;

            let remaining: i32 = tx.query_row(
                "SELECT COUNT(*) FROM tracks WHERE album_id = ?1 AND available = 1",
                params![album_id],
                |r| r.get(0),
            )?;
            if remaining == 0 {
                tx.execute(
                    "DELETE FROM albums_fts WHERE album_id = ?1",
                    params![album_id],
                )?;
                tx.execute("DELETE FROM albums WHERE id = ?1", params![album_id])?;
            } else {
                refresh_album_aggregates_tx(&tx, &album_id)?;
            }
        }
        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }

    pub fn set_provider_available(&self, provider: &str, available: bool) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        Self::set_provider_available_tx(&tx, provider, available)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }

    pub(super) fn set_provider_available_tx(
        tx: &Transaction<'_>,
        provider: &str,
        available: bool,
    ) -> Result<()> {
        let av = if available { 1 } else { 0 };
        let albums = tx.execute(
            "UPDATE albums SET available = ?1 WHERE provider = ?2 AND available != ?1 AND (?1 = 0 OR missing_since = 0)",
            params![av, provider],
        )?;
        let tracks = tx.execute(
            "UPDATE tracks SET available = ?1 WHERE provider = ?2 AND available != ?1 AND (?1 = 0 OR missing_since = 0)",
            params![av, provider],
        )?;
        if !available {
            tx.execute(
                "DELETE FROM provider_state WHERE provider = ?1",
                params![provider],
            )?;
        }
        if albums + tracks > 0 {
            rebuild_provider_fts(tx, provider)?;
            recompute_versions_tx(tx)?;
        }
        Ok(())
    }
}

fn reconcile_missing_rows(
    tx: &Transaction<'_>,
    table: &str,
    provider: &str,
    seen: &HashSet<String>,
    soft_delete_missing: bool,
    now: i64,
    retention_secs: i64,
) -> Result<()> {
    let mut existing: Vec<(String, i64)> = Vec::new();
    {
        let sql = format!("SELECT id, missing_since FROM {table} WHERE provider = ?1");
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map(params![provider], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        for r in rows {
            existing.push(r?);
        }
    }
    let del_sql = format!("DELETE FROM {table} WHERE id = ?1");
    let clear_favorite = if table == "tracks" {
        ", saved_individually = 0"
    } else {
        ""
    };
    let soft_sql = format!(
        "UPDATE {table} SET available = 0, missing_since = ?1, updated_at = ?1{clear_favorite} WHERE id = ?2"
    );
    for (id, missing_since) in existing {
        if seen.contains(&id) {
            continue;
        }
        if !soft_delete_missing {
            tx.execute(&del_sql, params![id])?;
        } else if missing_since == 0 {
            tx.execute(&soft_sql, params![now, id])?;
        } else if retention_secs > 0 && now - missing_since >= retention_secs {
            tx.execute(&del_sql, params![id])?;
        }
    }
    Ok(())
}

fn rebuild_provider_fts(tx: &Transaction<'_>, provider: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM albums_fts WHERE album_id IN (SELECT id FROM albums WHERE provider = ?1)",
        params![provider],
    )?;
    tx.execute(
        "DELETE FROM albums_fts WHERE album_id NOT IN (SELECT id FROM albums)",
        [],
    )?;
    tx.execute(
        "INSERT INTO albums_fts(album_id, title, artist, genre)
         SELECT id, title, artist, genre FROM albums WHERE provider = ?1 AND available = 1",
        params![provider],
    )?;

    tx.execute(
        "DELETE FROM tracks_fts WHERE track_id IN (SELECT id FROM tracks WHERE provider = ?1)",
        params![provider],
    )?;
    tx.execute(
        "DELETE FROM tracks_fts WHERE track_id NOT IN (SELECT id FROM tracks)",
        [],
    )?;
    tx.execute(
        "INSERT INTO tracks_fts(track_id, title, artist, album_artist, album, genre)
         SELECT id, title, artist, album_artist, album, genre FROM tracks WHERE provider = ?1 AND available = 1",
        params![provider],
    )?;
    Ok(())
}

fn upsert_album_row(
    tx: &Transaction<'_>,
    a: &Album,
    provider: &str,
    source_type: &str,
    now: i64,
) -> Result<()> {
    let added = a.added_at.map(|t| t.timestamp()).unwrap_or(now);
    let s_title = sort_key(&a.title);
    let s_artist = sort_key(&a.artist);
    let v_key = version_key(&a.artist, &a.title);
    let ext_id = if a.external_id.is_empty() {
        a.id.strip_prefix(&format!("{provider}:"))
            .unwrap_or(&a.id)
            .to_string()
    } else {
        a.external_id.clone()
    };

    tx.execute(
        "INSERT INTO albums(
            id, source_type, provider, external_id, title, sort_title, artist, sort_artist,
            genre, year, track_count, duration_sec, artwork_url, primary_format,
            max_bit_depth, max_sample_rate, version_key, is_partial, available,
            missing_since, added_at, updated_at,
            upc, label, release_date, qobuz_artist_id, qobuz_genre_id, qobuz_label_id,
            mb_release_id, mb_release_group_id, mb_artist_id
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            ?9, ?10, ?11, ?12, ?13, ?14,
            ?15, ?16, ?17, ?18, ?19,
            0, ?20, ?21,
            ?22, ?23, ?24, ?25, ?26, ?27,
            ?28, ?29, ?30
        )
        ON CONFLICT(id) DO UPDATE SET
            source_type = excluded.source_type,
            provider = excluded.provider,
            external_id = excluded.external_id,
            title = excluded.title,
            sort_title = excluded.sort_title,
            artist = excluded.artist,
            sort_artist = excluded.sort_artist,
            genre = CASE WHEN excluded.genre != '' THEN excluded.genre ELSE albums.genre END,
            year = CASE WHEN excluded.year > 0 THEN excluded.year ELSE albums.year END,
            track_count = excluded.track_count,
            duration_sec = excluded.duration_sec,
            artwork_url = CASE WHEN excluded.artwork_url != '' THEN excluded.artwork_url ELSE albums.artwork_url END,
            primary_format = CASE WHEN excluded.primary_format != '' THEN excluded.primary_format ELSE albums.primary_format END,
            max_bit_depth = excluded.max_bit_depth,
            max_sample_rate = excluded.max_sample_rate,
            version_key = excluded.version_key,
            is_partial = excluded.is_partial,
            available = excluded.available,
            missing_since = 0,
            updated_at = excluded.updated_at,
            upc = CASE WHEN excluded.upc != '' THEN excluded.upc ELSE albums.upc END,
            label = CASE WHEN excluded.label != '' THEN excluded.label ELSE albums.label END,
            release_date = CASE WHEN excluded.release_date != '' THEN excluded.release_date ELSE albums.release_date END,
            qobuz_artist_id = CASE WHEN excluded.qobuz_artist_id > 0 THEN excluded.qobuz_artist_id ELSE albums.qobuz_artist_id END,
            qobuz_genre_id = CASE WHEN excluded.qobuz_genre_id > 0 THEN excluded.qobuz_genre_id ELSE albums.qobuz_genre_id END,
            qobuz_label_id = CASE WHEN excluded.qobuz_label_id > 0 THEN excluded.qobuz_label_id ELSE albums.qobuz_label_id END,
            mb_release_id = CASE WHEN excluded.mb_release_id != '' THEN excluded.mb_release_id ELSE albums.mb_release_id END,
            mb_release_group_id = CASE WHEN excluded.mb_release_group_id != '' THEN excluded.mb_release_group_id ELSE albums.mb_release_group_id END,
            mb_artist_id = CASE WHEN excluded.mb_artist_id != '' THEN excluded.mb_artist_id ELSE albums.mb_artist_id END",
        params![
            a.id,
            source_type,
            provider,
            ext_id,
            a.title,
            s_title,
            a.artist,
            s_artist,
            a.genre,
            a.year,
            a.track_count,
            a.duration_sec,
            a.artwork_url,
            a.primary_format,
            a.max_bit_depth,
            a.max_sample_rate,
            v_key,
            if a.is_partial { 1 } else { 0 },
            if a.available { 1 } else { 0 },
            added,
            now,
            a.upc,
            a.label,
            a.release_date,
            a.qobuz_artist_id,
            a.qobuz_genre_id,
            a.qobuz_label_id,
            a.mb_release_id,
            a.mb_release_group_id,
            a.mb_artist_id,
        ],
    )?;
    Ok(())
}

const UPSERT_TRACK_SQL: &str = "INSERT INTO tracks(
            id, album_id, source_type, provider, external_id, title, sort_title, artist, sort_artist,
            album_artist, album, sort_album, genre, disc_number, track_number, year, duration_sec,
            sample_rate, bit_depth, channels, mime, ext, size_bytes, artwork_url,
            file_path, file_mtime_ns, folder_art, has_embed_art, qobuz_track_id,
            available, missing_since, added_at, updated_at,
            isrc, mb_recording_id, mb_artist_id, qobuz_artist_id, qobuz_genre_id, qobuz_label_id,
            replaygain_gain, replaygain_peak, composer, performers, saved_individually
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
            ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21, ?22, ?23, ?24,
            ?25, ?26, ?27, ?28, ?29,
            ?30, 0, ?31, ?32,
            ?33, ?34, ?35, ?36, ?37, ?38,
            ?39, ?40, ?41, ?42, ?43
        )
        ON CONFLICT(id) DO UPDATE SET
            saved_individually = excluded.saved_individually OR (?44 AND tracks.available AND tracks.saved_individually),
            album_id = excluded.album_id,
            source_type = excluded.source_type,
            provider = excluded.provider,
            external_id = excluded.external_id,
            title = excluded.title,
            sort_title = excluded.sort_title,
            artist = excluded.artist,
            sort_artist = excluded.sort_artist,
            album_artist = excluded.album_artist,
            album = excluded.album,
            sort_album = excluded.sort_album,
            genre = excluded.genre,
            disc_number = excluded.disc_number,
            track_number = excluded.track_number,
            year = excluded.year,
            duration_sec = excluded.duration_sec,
            sample_rate = excluded.sample_rate,
            bit_depth = excluded.bit_depth,
            channels = excluded.channels,
            mime = excluded.mime,
            ext = excluded.ext,
            size_bytes = excluded.size_bytes,
            artwork_url = CASE WHEN excluded.artwork_url != '' THEN excluded.artwork_url ELSE tracks.artwork_url END,
            file_path = excluded.file_path,
            file_mtime_ns = excluded.file_mtime_ns,
            folder_art = excluded.folder_art,
            has_embed_art = excluded.has_embed_art,
            qobuz_track_id = excluded.qobuz_track_id,
            available = excluded.available,
            missing_since = 0,
            updated_at = excluded.updated_at,
            isrc = CASE WHEN excluded.isrc != '' THEN excluded.isrc ELSE tracks.isrc END,
            mb_recording_id = CASE WHEN excluded.mb_recording_id != '' THEN excluded.mb_recording_id ELSE tracks.mb_recording_id END,
            mb_artist_id = CASE WHEN excluded.mb_artist_id != '' THEN excluded.mb_artist_id ELSE tracks.mb_artist_id END,
            qobuz_artist_id = CASE WHEN excluded.qobuz_artist_id > 0 THEN excluded.qobuz_artist_id ELSE tracks.qobuz_artist_id END,
            qobuz_genre_id = CASE WHEN excluded.qobuz_genre_id > 0 THEN excluded.qobuz_genre_id ELSE tracks.qobuz_genre_id END,
            qobuz_label_id = CASE WHEN excluded.qobuz_label_id > 0 THEN excluded.qobuz_label_id ELSE tracks.qobuz_label_id END,
            replaygain_gain = COALESCE(excluded.replaygain_gain, tracks.replaygain_gain),
            replaygain_peak = COALESCE(excluded.replaygain_peak, tracks.replaygain_peak),
            composer = CASE WHEN excluded.composer != '' THEN excluded.composer ELSE tracks.composer END,
            performers = CASE WHEN excluded.performers != '' THEN excluded.performers ELSE tracks.performers END";

fn upsert_track_row(
    tx: &Transaction<'_>,
    t: &Track,
    provider: &str,
    source_type: &str,
    now: i64,
    preserve_favorites: bool,
) -> Result<()> {
    let added = t.added_at.map(|dt| dt.timestamp()).unwrap_or(now);
    let s_title = sort_key(&t.title);
    let s_artist = sort_key(if t.album_artist.is_empty() {
        &t.artist
    } else {
        &t.album_artist
    });
    let s_album = sort_key(&t.album);
    let ext_id = if t.external_id.is_empty() {
        t.id.strip_prefix(&format!("{provider}:"))
            .unwrap_or(&t.id)
            .to_string()
    } else {
        t.external_id.clone()
    };

    tx.execute(
        UPSERT_TRACK_SQL,
        params![
            t.id,
            t.album_id,
            source_type,
            provider,
            ext_id,
            t.title,
            s_title,
            t.artist,
            s_artist,
            t.album_artist,
            t.album,
            s_album,
            t.genre,
            t.disc_number,
            t.track_number,
            t.year,
            t.duration_sec,
            t.sample_rate,
            t.bit_depth,
            t.channels,
            t.mime,
            t.ext,
            t.size,
            t.artwork_url,
            t.file_path,
            t.file_mtime_ns,
            t.folder_art,
            if t.has_embed_art { 1 } else { 0 },
            t.qobuz_track_id,
            if t.available { 1 } else { 0 },
            added,
            now,
            t.isrc,
            t.mb_recording_id,
            t.mb_artist_id,
            t.qobuz_artist_id,
            t.qobuz_genre_id,
            t.qobuz_label_id,
            t.replaygain_gain,
            t.replaygain_peak,
            t.composer,
            t.performers,
            t.saved_individually,
            preserve_favorites,
        ],
    )?;
    Ok(())
}

fn refresh_album_aggregates_tx(tx: &Transaction<'_>, album_id: &str) -> Result<()> {
    let mut track_count = 0i32;
    let mut duration_sec = 0i32;
    let mut max_rate = 0i32;
    let mut max_bit = 0i32;
    let mut primary_format = String::new();
    let mut best_lossless = false;

    {
        let mut stmt = tx.prepare(
            "SELECT duration_sec, sample_rate, bit_depth, mime, ext FROM tracks WHERE album_id = ?1 AND available = 1",
        )?;
        let rows = stmt.query_map(params![album_id], |r| {
            Ok((
                r.get::<_, i32>(0)?,
                r.get::<_, i32>(1)?,
                r.get::<_, i32>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for r in rows {
            let (dur, rate, bit, mime, ext) = r?;
            track_count += 1;
            duration_sec += dur;
            if rate > max_rate {
                max_rate = rate;
            }
            if bit > max_bit {
                max_bit = bit;
            }
            let fmt = format_name_from_mime_or_ext(&mime, &ext);
            if !fmt.is_empty() {
                let ll = is_lossless_format(&fmt);
                if primary_format.is_empty() || (ll && !best_lossless) {
                    primary_format = fmt;
                    best_lossless = ll;
                }
            }
        }
    }

    tx.execute(
        "UPDATE albums SET track_count = ?1, duration_sec = ?2, max_sample_rate = ?3, max_bit_depth = ?4, primary_format = ?5 WHERE id = ?6",
        params![track_count, duration_sec, max_rate, max_bit, primary_format, album_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::types::TrackFilter;
    use std::time::Duration;

    fn mk_album(id: &str, title: &str, artist: &str) -> Album {
        Album {
            id: id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: title.into(),
            artist: artist.into(),
            genre: "Jazz".into(),
            year: 1959,
            available: true,
            ..Default::default()
        }
    }

    fn mk_track(id: &str, album_id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            album_id: album_id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: title.into(),
            artist: "Miles Davis".into(),
            album: "Kind of Blue".into(),
            genre: "Jazz".into(),
            duration_sec: 300,
            available: true,
            ..Default::default()
        }
    }

    #[test]
    fn upsert_is_idempotent_and_preserves_play_counts() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track("local:t1", "local:a1", "So What");

        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();
        store.record_play(&tr).unwrap();

        // Re-ingest identical rows: no duplicates, play state untouched.
        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();
        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();

        let (tracks, total) = store.query_tracks(&TrackFilter::default()).unwrap();
        assert_eq!(total, 1);
        assert_eq!(tracks[0].id, "local:t1");
        assert_eq!(tracks[0].play_count, 1);
        assert!(tracks[0].last_played_at.is_some());

        let album = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(album.tracks.len(), 1);
    }

    #[test]
    fn reingest_preserves_enrichment_when_new_fields_are_blank() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        alb.upc = "886973355220".into();
        alb.label = "Columbia".into();
        let mut tr = mk_track("local:t1", "local:a1", "So What");
        tr.isrc = "USBN15900001".into();
        tr.mb_recording_id = "rec-1".into();
        tr.artwork_url = "/media/art/0123456789abcdef".into();
        tr.composer = "M. Davis".into();
        tr.replaygain_gain = Some(-6.0);
        tr.replaygain_peak = Some(0.95);
        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();

        // Second pass with the sparse enrichment fields cleared.
        let mut tr2 = mk_track("local:t1", "local:a1", "So What");
        tr2.replaygain_gain = None;
        tr2.replaygain_peak = None;
        let mut alb2 = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        alb2.genre = String::new();
        store
            .upsert_album_with_tracks(&alb2, std::slice::from_ref(&tr2))
            .unwrap();

        let got = store.get_track("local:t1").unwrap().unwrap();
        assert_eq!(got.isrc, "USBN15900001");
        assert_eq!(got.mb_recording_id, "rec-1");
        assert_eq!(got.artwork_url, "/media/art/0123456789abcdef");
        assert_eq!(got.composer, "M. Davis");
        assert_eq!(got.replaygain_gain, Some(-6.0));
        assert_eq!(got.replaygain_peak, Some(0.95));

        let got_alb = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(got_alb.upc, "886973355220");
        assert_eq!(got_alb.label, "Columbia");
        assert_eq!(got_alb.genre, "Jazz");
    }

    #[test]
    fn external_id_derives_from_prefixed_row_id() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        alb.source = crate::library::types::SOURCE_QOBUZ.into();
        alb.source_type = crate::library::types::SOURCE_TYPE_REMOTE.into();
        alb.provider = crate::library::types::SOURCE_QOBUZ.into();
        alb.id = "qobuz:7000123".into();
        let mut tr = mk_track("qobuz:5551234", "qobuz:7000123", "So What");
        tr.source = crate::library::types::SOURCE_QOBUZ.into();
        tr.source_type = crate::library::types::SOURCE_TYPE_REMOTE.into();
        tr.provider = crate::library::types::SOURCE_QOBUZ.into();
        tr.album_id = "qobuz:7000123".into();
        store
            .replace_provider(
                crate::library::types::SOURCE_QOBUZ,
                crate::library::types::SOURCE_TYPE_REMOTE,
                &[alb],
                &[tr],
                true,
            )
            .unwrap();

        assert_eq!(
            store
                .get_album("qobuz:7000123")
                .unwrap()
                .unwrap()
                .external_id,
            "7000123"
        );
        assert_eq!(
            store
                .get_track("qobuz:5551234")
                .unwrap()
                .unwrap()
                .external_id,
            "5551234"
        );
    }

    #[test]
    fn replace_provider_hard_delete_removes_rows() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track("local:t1", "local:a1", "So What");
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[alb], &[tr], true)
            .unwrap();

        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[], &[], false)
            .unwrap();

        assert!(!store.has_album("local:a1"));
        assert!(store.get_track("local:t1").unwrap().is_none());
        let counts = store.counts_and_providers();
        assert_eq!(counts.total_tracks, 0);
        assert_eq!(counts.missing_tracks, 0);
    }

    #[test]
    fn replace_provider_soft_delete_marks_missing_until_retention_purge() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track("local:t1", "local:a1", "So What");
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[alb], &[tr], true)
            .unwrap();

        // Soft delete: rows stay but become unavailable and flagged missing.
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[], &[], true)
            .unwrap();
        assert!(!store.has_album("local:a1"));
        let counts = store.counts_and_providers();
        assert_eq!(counts.missing_tracks, 1);
        assert_eq!(counts.missing_albums, 1);
        let (rows, total) = store
            .query_tracks(&TrackFilter {
                include_unavailable: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert!(!rows[0].available);

        // Once retention elapses, the next sync purges the soft-deleted rows.
        store.set_missing_retention(Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(1100));
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[], &[], true)
            .unwrap();
        assert!(store.get_track("local:t1").unwrap().is_none());
        let counts = store.counts_and_providers();
        assert_eq!(counts.missing_tracks, 0);
    }

    #[test]
    fn delete_track_refreshes_aggregates_then_removes_empty_album() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let t1 = mk_track("local:t1", "local:a1", "So What");
        let mut t2 = mk_track("local:t2", "local:a1", "Blue in Green");
        t2.duration_sec = 200;
        store.upsert_album_with_tracks(&alb, &[t1, t2]).unwrap();

        let album = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(album.track_count, 2);
        assert_eq!(album.duration_sec, 500);

        store.delete_track("local:t1").unwrap();
        let album = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(album.track_count, 1);
        assert_eq!(album.duration_sec, 200);

        store.delete_track("local:t2").unwrap();
        assert!(!store.has_album("local:a1"));
        assert!(store.get_album("local:a1").unwrap().is_none());

        assert!(matches!(
            store.delete_track("local:missing"),
            Err(LibraryError::NotFound)
        ));
    }

    #[test]
    fn delete_album_removes_its_tracks_and_errors_when_unknown() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track("local:t1", "local:a1", "So What");
        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();

        store.delete_album("local:a1").unwrap();
        assert!(!store.has_album("local:a1"));
        let (_, total) = store.query_tracks(&TrackFilter::default()).unwrap();
        assert_eq!(total, 0);

        assert!(matches!(
            store.delete_album("local:a1"),
            Err(LibraryError::NotFound)
        ));
    }

    #[test]
    fn set_provider_available_toggles_visibility() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let tr = mk_track("local:t1", "local:a1", "So What");
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[alb], &[tr], true)
            .unwrap();

        store.set_provider_available(SOURCE_LOCAL, false).unwrap();
        assert!(!store.has_album("local:a1"));
        let counts = store.counts_and_providers();
        assert_eq!(counts.local_tracks, 0);
        let track = store.get_track("local:t1").unwrap().unwrap();
        assert!(!track.available);

        store.set_provider_available(SOURCE_LOCAL, true).unwrap();
        assert!(store.has_album("local:a1"));
        assert_eq!(store.counts_and_providers().local_tracks, 1);
    }

    #[test]
    fn load_local_file_cache_keys_by_file_path_and_skips_remote() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let mut t1 = mk_track("local:t1", "local:a1", "So What");
        t1.file_path = "/music/so-what.flac".into();
        t1.size = 1234;
        t1.file_mtime_ns = 99;
        let mut t2 = mk_track("local:t2", "local:a1", "No Path");
        t2.file_path = String::new();
        store.upsert_album_with_tracks(&alb, &[t1, t2]).unwrap();

        let remote_alb = Album {
            id: "qobuz:a3".into(),
            source: crate::library::types::SOURCE_QOBUZ.into(),
            source_type: crate::library::types::SOURCE_TYPE_REMOTE.into(),
            provider: crate::library::types::SOURCE_QOBUZ.into(),
            title: "Remote".into(),
            artist: "Remote Artist".into(),
            available: true,
            ..Default::default()
        };
        let remote_tr = Track {
            id: "qobuz:t3".into(),
            album_id: "qobuz:a3".into(),
            source: crate::library::types::SOURCE_QOBUZ.into(),
            source_type: crate::library::types::SOURCE_TYPE_REMOTE.into(),
            provider: crate::library::types::SOURCE_QOBUZ.into(),
            title: "Remote".into(),
            available: true,
            file_path: "/music/remote.flac".into(),
            ..Default::default()
        };
        store
            .replace_provider(
                crate::library::types::SOURCE_QOBUZ,
                crate::library::types::SOURCE_TYPE_REMOTE,
                &[remote_alb],
                &[remote_tr],
                true,
            )
            .unwrap();

        let cache = store.load_local_file_cache().unwrap();
        assert_eq!(cache.len(), 1);
        let entry = cache.get("/music/so-what.flac").unwrap();
        assert_eq!(entry.size, 1234);
        assert_eq!(entry.mtime_ns, 99);
        assert_eq!(entry.track.id, "local:t1");
    }

    #[test]
    fn touch_provider_sync_records_last_error() {
        let store = LibraryStore::open(":memory:").unwrap();
        store
            .touch_provider_sync("qobuz", "remote", "boom")
            .unwrap();
        let states = store.counts_and_providers().states;
        assert_eq!(states.get("qobuz").unwrap().last_error, "boom");

        store.touch_provider_sync("qobuz", "remote", "").unwrap();
        let states = store.counts_and_providers().states;
        assert_eq!(states.get("qobuz").unwrap().last_error, "");
    }

    #[test]
    fn upsert_refreshes_album_aggregates_from_available_tracks() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis");
        let mut t1 = mk_track("local:t1", "local:a1", "So What");
        t1.duration_sec = 545;
        t1.sample_rate = 44_100;
        t1.bit_depth = 16;
        t1.mime = "audio/mpeg".into();
        t1.ext = ".mp3".into();
        let mut t2 = mk_track("local:t2", "local:a1", "Blue in Green");
        t2.duration_sec = 337;
        t2.sample_rate = 96_000;
        t2.bit_depth = 24;
        t2.mime = "audio/flac".into();
        t2.ext = ".flac".into();
        let mut t3 = mk_track("local:t3", "local:a1", "Flamenco Sketches");
        t3.available = false;
        t3.sample_rate = 192_000;
        store.upsert_album_with_tracks(&alb, &[t1, t2, t3]).unwrap();

        let album = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(album.track_count, 2, "unavailable tracks are excluded");
        assert_eq!(album.duration_sec, 545 + 337);
        assert_eq!(album.max_sample_rate, 96_000);
        assert_eq!(album.max_bit_depth, 24);
        assert_eq!(album.primary_format, "FLAC", "lossless format wins");
    }

    #[test]
    fn unicode_metadata_round_trips_through_ingest_and_query() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Óblastados 🎵", "Björk");
        let mut tr = mk_track("local:t1", "local:a1", "Óblastados");
        tr.artist = "Björk".into();
        tr.album = "Óblastados 🎵".into();
        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();

        let got = store.get_track("local:t1").unwrap().unwrap();
        assert_eq!(got.title, "Óblastados");
        assert_eq!(got.artist, "Björk");

        let (rows, total) = store
            .query_tracks(&TrackFilter {
                artist: "björk".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].album, "Óblastados 🎵");
    }
}
