use chrono::Utc;
use rusqlite::params;
use serde::Serialize;

use super::super::types::{Album, LibraryError, Result, normalize_isrc};
use super::LibraryStore;
use super::query::{ALBUM_SELECT_COLS_A, row_to_album};

#[derive(Debug, Clone, Default)]
pub struct TrackEnrichmentPatch {
    pub track_id: String,
    pub isrc: String,
    pub mb_recording_id: String,
    pub mb_artist_id: String,
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AlbumEnrichmentUpdate {
    pub status: String,
    pub confidence: f64,
    pub matched_by: String,
    pub retry_after: i64,
    pub upc: String,
    pub mb_release_id: String,
    pub mb_release_group_id: String,
    pub mb_artist_id: String,
    pub album_genres: Vec<String>,
    pub track_patches: Vec<TrackEnrichmentPatch>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrichmentStats {
    pub total_albums: i32,
    pub matched_albums: i32,
    pub partial_albums: i32,
    pub unmatched_albums: i32,
    pub pending_albums: i32,
    pub failed_albums: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntityTag {
    pub kind: String,
    pub tag: String,
    pub score: f64,
    pub source: String,
}

impl LibraryStore {
    /// Returns available albums that have not yet been enriched, are marked pending,
    /// or have a past-due retry timestamp after an error/unmatched attempt.
    /// Local albums are prioritized ahead of remote albums.
    pub fn list_albums_needing_enrichment(&self, now: i64, limit: usize) -> Result<Vec<Album>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let sql = format!(
            "SELECT {ALBUM_SELECT_COLS_A}, 0
             FROM albums a
             LEFT JOIN album_enrichment e ON e.album_id = a.id
             WHERE a.available = 1
               AND (
                   e.album_id IS NULL
                   OR e.status = 'pending'
                   OR (e.status IN ('error', 'unmatched') AND e.retry_after > 0 AND e.retry_after <= ?1)
               )
             ORDER BY
               CASE WHEN a.source_type = 'local' THEN 0 ELSE 1 END,
               COALESCE(e.resolved_at, 0) ASC,
               a.added_at DESC
             LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut out = Vec::new();
        let rows = stmt.query_map(params![now, limit as i64], |r| row_to_album(r, false))?;
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Transactionally records an album enrichment result, fills any empty album/track
    /// identifiers without overwriting existing non-empty values, and replaces
    /// `source = 'resolver'` genre tags in `entity_tags`.
    pub fn apply_album_enrichment(
        &self,
        album_id: &str,
        update: &AlbumEnrichmentUpdate,
    ) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        let tx = conn.transaction()?;

        tx.execute(
            "INSERT INTO album_enrichment(
                album_id, status, confidence, matched_by, resolved_at, retry_after
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(album_id) DO UPDATE SET
                status = excluded.status,
                confidence = excluded.confidence,
                matched_by = excluded.matched_by,
                resolved_at = excluded.resolved_at,
                retry_after = excluded.retry_after",
            params![
                album_id,
                update.status,
                update.confidence,
                update.matched_by,
                now,
                update.retry_after,
            ],
        )?;

        if !update.upc.is_empty()
            || !update.mb_release_id.is_empty()
            || !update.mb_release_group_id.is_empty()
            || !update.mb_artist_id.is_empty()
        {
            tx.execute(
                "UPDATE albums SET
                    upc = CASE WHEN upc = '' AND ?2 != '' THEN ?2 ELSE upc END,
                    mb_release_id = CASE WHEN mb_release_id = '' AND ?3 != '' THEN ?3 ELSE mb_release_id END,
                    mb_release_group_id = CASE WHEN mb_release_group_id = '' AND ?4 != '' THEN ?4 ELSE mb_release_group_id END,
                    mb_artist_id = CASE WHEN mb_artist_id = '' AND ?5 != '' THEN ?5 ELSE mb_artist_id END
                 WHERE id = ?1",
                params![
                    album_id,
                    update.upc,
                    update.mb_release_id,
                    update.mb_release_group_id,
                    update.mb_artist_id,
                ],
            )?;
        }

        if !update.album_genres.is_empty() {
            replace_resolver_genres(&tx, "album", album_id, &update.album_genres)?;
        }

        for patch in &update.track_patches {
            let norm_isrc = normalize_isrc(&patch.isrc);
            if !norm_isrc.is_empty()
                || !patch.mb_recording_id.is_empty()
                || !patch.mb_artist_id.is_empty()
            {
                tx.execute(
                    "UPDATE tracks SET
                        isrc = CASE WHEN isrc = '' AND ?2 != '' THEN ?2 ELSE isrc END,
                        mb_recording_id = CASE WHEN mb_recording_id = '' AND ?3 != '' THEN ?3 ELSE mb_recording_id END,
                        mb_artist_id = CASE WHEN mb_artist_id = '' AND ?4 != '' THEN ?4 ELSE mb_artist_id END
                     WHERE id = ?1",
                    params![
                        patch.track_id,
                        norm_isrc,
                        patch.mb_recording_id,
                        patch.mb_artist_id,
                    ],
                )?;
            }
            if !patch.genres.is_empty() {
                replace_resolver_genres(&tx, "track", &patch.track_id, &patch.genres)?;
            }
        }

        tx.commit()?;
        if matches!(update.status.as_str(), "matched" | "partial") {
            guard.catalog_generation += 1;
        }
        Ok(())
    }

    pub fn get_enrichment_stats(&self) -> Result<EnrichmentStats> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stats = EnrichmentStats::default();
        conn.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN e.status = 'matched' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN e.status = 'partial' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN e.status = 'unmatched' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN e.album_id IS NULL OR e.status = 'pending' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN e.status = 'error' THEN 1 ELSE 0 END), 0)
             FROM albums a
             LEFT JOIN album_enrichment e ON e.album_id = a.id
             WHERE a.available = 1",
            [],
            |row| {
                stats.total_albums = row.get(0)?;
                stats.matched_albums = row.get(1)?;
                stats.partial_albums = row.get(2)?;
                stats.unmatched_albums = row.get(3)?;
                stats.pending_albums = row.get(4)?;
                stats.failed_albums = row.get(5)?;
                Ok(())
            },
        )?;
        Ok(stats)
    }

    /// Resets failed (and optionally unmatched) albums back to `pending` so they are
    /// retried on the next worker pass.
    pub fn reset_enrichment_for_retry(&self, include_unmatched: bool) -> Result<usize> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let sql = if include_unmatched {
            "UPDATE album_enrichment
             SET status = 'pending', retry_after = 0
             WHERE status IN ('error', 'unmatched')"
        } else {
            "UPDATE album_enrichment
             SET status = 'pending', retry_after = 0
             WHERE status = 'error'"
        };
        Ok(conn.execute(sql, [])?)
    }

    pub fn list_entity_tags(&self, entity_type: &str, entity_id: &str) -> Result<Vec<EntityTag>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT kind, tag, score, source
             FROM entity_tags
             WHERE entity_type = ?1 AND entity_id = ?2
             ORDER BY score DESC, tag ASC",
        )?;
        let rows = stmt.query_map(params![entity_type, entity_id], |row| {
            Ok(EntityTag {
                kind: row.get(0)?,
                tag: row.get(1)?,
                score: row.get(2)?,
                source: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}

fn replace_resolver_genres(
    tx: &rusqlite::Transaction<'_>,
    entity_type: &str,
    entity_id: &str,
    genres: &[String],
) -> Result<()> {
    tx.execute(
        "DELETE FROM entity_tags
         WHERE entity_type = ?1 AND entity_id = ?2 AND kind = 'genre' AND source = 'resolver'",
        params![entity_type, entity_id],
    )?;
    for raw in genres {
        let tag = raw.trim().to_ascii_lowercase();
        if tag.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO entity_tags(entity_type, entity_id, kind, tag, score, source)
             VALUES (?1, ?2, 'genre', ?3, 1.0, 'resolver')",
            params![entity_type, entity_id, tag],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::types::{Album, Track};

    fn mk_album(id: &str, available: bool) -> Album {
        Album {
            id: id.into(),
            source: "local".into(),
            source_type: "local".into(),
            provider: "local".into(),
            title: format!("Album {id}"),
            artist: "Artist".into(),
            available,
            ..Default::default()
        }
    }

    #[test]
    fn enrichment_queue_prioritizes_local_and_respects_limit() {
        let store = LibraryStore::open(":memory:").unwrap();
        let l1 = mk_album("local:l1", true);
        let l2 = mk_album("local:l2", true);
        store.upsert_album_with_tracks(&l1, &[]).unwrap();
        store.upsert_album_with_tracks(&l2, &[]).unwrap();
        let remote = Album {
            id: "qobuz:r1".into(),
            source: "qobuz".into(),
            source_type: "remote".into(),
            provider: "qobuz".into(),
            title: "Remote".into(),
            artist: "Artist".into(),
            available: true,
            ..Default::default()
        };
        store.upsert_album_with_tracks(&remote, &[]).unwrap();
        // Unavailable albums are never queued.
        store
            .upsert_album_with_tracks(&mk_album("local:gone", false), &[])
            .unwrap();

        let queued = store.list_albums_needing_enrichment(0, 10).unwrap();
        let ids: Vec<&str> = queued.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
        let mut local_ids = [ids[0], ids[1]];
        local_ids.sort();
        assert_eq!(local_ids, ["local:l1", "local:l2"], "local first: {ids:?}");
        assert_eq!(ids[2], "qobuz:r1");

        let limited = store.list_albums_needing_enrichment(0, 1).unwrap();
        assert_eq!(limited.len(), 1);
        assert!(limited[0].id.starts_with("local:"));
    }

    #[test]
    fn enrichment_status_gates_the_queue() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", true);
        store.upsert_album_with_tracks(&alb, &[]).unwrap();

        let now = 1_000_000;
        assert_eq!(
            store.list_albums_needing_enrichment(now, 10).unwrap().len(),
            1
        );

        // Matched albums leave the queue.
        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "matched".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            store
                .list_albums_needing_enrichment(now, 10)
                .unwrap()
                .is_empty()
        );

        // Errors retry once retry_after arrives; unmatched with no retry never retry.
        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "error".into(),
                    retry_after: now + 3600,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            store
                .list_albums_needing_enrichment(now, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .list_albums_needing_enrichment(now + 3600, 10)
                .unwrap()
                .len(),
            1
        );

        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "unmatched".into(),
                    retry_after: 0,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            store
                .list_albums_needing_enrichment(now + 999_999, 10)
                .unwrap()
                .is_empty()
        );

        // Reset flips error/unmatched rows back to pending so they re-enter the queue.
        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "error".into(),
                    retry_after: 0,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(store.reset_enrichment_for_retry(false).unwrap(), 1);
        assert_eq!(
            store.list_albums_needing_enrichment(now, 10).unwrap().len(),
            1
        );
    }

    #[test]
    fn enrichment_fills_empty_identifiers_without_overwriting() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut alb = mk_album("local:a1", true);
        alb.upc = "KEEP".into();
        let tr = Track {
            id: "local:t1".into(),
            album_id: "local:a1".into(),
            title: "So What".into(),
            isrc: "EXISTING".into(),
            available: true,
            ..Default::default()
        };
        store
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();

        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "matched".into(),
                    upc: "OVERRIDE".into(),
                    mb_release_id: "rel-1".into(),
                    mb_release_group_id: "rg-1".into(),
                    mb_artist_id: "art-1".into(),
                    album_genres: vec!["Jazz".into(), "  ".into(), "Cool".into()],
                    track_patches: vec![
                        TrackEnrichmentPatch {
                            track_id: "local:t1".into(),
                            isrc: "us-bn1-59-00001".into(),
                            ..Default::default()
                        },
                        TrackEnrichmentPatch {
                            track_id: "local:t1".into(),
                            isrc: "short".into(),
                            mb_recording_id: "rec-9".into(),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            )
            .unwrap();

        let got = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(
            got.upc, "KEEP",
            "existing identifiers are never overwritten"
        );
        assert_eq!(got.mb_release_id, "rel-1");
        assert_eq!(got.mb_release_group_id, "rg-1");
        assert_eq!(got.mb_artist_id, "art-1");

        let t = store.get_track("local:t1").unwrap().unwrap();
        assert_eq!(t.isrc, "EXISTING");
        assert_eq!(t.mb_recording_id, "rec-9");

        // Resolver genre tags are lowercased and replaced on re-apply.
        let tags = store.list_entity_tags("album", "local:a1").unwrap();
        let names: Vec<&str> = tags.iter().map(|t| t.tag.as_str()).collect();
        assert_eq!(names, ["cool", "jazz"]);

        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "matched".into(),
                    album_genres: vec!["Rock".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        let tags = store.list_entity_tags("album", "local:a1").unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].tag, "rock");
    }

    #[test]
    fn enrichment_stats_count_available_albums_by_status() {
        let store = LibraryStore::open(":memory:").unwrap();
        store
            .upsert_album_with_tracks(&mk_album("local:a1", true), &[])
            .unwrap();
        store
            .upsert_album_with_tracks(&mk_album("local:a2", true), &[])
            .unwrap();
        store
            .upsert_album_with_tracks(&mk_album("local:gone", false), &[])
            .unwrap();

        let stats = store.get_enrichment_stats().unwrap();
        assert_eq!(stats.total_albums, 2);
        assert_eq!(stats.pending_albums, 2);

        store
            .apply_album_enrichment(
                "local:a1",
                &AlbumEnrichmentUpdate {
                    status: "matched".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .apply_album_enrichment(
                "local:a2",
                &AlbumEnrichmentUpdate {
                    status: "error".into(),
                    ..Default::default()
                },
            )
            .unwrap();

        let stats = store.get_enrichment_stats().unwrap();
        assert_eq!(stats.total_albums, 2);
        assert_eq!(stats.matched_albums, 1);
        assert_eq!(stats.failed_albums, 1);
        assert_eq!(stats.pending_albums, 0);
    }
}
