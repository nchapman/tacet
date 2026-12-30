use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, Transaction, params};

use super::LibraryStore;
use crate::library::types::{LibraryError, Result, quality_rank, short_hash};

impl LibraryStore {
    pub fn set_primary_version(&self, album_id: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;

        let group_id: Option<String> = tx
            .query_row(
                "SELECT version_group_id FROM albums WHERE id = ?1",
                params![album_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(group_id) = group_id else {
            return Err(LibraryError::NotFound);
        };
        if !group_id.is_empty() {
            tx.execute(
                "UPDATE albums SET is_primary_override = 0 WHERE version_group_id = ?1",
                params![group_id],
            )?;
        }
        tx.execute(
            "UPDATE albums SET is_primary_override = 1 WHERE id = ?1",
            params![album_id],
        )?;
        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }

    pub fn group_versions(&self, album_ids: &[String]) -> Result<String> {
        let mut unique: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in album_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                unique.push(trimmed.to_string());
            }
        }
        if unique.len() < 2 {
            return Err(LibraryError::InvalidArgument(
                "at least 2 distinct albumIds are required".into(),
            ));
        }
        unique.sort();

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;

        let group_id = format!(
            "manual:{}",
            short_hash(&format!("manual:{}", unique.join(",")))
        );
        for id in &unique {
            let n = tx.execute(
                "UPDATE albums SET version_group_id = ?1, version_excluded = 0 WHERE id = ?2",
                params![group_id, id],
            )?;
            if n == 0 {
                return Err(LibraryError::NotFound);
            }
        }
        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(group_id)
    }

    pub fn ungroup_version(&self, album_id: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_mut().ok_or(LibraryError::NotFound)?;
        let tx = conn.transaction()?;

        let n = tx.execute(
            "UPDATE albums SET version_group_id = '', version_excluded = 1, is_primary_override = 0 WHERE id = ?1",
            params![album_id],
        )?;
        if n == 0 {
            return Err(LibraryError::NotFound);
        }
        recompute_versions_tx(&tx)?;
        tx.commit()?;
        inner.generation += 1;
        inner.catalog_generation += 1;
        Ok(())
    }
}

pub(super) fn recompute_versions_tx(tx: &Transaction<'_>) -> Result<()> {
    let mut all: Vec<VersionAlbRow> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, source_type, primary_format, max_bit_depth, max_sample_rate,
                    track_count, version_key, version_group_id, is_primary, (version_excluded OR is_partial),
                    is_primary_override, available
             FROM albums",
        )?;
        let rows = stmt.query_map([], |r| {
            let group_id: String = r.get(7)?;
            Ok(VersionAlbRow {
                id: r.get(0)?,
                source_type: r.get(1)?,
                format: r.get(2)?,
                bit_depth: r.get(3)?,
                sample_rate: r.get(4)?,
                track_count: r.get(5)?,
                version_key: r.get(6)?,
                orig_group_id: group_id.clone(),
                group_id,
                orig_primary: r.get::<_, i32>(8)? != 0,
                excluded: r.get::<_, i32>(9)? != 0,
                override_primary: r.get::<_, i32>(10)? != 0,
                available: r.get::<_, i32>(11)? != 0,
            })
        })?;
        for r in rows {
            all.push(r?);
        }
    }

    let mut key_counts: HashMap<String, usize> = HashMap::new();
    for r in &all {
        if r.excluded || r.group_id.starts_with("manual:") || r.version_key.is_empty() {
            continue;
        }
        *key_counts.entry(r.version_key.clone()).or_insert(0) += 1;
    }

    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, r) in all.iter_mut().enumerate() {
        if r.excluded {
            r.group_id.clear();
        } else if !r.group_id.starts_with("manual:") {
            if !r.version_key.is_empty()
                && key_counts.get(&r.version_key).copied().unwrap_or(0) >= 2
            {
                r.group_id = format!("auto:{}", short_hash(&format!("vgroup:{}", r.version_key)));
            } else {
                r.group_id.clear();
            }
        }
        if !r.group_id.is_empty() {
            groups.entry(r.group_id.clone()).or_default().push(i);
        }
    }

    let mut is_primary = vec![true; all.len()];
    for indices in groups.values() {
        if indices.len() < 2 {
            for &idx in indices {
                all[idx].group_id.clear();
                is_primary[idx] = true;
            }
            continue;
        }
        let mut best_idx = indices[0];
        for &idx in &indices[1..] {
            if is_better_primary(&all[idx], &all[best_idx]) {
                best_idx = idx;
            }
        }
        for &idx in indices {
            is_primary[idx] = idx == best_idx;
        }
    }

    let mut stmt = None;
    for (i, r) in all.iter().enumerate() {
        if r.group_id == r.orig_group_id && is_primary[i] == r.orig_primary {
            continue;
        }
        if stmt.is_none() {
            stmt = Some(tx.prepare(
                "UPDATE albums SET version_group_id = ?1, is_primary = ?2 WHERE id = ?3",
            )?);
        }
        if let Some(s) = stmt.as_mut() {
            s.execute(params![r.group_id, if is_primary[i] { 1 } else { 0 }, r.id])?;
        }
    }
    Ok(())
}

fn is_better_primary(a: &VersionAlbRow, b: &VersionAlbRow) -> bool {
    if a.available != b.available {
        return a.available;
    }
    if a.override_primary != b.override_primary {
        return a.override_primary;
    }
    let ra = quality_rank(&a.format, a.bit_depth, a.sample_rate, &a.source_type);
    let rb = quality_rank(&b.format, b.bit_depth, b.sample_rate, &b.source_type);
    if ra != rb {
        return ra > rb;
    }
    if a.track_count != b.track_count {
        return a.track_count > b.track_count;
    }
    a.id < b.id
}

