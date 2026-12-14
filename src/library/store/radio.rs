use std::collections::HashMap;

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::{LibraryError, LibraryStore, Result};

const MAX_RECENT: usize = 30;

#[derive(Debug, Default, Serialize)]
pub(crate) struct RadioLibrary {
    pub favorites: Vec<String>,
    pub recent: Vec<String>,
    // Private snapshots may contain stream URLs. Only the API's display projection is public.
    #[serde(skip)]
    pub directory_entries: HashMap<String, String>,
}

#[derive(Default)]
pub(crate) struct StationIndex {
    by_id: HashMap<String, Option<String>>,
    by_uuid: HashMap<String, Option<String>>,
}

impl StationIndex {
    pub fn insert(&mut self, id: &str, uuid: Option<&str>) {
        self.by_id.insert(id.into(), uuid.map(str::to_owned));
        if let Some(uuid) = uuid {
            self.alias(id, uuid);
        }
    }

    pub fn alias(&mut self, id: &str, uuid: &str) {
        // A shared Radio Browser record cannot safely identify a rename.
        self.by_uuid
            .entry(uuid.to_ascii_lowercase())
            .and_modify(|owner| {
                if owner.as_deref() != Some(id) {
                    *owner = None;
                }
            })
            .or_insert_with(|| Some(id.into()));
    }

    pub fn owner(&self, uuid: &str) -> Option<&str> {
        self.by_uuid.get(&uuid.to_ascii_lowercase())?.as_deref()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }
}

pub(crate) enum FavoriteChange {
    Save(String),
    SaveDirectory {
        id: String,
        uuid: String,
        entry: String,
    },
    Remove(String),
}

impl LibraryStore {
    pub(crate) fn radio_directory_entry(&self, id: &str) -> Result<Option<String>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        Ok(conn.query_row(
            "SELECT directory_entry FROM radio_library WHERE station_id = ?1 AND directory_entry IS NOT NULL
             ORDER BY added_at DESC LIMIT 1",
            [id],
            |row| row.get(0),
        ).optional()?)
    }

    pub(crate) fn record_radio_start(
        &self,
        id: &str,
        uuid: Option<&str>,
        started_at: i64,
        entry: Option<&str>,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        // Blocking workers may finish out of order across zones.
        tx.execute(
            "INSERT INTO radio_library(kind, station_id, station_uuid, added_at, directory_entry) VALUES ('recent', ?1, ?2, ?3, ?4)
             ON CONFLICT(kind, station_id) DO UPDATE SET added_at = excluded.added_at,
                station_uuid = excluded.station_uuid, directory_entry = excluded.directory_entry
             WHERE excluded.added_at > added_at",
            params![id, uuid, started_at, entry],
        )?;
        tx.execute(
            "DELETE FROM radio_library WHERE rowid IN (
                SELECT rowid FROM radio_library WHERE kind = 'recent'
                ORDER BY added_at DESC, rowid DESC LIMIT -1 OFFSET ?1)",
            [MAX_RECENT],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn radio_library(
        &self,
        index: &StationIndex,
        change: Option<FavoriteChange>,
    ) -> Result<RadioLibrary> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        if !index.by_uuid.is_empty() {
            reconcile_ids(&tx, index, change.as_ref())?;
        }
        match change {
            Some(FavoriteChange::Save(id)) => {
                if let Some(uuid) = index.by_id.get(&id) {
                    tx.execute(
                        "INSERT INTO radio_library(kind, station_id, station_uuid, added_at) VALUES ('favorite', ?1, ?2, ?3)
                         ON CONFLICT(kind, station_id) DO NOTHING",
                        params![id, uuid, Utc::now().timestamp_micros()],
                    )?;
                }
            }
            Some(FavoriteChange::SaveDirectory { id, uuid, entry }) => {
                tx.execute(
                    "INSERT INTO radio_library(kind, station_id, station_uuid, added_at, directory_entry)
                     VALUES ('favorite', ?1, ?2, ?3, ?4)
                     ON CONFLICT(kind, station_id) DO UPDATE SET directory_entry = excluded.directory_entry",
                    params![id, uuid, Utc::now().timestamp_micros(), entry],
                )?;
            }
            Some(FavoriteChange::Remove(id)) => {
                tx.execute(
                    "DELETE FROM radio_library WHERE kind = 'favorite' AND station_id = ?1",
                    [id],
                )?;
            }
            None => {}
        }
        let mut library = RadioLibrary::default();
        {
            let mut stmt = tx.prepare("SELECT kind, station_id, directory_entry FROM radio_library ORDER BY kind, added_at DESC, rowid DESC")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(entry) = row.get(2)? {
                    library.directory_entries.insert(row.get(1)?, entry);
                }
                if row.get::<_, String>(0)? == "favorite" {
                    library.favorites.push(row.get(1)?);
                } else {
                    library.recent.push(row.get(1)?);
                }
            }
        }
        tx.commit()?;
        Ok(library)
    }
}

