use std::collections::HashMap;

use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{LibraryStore, SessionCredentials};
use crate::library::types::{LibraryError, Result};

#[derive(Debug, Clone)]
pub struct RecQobuzMapEntry {
    pub qobuz_id: String,
    pub payload_json: String,
    pub found: bool,
    pub updated_at: i64,
}

impl LibraryStore {
    pub fn get_pref(&self, key: &str) -> Result<Option<String>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let val: Option<String> = conn
            .query_row(
                "SELECT value FROM app_prefs WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_pref(&self, key: &str, value: &str) -> Result<()> {
        self.set_prefs(&[(key, value)])
    }

    pub(crate) fn set_prefs(&self, prefs: &[(&str, &str)]) -> Result<()> {
        if prefs.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        let now = Utc::now().timestamp();
        for &(key, value) in prefs {
            tx.execute(
                "INSERT INTO app_prefs(key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![key, value, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_pref(&self, key: &str) -> Result<()> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        conn.execute("DELETE FROM app_prefs WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn list_prefs(&self) -> Result<HashMap<String, String>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare("SELECT key, value FROM app_prefs")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            out.insert(k, v);
        }
        Ok(out)
    }

    pub(crate) fn commit_remote_session(
        &self,
        provider: &str,
        credentials: SessionCredentials<'_>,
        prefs: &[(&str, Option<&str>)],
        reset: bool,
    ) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;
        if reset {
            Self::set_provider_available_tx(&tx, provider, false)?;
            Self::clear_remote_playlists_tx(&tx, provider)?;
        }
        let now = Utc::now().timestamp();
        match credentials {
            SessionCredentials::Keep => (),
            SessionCredentials::Set(json) => {
                tx.execute(
                    "INSERT INTO provider_credentials(provider, data_json, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(provider) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
                    params![provider, json, now],
                )?;
            }
            SessionCredentials::Delete => {
                tx.execute(
                    "DELETE FROM provider_credentials WHERE provider = ?1",
                    [provider],
                )?;
            }
        }
        for &(key, value) in prefs {
            if let Some(value) = value {
                tx.execute(
                    "INSERT INTO app_prefs(key, value, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![key, value, now],
                )?;
            } else {
                tx.execute("DELETE FROM app_prefs WHERE key = ?1", [key])?;
            }
        }
        tx.commit()?;
        if reset {
            inner.generation += 1;
            inner.catalog_generation += 1;
        }
        Ok(())
    }

    pub fn get_provider_credentials<T: DeserializeOwned>(
        &self,
        provider: &str,
    ) -> Result<Option<T>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT data_json FROM provider_credentials WHERE provider = ?1",
                params![provider],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(None);
        };
        let v = serde_json::from_str(&raw)?;
        Ok(Some(v))
    }

    pub fn set_provider_credentials<T: Serialize>(&self, provider: &str, src: &T) -> Result<()> {
        let raw = serde_json::to_string(src)?;
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        conn.execute(
            "INSERT INTO provider_credentials(provider, data_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(provider) DO UPDATE SET data_json = excluded.data_json, updated_at = excluded.updated_at",
            params![provider, raw, now],
        )?;
        Ok(())
    }

    pub fn delete_provider_credentials(&self, provider: &str) -> Result<()> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        conn.execute(
            "DELETE FROM provider_credentials WHERE provider = ?1",
            params![provider],
        )?;
        Ok(())
    }

    pub fn get_rec_qobuz_map(
        &self,
        entity_type: &str,
        mbid: &str,
    ) -> Result<Option<RecQobuzMapEntry>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let row = conn
            .query_row(
                "SELECT qobuz_id, payload_json, found, updated_at
                 FROM rec_qobuz_map WHERE entity_type = ?1 AND mbid = ?2",
                params![entity_type, mbid],
                |r| {
                    Ok(RecQobuzMapEntry {
                        qobuz_id: r.get(0)?,
                        payload_json: r.get(1)?,
                        found: r.get::<_, i32>(2)? != 0,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn put_rec_qobuz_map(
        &self,
        entity_type: &str,
        mbid: &str,
        qobuz_id: &str,
        payload_json: &str,
        found: bool,
    ) -> Result<()> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let now = Utc::now().timestamp();
        conn.execute(
            "INSERT INTO rec_qobuz_map(entity_type, mbid, qobuz_id, payload_json, found, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(entity_type, mbid) DO UPDATE SET
                 qobuz_id = excluded.qobuz_id,
                 payload_json = excluded.payload_json,
                 found = excluded.found,
                 updated_at = excluded.updated_at",
            params![entity_type, mbid, qobuz_id, payload_json, i32::from(found), now],
        )?;
        Ok(())
    }
}