struct VersionAlbRow {
    id: String,
    source_type: String,
    format: String,
    bit_depth: i32,
    sample_rate: i32,
    track_count: i32,
    version_key: String,
    group_id: String,
    orig_group_id: String,
    orig_primary: bool,
    excluded: bool,
    override_primary: bool,
    available: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::types::{Album, SOURCE_LOCAL, SOURCE_TYPE_LOCAL};

    fn seed_editions(store: &LibraryStore) {
        let hi_res = Album {
            id: "local:v1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Kind of Blue".into(),
            artist: "Miles Davis".into(),
            primary_format: "FLAC".into(),
            max_bit_depth: 24,
            max_sample_rate: 96_000,
            available: true,
            ..Default::default()
        };
        let mp3 = Album {
            id: "local:v2".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Kind of Blue (2011 Remaster)".into(),
            artist: "Miles Davis".into(),
            primary_format: "MP3".into(),
            max_bit_depth: 16,
            max_sample_rate: 44_100,
            available: true,
            ..Default::default()
        };
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[hi_res, mp3], &[], true)
            .unwrap();
    }

    #[test]
    fn duplicate_editions_auto_group_and_highest_quality_is_primary() {
        let store = LibraryStore::open(":memory:").unwrap();
        seed_editions(&store);

        let v1 = store.get_album("local:v1").unwrap().unwrap();
        assert!(!v1.version_group_id.is_empty());
        assert!(v1.version_group_id.starts_with("auto:"));
        assert_eq!(v1.version_count, 2);
        assert_eq!(v1.versions.len(), 2);
        // Primary edition is listed first and is the FLAC hi-res row.
        assert_eq!(v1.versions[0].id, "local:v1");
        assert!(v1.versions[0].is_primary);
        assert!(v1.is_primary);

        let v2 = store.get_album("local:v2").unwrap().unwrap();
        assert_eq!(v2.version_group_id, v1.version_group_id);
        assert!(!v2.is_primary);
    }

    #[test]
    fn single_edition_is_not_grouped() {
        let store = LibraryStore::open(":memory:").unwrap();
        let solo = Album {
            id: "local:s1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Blue Train".into(),
            artist: "John Coltrane".into(),
            available: true,
            ..Default::default()
        };
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[solo], &[], true)
            .unwrap();

        let got = store.get_album("local:s1").unwrap().unwrap();
        assert!(got.version_group_id.is_empty());
        assert!(got.is_primary);
        assert_eq!(got.version_count, 1);
        assert!(got.versions.is_empty());
    }

    #[test]
    fn group_versions_requires_two_distinct_ids() {
        let store = LibraryStore::open(":memory:").unwrap();
        assert!(matches!(
            store.group_versions(&[]),
            Err(LibraryError::InvalidArgument(_))
        ));
        assert!(matches!(
            store.group_versions(&["local:a1".into()]),
            Err(LibraryError::InvalidArgument(_))
        ));
        // Duplicates (including whitespace variants) collapse to one distinct id.
        assert!(matches!(
            store.group_versions(&["local:a1".into(), " local:a1 ".into()]),
            Err(LibraryError::InvalidArgument(_))
        ));
    }

    #[test]
    fn manual_group_is_order_stable_and_ungroup_clears_it() {
        let store = LibraryStore::open(":memory:").unwrap();
        let a1 = Album {
            id: "local:g1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Kind of Blue".into(),
            artist: "Miles Davis".into(),
            available: true,
            ..Default::default()
        };
        let a2 = Album {
            id: "local:g2".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Relaxing at the Club Seville".into(),
            artist: "Miles Davis".into(),
            available: true,
            ..Default::default()
        };
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, &[a1, a2], &[], true)
            .unwrap();

        let group_ab = store
            .group_versions(&["local:g1".into(), "local:g2".into()])
            .unwrap();
        assert!(group_ab.starts_with("manual:"));
        // Same set in reverse order yields the same group id.
        let group_ba = store
            .group_versions(&["local:g2".into(), "local:g1".into()])
            .unwrap();
        assert_eq!(group_ab, group_ba);

        let g1 = store.get_album("local:g1").unwrap().unwrap();
        assert_eq!(g1.version_group_id, group_ab);
        assert_eq!(g1.version_count, 2);
        assert_eq!(g1.versions.len(), 2);

        // Unknown album id is rejected.
        assert!(matches!(
            store.group_versions(&["local:g1".into(), "local:missing".into()]),
            Err(LibraryError::NotFound)
        ));

        store.ungroup_version("local:g1").unwrap();
        let g1 = store.get_album("local:g1").unwrap().unwrap();
        assert!(g1.version_group_id.is_empty());
        assert_eq!(g1.version_count, 1);
        assert!(g1.versions.is_empty());

        assert!(matches!(
            store.ungroup_version("local:missing"),
            Err(LibraryError::NotFound)
        ));
    }

    #[test]
    fn set_primary_version_overrides_quality_pick() {
        let store = LibraryStore::open(":memory:").unwrap();
        seed_editions(&store);
        assert!(store.get_album("local:v1").unwrap().unwrap().is_primary);

        store.set_primary_version("local:v2").unwrap();
        let v1 = store.get_album("local:v1").unwrap().unwrap();
        assert!(!v1.is_primary);
        assert_eq!(v1.versions[0].id, "local:v2");
        assert!(v1.versions[0].is_primary);
        assert!(store.get_album("local:v2").unwrap().unwrap().is_primary);

        assert!(matches!(
            store.set_primary_version("local:missing"),
            Err(LibraryError::NotFound)
        ));
    }
}