fn reconcile_ids(
    tx: &rusqlite::Transaction<'_>,
    index: &StationIndex,
    change: Option<&FavoriteChange>,
) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT kind, station_id, station_uuid FROM radio_library WHERE station_uuid IS NOT NULL AND directory_entry IS NULL",
    )?;
    let mut rows = stmt.query([])?;
    let mut renamed = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(1)?;
        if !index.contains(&id)
            && let Some(new_id) = index.owner(&row.get::<_, String>(2)?)
        {
            let kind: String = row.get(0)?;
            // DELETE can address either the old or the new ID.
            if kind == "favorite"
                && matches!(change, Some(FavoriteChange::Remove(old)) if *old == id)
            {
                continue;
            }
            renamed.push((kind, id, new_id));
        }
    }
    for (kind, old, new) in renamed {
        tx.execute(
            "INSERT INTO radio_library(kind, station_id, station_uuid, added_at)
             SELECT kind, ?3, station_uuid, added_at FROM radio_library WHERE kind = ?1 AND station_id = ?2
             ON CONFLICT(kind, station_id) DO UPDATE SET added_at = MAX(added_at, excluded.added_at)",
            params![kind, old, new],
        )?;
        tx.execute(
            "DELETE FROM radio_library WHERE kind = ?1 AND station_id = ?2",
            params![kind, old],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_library_persists_bounded_recents_and_idempotent_favorites() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        let path = db.to_str().unwrap();
        let mut index = StationIndex::default();
        let store = LibraryStore::open(path).unwrap();
        for id in ["a", "b", "a"] {
            index.insert(id, None);
            store
                .radio_library(&index, Some(FavoriteChange::Save(id.into())))
                .unwrap();
        }
        for n in 0..=MAX_RECENT {
            store
                .record_radio_start(&n.to_string(), None, n as i64, None)
                .unwrap();
        }
        store.record_radio_start("1", None, 100, None).unwrap();
        store.record_radio_start("1", None, 1, None).unwrap();
        drop(store);
        let reopened = LibraryStore::open(path).unwrap();
        let library = reopened.radio_library(&index, None).unwrap();
        assert_eq!(library.favorites, ["b", "a"]);
        assert_eq!(library.recent.len(), MAX_RECENT);
        assert_eq!(library.recent[0], "1");
        assert_eq!(library.recent[1], MAX_RECENT.to_string());
        assert_eq!(library.recent.last().unwrap(), "2");
    }

    #[test]
    fn a_catalog_alias_does_not_discard_a_saved_directory_snapshot() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut index = StationIndex::default();
        let save = FavoriteChange::SaveDirectory {
            id: "rb-old".into(),
            uuid: "old".into(),
            entry: "snapshot".into(),
        };
        store.radio_library(&index, Some(save)).unwrap();
        index.insert("tacet-new", Some("new"));
        index.alias("tacet-new", "old");
        let library = store.radio_library(&index, None).unwrap();
        assert_eq!(library.favorites, ["rb-old"]);
        assert_eq!(library.directory_entries["rb-old"], "snapshot");
    }

    #[test]
    fn radio_library_repairs_only_unambiguous_missing_ids() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut old = StationIndex::default();
        old.insert("old", Some("stable"));
        store
            .radio_library(&old, Some(FavoriteChange::Save("old".into())))
            .unwrap();
        store
            .record_radio_start("old", Some("stable"), 1, None)
            .unwrap();
        let mut ambiguous = StationIndex::default();
        ambiguous.insert("one", Some("stable"));
        ambiguous.insert("two", Some("stable"));
        assert_eq!(
            store.radio_library(&ambiguous, None).unwrap().favorites,
            ["old"]
        );
        let mut new = StationIndex::default();
        new.insert("new", Some("stable"));
        store
            .record_radio_start("new", Some("stable"), 2, None)
            .unwrap();
        let library = store.radio_library(&new, None).unwrap();
        assert_eq!(library.favorites, ["new"]);
        assert_eq!(library.recent, ["new"]);
        assert_eq!(
            store
                .radio_library(&StationIndex::default(), None)
                .unwrap()
                .favorites,
            ["new"]
        );
    }
}
