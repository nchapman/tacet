//! Cross-source identities are independent of search ranking and page size.
//! Index only available media, including non-primary versions, and never use
//! the fuzzy substitution rules intended for playback recommendations.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::Connection;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::library::scanner::normalize_upc;
use crate::library::{Album, Catalog, LibraryError, Result, Track, normalize_isrc};

// Fold Latin accents but keep marks in other scripts (e.g. Japanese dakuten),
// punctuation, word boundaries, and parenthesized edition/version information.
pub(crate) fn key(text: &str) -> String {
    let mut latin = false;
    let mut out = String::new();
    for c in text.nfd() {
        if is_combining_mark(c) {
            if latin {
                continue;
            }
        } else {
            latin = c.is_ascii_alphabetic();
        }
        out.extend(c.to_lowercase());
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
pub(crate) struct SearchIdentity {
    artist_ids: HashSet<i64>,
    artist_names: HashSet<String>,
    known_artists: HashMap<String, Option<i64>>,
    albums: MediaIndex,
    tracks: MediaIndex,
}

#[derive(Default)]
struct MediaIndex {
    provider_ids: HashSet<String>,
    codes: HashSet<String>,
    by_name: HashMap<(String, String), Vec<Edition>>,
}

struct Edition {
    artist_id: i64,
    has_code: bool,
    year: i32,
    track_count: i32,
    duration: i32,
    album: String,
}

impl MediaIndex {
    fn contains(&self, id: &str, code: &str, artist: &str, title: &str, edition: Edition) -> bool {
        if self.provider_ids.contains(id) || self.codes.contains(code) {
            return true;
        }
        let pair = (key(artist), key(title));
        self.by_name.get(&pair).is_some_and(|rows| {
            rows.iter().any(|row| {
                // Both codes are known and the index didn't match: distinct editions.
                !(row.has_code && edition.has_code)
                    && (row.artist_id == 0
                        || edition.artist_id == 0
                        || row.artist_id == edition.artist_id)
                    && (row.year == 0 || edition.year == 0 || row.year == edition.year)
                    && (row.track_count == 0
                        || edition.track_count == 0
                        || row.track_count == edition.track_count)
                    && (row.duration == 0
                        || edition.duration == 0
                        || row.duration.abs_diff(edition.duration) <= 2)
                    && (row.album.is_empty()
                        || edition.album.is_empty()
                        || row.album == edition.album)
            })
        })
    }
}

impl SearchIdentity {
    fn load(conn: &Connection) -> Result<Self> {
        let mut index = Self::default();
        const ALBUMS: &str = "SELECT artist, qobuz_artist_id, title, upc, year, duration_sec, track_count, '',
                 CASE WHEN provider = 'qobuz' THEN COALESCE(NULLIF(external_id, ''), substr(id, 7)) END
                 FROM albums WHERE available = 1 AND is_partial = 0";
        const TRACKS: &str = "SELECT artist, qobuz_artist_id, title, isrc, year, duration_sec, 0, album,
                 CASE WHEN qobuz_track_id > 0 THEN CAST(qobuz_track_id AS TEXT)
                      WHEN provider = 'qobuz' THEN COALESCE(NULLIF(external_id, ''), substr(id, 7)) END
                 FROM tracks WHERE available = 1";
        for (media, sql, albums) in [
            (&mut index.albums, ALBUMS, true),
            (&mut index.tracks, TRACKS, false),
        ] {
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let artist = key(&row.get::<_, String>(0)?);
                let artist_id: i64 = row.get(1)?;
                // The local artists rail is album-based, not every guest performer.
                if albums && !artist.is_empty() {
                    if artist_id > 0 {
                        index.artist_ids.insert(artist_id);
                        let known = index
                            .known_artists
                            .entry(artist.clone())
                            .or_insert(Some(artist_id));
                        if *known != Some(artist_id) {
                            *known = None;
                        }
                    } else {
                        index.artist_names.insert(artist.clone());
                    }
                }
                let code: String = row.get(3)?;
                let code = if albums {
                    normalize_upc(&code)
                } else {
                    normalize_isrc(&code)
                };
                let has_code = !code.is_empty();
                if has_code {
                    media.codes.insert(code);
                }
                if let Some(id) = row.get::<_, Option<String>>(8)? {
                    // A different Qobuz id must never match on text alone.
                    media.provider_ids.insert(id);
                    continue;
                }
                let title = key(&row.get::<_, String>(2)?);
                if !artist.is_empty() && !title.is_empty() {
                    media
                        .by_name
                        .entry((artist, title))
                        .or_default()
                        .push(Edition {
                            artist_id,
                            has_code,
                            year: row.get(4)?,
                            duration: row.get(5)?,
                            track_count: row.get(6)?,
                            album: key(&row.get::<_, String>(7)?),
                        });
                }
            }
        }
        Ok(index)
    }

    pub(crate) fn artist_id(&self, name: &str) -> Option<i64> {
        self.known_artists.get(&key(name)).copied().flatten()
    }

    pub(crate) fn artist(&self, id: i64, name: &str) -> bool {
        let name = key(name);
        self.artist_ids.contains(&id)
            || (!self.known_artists.contains_key(&name) && self.artist_names.contains(&name))
    }

    pub(crate) fn additional_albums(&self, albums: &mut Vec<Album>, limit: usize) {
        let mut ids = HashSet::new();
        let mut upcs = HashSet::new();
        albums.retain(|a| {
            let code = normalize_upc(&a.upc);
            ids.insert(a.id.clone())
                && !self.album(a, &code)
                && (code.is_empty() || upcs.insert(code))
        });
        albums.truncate(limit);
    }

    fn album(&self, a: &Album, code: &str) -> bool {
        a.in_library
            || self.albums.contains(
                &a.external_id,
                code,
                &a.artist,
                &a.title,
                Edition {
                    artist_id: a.qobuz_artist_id,
                    has_code: !code.is_empty(),
                    year: a.year,
                    duration: a.duration_sec,
                    track_count: a.track_count,
                    album: String::new(),
                },
            )
    }

    pub(crate) fn track(&self, t: &Track, code: &str) -> bool {
        t.in_library
            || self.tracks.contains(
                &t.external_id,
                code,
                &t.artist,
                &t.title,
                Edition {
                    artist_id: t.qobuz_artist_id,
                    has_code: !code.is_empty(),
                    year: t.year,
                    duration: t.duration_sec,
                    track_count: 0,
                    album: key(&t.album),
                },
            )
    }
}

impl Catalog {
    pub(crate) fn search_identity(&self) -> Result<Arc<SearchIdentity>> {
        let mut inner = self.store.inner.lock().unwrap_or_else(|e| e.into_inner());
        let generation = inner.catalog_generation;
        if let Some((cached, index)) = &inner.search_identity
            && *cached == generation
        {
            return Ok(Arc::clone(index));
        }
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let index = Arc::new(SearchIdentity::load(conn)?);
        inner.search_identity = Some((generation, Arc::clone(&index)));
        Ok(index)
    }

    // Playlist imports and sync don't advance the media catalog generation.
    pub(crate) fn qobuz_playlist_ids(&self) -> Result<HashSet<i64>> {
        let inner = self.store.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT external_id FROM playlists WHERE source IN ('local', 'qobuz') AND external_id != ''",
        )?;
        let mut ids = HashSet::new();
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            if let Ok(id) = row?.parse() {
                ids.insert(id);
            }
        }
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_identity_prefers_identifiers_and_refreshes_after_changes() {
        let catalog = Catalog::new_in_memory(vec![]);
        let album = Album {
            id: "local:one".into(),
            source: "local".into(),
            title: "が".into(),
            artist: "Beyoncé".into(),
            upc: "0123456789012".into(),
            qobuz_artist_id: 12,
            year: 2010,
            available: true,
            ..Default::default()
        };
        catalog
            .store()
            .upsert_album_with_tracks(&album, &[])
            .unwrap();
        let index = catalog.search_identity().unwrap();
        assert_eq!(index.artist_id("BEYONCE"), Some(12));
        assert!(index.artist(12, "Alias"));
        assert!(!index.artist(13, "Beyonce"));
        let remote = Album {
            artist: "Beyonce".into(),
            title: "が".into(),
            ..Default::default()
        };
        assert!(index.album(&remote, ""));
        assert!(index.album(&Album::default(), "123456789012"));
        assert!(!index.album(&remote, "123456789013"));
        assert!(!index.album(
            &Album {
                year: 2020,
                ..remote.clone()
            },
            ""
        ));
        assert!(!index.album(
            &Album {
                title: "か".into(),
                ..remote.clone()
            },
            ""
        ));
        assert!(!index.album(
            &Album {
                qobuz_artist_id: 13,
                ..remote.clone()
            },
            ""
        ));
        catalog.store().delete_album(&album.id).unwrap();
        assert!(!catalog.search_identity().unwrap().album(&remote, ""));
    }

    #[test]
    fn search_identity_preserves_different_provider_editions() {
        let catalog = Catalog::new_in_memory(vec![]);
        let album = Album {
            id: "qobuz:a".into(),
            external_id: "a".into(),
            source: "qobuz".into(),
            title: "Live".into(),
            artist: "Band".into(),
            available: true,
            ..Default::default()
        };
        catalog
            .store()
            .upsert_album_with_tracks(&album, &[])
            .unwrap();
        let index = catalog.search_identity().unwrap();
        let mut candidates = vec![
            Album {
                title: "Retitled".into(),
                ..album.clone()
            },
            Album {
                id: "qobuz:b".into(),
                external_id: "b".into(),
                ..album
            },
        ];
        index.additional_albums(&mut candidates, 1);
        assert_eq!(candidates[0].id, "qobuz:b");
    }
}
