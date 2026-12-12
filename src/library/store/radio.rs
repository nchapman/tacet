use std::collections::HashMap;

use chrono::Utc;
use rusqlite::params;
use serde::Serialize;

use super::{LibraryError, LibraryStore, Result};

const MAX_RECENT: usize = 30;

#[derive(Debug, Default, Serialize)]
pub(crate) struct RadioLibrary {
    pub favorites: Vec<String>,
    pub recent: Vec<String>,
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
            // A shared Radio Browser record cannot safely identify a rename.
            self.by_uuid
                .entry(uuid.into())
                .and_modify(|id| *id = None)
                .or_insert_with(|| Some(id.into()));
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }
}

pub(crate) enum FavoriteChange {
    Save(String),
    Remove(String),
}

impl LibraryStore {
    pub(crate) fn record_radio_start(
        &self,
        id: &str,
        uuid: Option<&str>,
        started_at: i64,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        // Blocking workers may finish out of order across zones.
        tx.execute(
            "INSERT INTO radio_library(kind, station_id, station_uuid, added_at) VALUES ('recent', ?1, ?2, ?3)
             ON CONFLICT(kind, station_id) DO UPDATE SET added_at = excluded.added_at, station_uuid = excluded.station_uuid
             WHERE excluded.added_at > added_at",
            params![id, uuid, started_at],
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
            let mut stmt = tx.prepare("SELECT kind, station_id FROM radio_library ORDER BY kind, added_at DESC, rowid DESC")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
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
        "SELECT kind, station_id, station_uuid FROM radio_library WHERE station_uuid IS NOT NULL",
    )?;
    let mut rows = stmt.query([])?;
    let mut renamed = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(1)?;
        if !index.contains(&id)
            && let Some(Some(new_id)) = index.by_uuid.get(&row.get::<_, String>(2)?)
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
                .record_radio_start(&n.to_string(), None, n as i64)
                .unwrap();
        }
        store.record_radio_start("1", None, 100).unwrap();
        store.record_radio_start("1", None, 1).unwrap();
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
    fn radio_library_repairs_only_unambiguous_missing_ids() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut old = StationIndex::default();
        old.insert("old", Some("stable"));
        store
            .radio_library(&old, Some(FavoriteChange::Save("old".into())))
            .unwrap();
        store.record_radio_start("old", Some("stable"), 1).unwrap();
        let mut ambiguous = StationIndex::default();
        ambiguous.insert("one", Some("stable"));
        ambiguous.insert("two", Some("stable"));
        assert_eq!(
            store.radio_library(&ambiguous, None).unwrap().favorites,
            ["old"]
        );
        let mut new = StationIndex::default();
        new.insert("new", Some("stable"));
        store.record_radio_start("new", Some("stable"), 2).unwrap();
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
