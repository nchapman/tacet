use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::LibraryStore;
use crate::library::types::{LibraryError, Result};

/// Per-device management settings, persisted in the `device_settings` table and
/// keyed by **stable device identity** (see `Manager::device_identity`), not the
/// transient zone id. All user-facing overrides live here so a device keeps its
/// hidden/private/name/icon/quality across protocol-projection swaps and reboots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSettings {
    pub id: String,
    pub hidden: bool,
    pub private: bool,
    /// User name override; `None` = use the server-derived name.
    pub name: Option<String>,
    /// User icon key (from the fixed picker set); `None` = use derived icon.
    pub icon: Option<String>,
    /// Per-device preferred audio quality string; `None` = default.
    pub audio_quality: Option<String>,
    pub last_seen: i64,
    pub updated_at: i64,
    /// Derived renderer name at hide time, never a user override.
    #[serde(skip)]
    pub last_known_name: Option<String>,
}

impl DeviceSettings {
    pub fn new(id: String) -> Self {
        Self {
            id,
            hidden: false,
            private: false,
            name: None,
            icon: None,
            audio_quality: None,
            last_seen: 0,
            updated_at: 0,
            last_known_name: None,
        }
    }
}

impl LibraryStore {
    pub fn list_device_settings(&self) -> Result<Vec<DeviceSettings>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT id, hidden, private, name, icon, audio_quality, last_seen, updated_at, last_known_name
             FROM device_settings",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(DeviceSettings {
                id: r.get(0)?,
                hidden: r.get::<_, i64>(1)? != 0,
                private: r.get::<_, i64>(2)? != 0,
                name: r.get(3)?,
                icon: r.get(4)?,
                audio_quality: r.get(5)?,
                last_seen: r.get(6)?,
                updated_at: r.get(7)?,
                last_known_name: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_device_settings(&self, id: &str) -> Result<Option<DeviceSettings>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let row = conn
            .query_row(
                "SELECT id, hidden, private, name, icon, audio_quality, last_seen, updated_at, last_known_name
                 FROM device_settings WHERE id = ?1",
                params![id],
                |r| {
                    Ok(DeviceSettings {
                        id: r.get(0)?,
                        hidden: r.get::<_, i64>(1)? != 0,
                        private: r.get::<_, i64>(2)? != 0,
                        name: r.get(3)?,
                        icon: r.get(4)?,
                        audio_quality: r.get(5)?,
                        last_seen: r.get(6)?,
                        updated_at: r.get(7)?,
                        last_known_name: r.get(8)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Insert or fully overwrite the row for `s.id`, stamping `updated_at`.
    pub fn upsert_device_settings(&self, s: &DeviceSettings) -> Result<DeviceSettings> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        conn.execute(
            "INSERT INTO device_settings(id, hidden, private, name, icon, audio_quality, last_seen, updated_at, last_known_name)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                 hidden = excluded.hidden,
                 private = excluded.private,
                 name = excluded.name,
                 icon = excluded.icon,
                 audio_quality = excluded.audio_quality,
                 last_seen = excluded.last_seen,
                 updated_at = excluded.updated_at,
                 last_known_name = excluded.last_known_name",
            params![
                s.id,
                i64::from(s.hidden),
                i64::from(s.private),
                s.name,
                s.icon,
                s.audio_quality,
                s.last_seen,
                now,
                s.last_known_name,
            ],
        )?;
        let mut saved = s.clone();
        saved.updated_at = now;
        Ok(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_hidden_row_survives_last_known_name_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("library.db");
        let path = db.to_str().unwrap();
        drop(LibraryStore::open(path).unwrap());
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch("ALTER TABLE device_settings DROP COLUMN last_known_name;
            DELETE FROM schema_migrations WHERE version = 9;
            PRAGMA user_version = 8;
            INSERT INTO device_settings(id, hidden, private, name, icon, audio_quality, last_seen, updated_at)
            VALUES ('legacy', 1, 1, 'Office', 'tv', 'wav', 10, 20);").unwrap();
        drop(conn);

        let store = LibraryStore::open(path).unwrap();
        let row = store.get_device_settings("legacy").unwrap().unwrap();
        assert!(row.hidden && row.private);
        assert_eq!(row.name.as_deref(), Some("Office"));
        assert_eq!(row.icon.as_deref(), Some("tv"));
        assert_eq!(row.audio_quality.as_deref(), Some("wav"));
        assert_eq!((row.last_seen, row.updated_at), (10, 20));
        assert_eq!(row.last_known_name, None);
    }

    #[test]
    fn device_settings_round_trip_and_overwrite() {
        let store = LibraryStore::open(":memory:").unwrap();
        assert!(store.list_device_settings().unwrap().is_empty());

        let mut s = DeviceSettings::new("udn:abc".into());
        s.name = Some("Kitchen".into());
        s.hidden = true;
        let saved = store.upsert_device_settings(&s).unwrap();
        assert!(saved.updated_at > 0);

        let got = store.get_device_settings("udn:abc").unwrap().unwrap();
        assert_eq!(got.name.as_deref(), Some("Kitchen"));
        assert!(got.hidden && !got.private);

        // Full overwrite: toggling private off keeps other fields we re-send.
        let mut s2 = got.clone();
        s2.private = true;
        s2.name = None;
        store.upsert_device_settings(&s2).unwrap();
        let got2 = store.get_device_settings("udn:abc").unwrap().unwrap();
        assert!(got2.private && got2.hidden);
        assert_eq!(got2.name, None);

        assert_eq!(store.list_device_settings().unwrap().len(), 1);
    }
}
