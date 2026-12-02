//! Entity resolution helpers mapping `Catalog` tracks, albums, and artists onto `tacet-rec`
//! embedding row indices (tier 0 MBID → tier 1 ISRC/UPC → tier 2 exact/normalized name).

use std::collections::HashMap;

use tacet_rec::RecommenderEngine;

use crate::library::{Album, AlbumFilter, Catalog, SOURCE_TYPE_LOCAL, Track, normalize_isrc};

use super::fusion::norm_key;

/// Confidence assigned to each resolution tier (`conf_cand` / `conf_seed`).
pub const CONF_TIER0_MBID: f32 = 1.00;
pub const CONF_TIER1_CODE: f32 = 0.95; // ISRC / UPC
pub const CONF_TIER2_FUZZY: f32 = 0.80; // artist+title / exact artist name

/// Resolves any track (local or Qobuz) to `(canonical_mbid, row_idx, confidence)`.
pub fn resolve_track_row(engine: &RecommenderEngine, t: &Track) -> Option<(String, usize, f32)> {
    if !t.mb_recording_id.trim().is_empty()
        && let Some((mbid, idx)) = engine.resolve_track_index(t.mb_recording_id.trim())
    {
        return Some((mbid, idx, CONF_TIER0_MBID));
    }
    let isrc = normalize_isrc(&t.isrc);
    if !isrc.is_empty()
        && let Some((mbid, idx)) = engine.resolve_track_index(&isrc)
    {
        return Some((mbid, idx, CONF_TIER1_CODE));
    }
    let artist = t.artist.trim();
    let title = t.title.trim();
    if !artist.is_empty() && !title.is_empty() {
        let query = format!("{artist} - {title}");
        if let Some((mbid, idx)) = engine.resolve_track_index(&query) {
            return Some((mbid, idx, CONF_TIER2_FUZZY));
        }
    }
    None
}

fn try_resolve_barcode(engine: &RecommenderEngine, raw: &str) -> Option<(String, usize)> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 8 {
        return None;
    }
    if let Some(hit) = engine.resolve_album_index(&digits) {
        return Some(hit);
    }
    if digits.len() == 13
        && let Some(stripped) = digits.strip_prefix('0')
        && let Some(hit) = engine.resolve_album_index(stripped)
    {
        return Some(hit);
    }
    if digits.len() == 12 {
        let ean13 = format!("0{digits}");
        if let Some(hit) = engine.resolve_album_index(&ean13) {
            return Some(hit);
        }
    }
    None
}

pub use super::dedup::strip_edition_suffix;

/// Resolves any album (local or Qobuz) to `(canonical_mbid, row_idx, confidence)`.
pub fn resolve_album_row(engine: &RecommenderEngine, a: &Album) -> Option<(String, usize, f32)> {
    if !a.mb_release_group_id.trim().is_empty()
        && let Some((mbid, idx)) = engine.resolve_album_index(a.mb_release_group_id.trim())
    {
        return Some((mbid, idx, CONF_TIER0_MBID));
    }
    if let Some((mbid, idx)) = try_resolve_barcode(engine, &a.upc) {
        return Some((mbid, idx, CONF_TIER1_CODE));
    }
    // Qobuz `/album/suggest` omits `upc` even when `external_id` is a 12-14 digit EAN/UPC barcode.
    let ext = a.external_id.trim();
    if (12..=14).contains(&ext.len())
        && ext.bytes().all(|b| b.is_ascii_digit())
        && let Some((mbid, idx)) = try_resolve_barcode(engine, ext)
    {
        return Some((mbid, idx, CONF_TIER1_CODE));
    }
    let artist = a.artist.trim();
    let title = a.title.trim();
    if !artist.is_empty() && !title.is_empty() {
        let query = format!("{artist} - {title}");
        if let Some((mbid, idx)) = engine.resolve_album_index(&query) {
            return Some((mbid, idx, CONF_TIER2_FUZZY));
        }
        let cleaned = strip_edition_suffix(title);
        if !cleaned.is_empty() && cleaned != title {
            let clean_query = format!("{artist} - {cleaned}");
            if let Some((mbid, idx)) = engine.resolve_album_index(&clean_query) {
                return Some((mbid, idx, CONF_TIER2_FUZZY));
            }
        }
    }
    None
}

/// Resolves any artist to `(canonical_mbid, row_idx, confidence)`.
pub fn resolve_artist_row(
    engine: &RecommenderEngine,
    name: &str,
    mb_artist_id: &str,
) -> Option<(String, usize, f32)> {
    if !mb_artist_id.trim().is_empty()
        && let Some((mbid, idx)) = engine.resolve_artist_index(mb_artist_id.trim())
    {
        return Some((mbid, idx, CONF_TIER0_MBID));
    }
    let trimmed = name.trim();
    if !trimmed.is_empty()
        && let Some((mbid, idx)) = engine.resolve_artist_index(trimmed)
    {
        return Some((mbid, idx, CONF_TIER2_FUZZY));
    }
    None
}

/// Best-effort genre lookup for coarse fallback when neither track/album/artist nor ACARec hits.
pub fn resolve_genre_fallback(engine: &RecommenderEngine, genre: &str) -> Option<String> {
    let trimmed = genre.trim();
    if trimmed.is_empty() {
        return None;
    }
    if engine.resolve_genre_index(trimmed).is_some() {
        return Some(trimmed.to_string());
    }
    // Split multi-genre tags ("Electronic; Ambient", "Jazz / Fusion") and try each token
    for part in trimmed.split([';', '/', ',']) {
        let p = part.trim();
        if p.len() >= 3 && engine.resolve_genre_index(p).is_some() {
            return Some(p.to_string());
        }
    }
    None
}

/// Compact metadata for a single local track mapped into `tacet-rec`'s embedding tables.
#[derive(Debug, Clone)]
pub struct LocalTrackRowEntry {
    pub track_id: String,
    pub isrc: String,
    pub norm_artist: String,
    pub norm_title: String,
}

/// Pre-resolved in-memory row index for scoring all local library tracks against any
/// `tacet-rec` query without touching SQLite or repeating MBID/ISRC lookups per request.
#[derive(Debug, Default)]
pub struct LocalTrackRowIndex {
    pub entries: Vec<LocalTrackRowEntry>,
    pub trk_pos: Vec<usize>,
    pub trk_rows: Vec<usize>,
    pub art_pos: Vec<usize>,
    pub art_rows: Vec<usize>,
}

const MAX_LOCAL_ROW_INDEX_TRACKS: i32 = 100_000;

/// Build a compact `LocalTrackRowIndex` for all currently available local tracks using a
/// lightweight 6-column SQLite projection.
pub fn build_local_track_row_index(
    catalog: &Catalog,
    engine: &RecommenderEngine,
) -> LocalTrackRowIndex {
    let Ok(rows) = catalog.list_local_rec_index_rows(MAX_LOCAL_ROW_INDEX_TRACKS) else {
        return LocalTrackRowIndex::default();
    };

    let mut index = LocalTrackRowIndex {
        entries: Vec::with_capacity(rows.len()),
        trk_pos: Vec::new(),
        trk_rows: Vec::new(),
        art_pos: Vec::new(),
        art_rows: Vec::new(),
    };

    for r in rows {
        let tr = Track {
            id: r.id,
            isrc: r.isrc,
            artist: r.artist,
            title: r.title,
            mb_recording_id: r.mb_recording_id,
            mb_artist_id: r.mb_artist_id,
            ..Default::default()
        };
        if let Some((_, row, _)) = resolve_track_row(engine, &tr) {
            let pos = index.entries.len();
            let norm_title = norm_key(strip_edition_suffix(&tr.title));
            index.entries.push(LocalTrackRowEntry {
                track_id: tr.id,
                isrc: normalize_isrc(&tr.isrc),
                norm_artist: norm_key(&tr.artist),
                norm_title,
            });
            index.trk_pos.push(pos);
            index.trk_rows.push(row);
        } else if let Some((_, row, _)) = resolve_artist_row(engine, &tr.artist, &tr.mb_artist_id) {
            let pos = index.entries.len();
            let norm_title = norm_key(strip_edition_suffix(&tr.title));
            index.entries.push(LocalTrackRowEntry {
                track_id: tr.id,
                isrc: normalize_isrc(&tr.isrc),
                norm_artist: norm_key(&tr.artist),
                norm_title,
            });
            index.art_pos.push(pos);
            index.art_rows.push(row);
        }
    }

    index
}

/// Compact metadata for a single local album mapped into `tacet-rec`'s embedding tables.
#[derive(Debug, Clone)]
pub struct LocalAlbumRowEntry {
    pub album_id: String,
    pub norm_artist: String,
    pub norm_title: String,
}

/// Pre-resolved in-memory row index for scoring all local albums against any `tacet-rec`
/// query (exact `ReleaseGroup` first, `Artist` fallback for unmatched releases).
#[derive(Debug, Default)]
pub struct LocalAlbumRowIndex {
    pub entries: Vec<LocalAlbumRowEntry>,
    pub alb_pos: Vec<usize>,
    pub alb_rows: Vec<usize>,
    pub art_pos: Vec<usize>,
    pub art_rows: Vec<usize>,
}

const MAX_LOCAL_ROW_INDEX_ALBUMS: i32 = 100_000;

/// Build a `LocalAlbumRowIndex` for all currently available local albums.
pub fn build_local_album_row_index(
    catalog: &Catalog,
    engine: &RecommenderEngine,
) -> LocalAlbumRowIndex {
    let albums = catalog
        .query_albums(&AlbumFilter {
            source_type: SOURCE_TYPE_LOCAL.into(),
            limit: MAX_LOCAL_ROW_INDEX_ALBUMS,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();

    let mut index = LocalAlbumRowIndex::default();
    for a in albums {
        if !a.available {
            continue;
        }
        let entry = LocalAlbumRowEntry {
            album_id: a.id.clone(),
            norm_artist: norm_key(&a.artist),
            norm_title: norm_key(strip_edition_suffix(&a.title)),
        };
        if let Some((_, row, _)) = resolve_album_row(engine, &a) {
            let pos = index.entries.len();
            index.entries.push(entry);
            index.alb_pos.push(pos);
            index.alb_rows.push(row);
        } else if let Some((_, row, _)) = resolve_artist_row(engine, &a.artist, &a.mb_artist_id) {
            let pos = index.entries.len();
            index.entries.push(entry);
            index.art_pos.push(pos);
            index.art_rows.push(row);
        }
    }
    index
}

/// Compact metadata for a single local artist mapped into `tacet-rec`'s `Artist` table.
#[derive(Debug, Clone)]
pub struct LocalArtistRowEntry {
    pub norm_name: String,
    pub display_name: String,
    pub mb_artist_id: String,
}

/// Pre-resolved in-memory row index for scoring all local artists against any `tacet-rec` query.
#[derive(Debug, Default)]
pub struct LocalArtistRowIndex {
    pub entries: Vec<LocalArtistRowEntry>,
    pub art_pos: Vec<usize>,
    pub art_rows: Vec<usize>,
}

/// Build a `LocalArtistRowIndex` from the distinct artists present in the local album library.
pub fn build_local_artist_row_index(
    catalog: &Catalog,
    engine: &RecommenderEngine,
) -> LocalArtistRowIndex {
    let albums = catalog
        .query_albums(&AlbumFilter {
            source_type: SOURCE_TYPE_LOCAL.into(),
            limit: MAX_LOCAL_ROW_INDEX_ALBUMS,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();

    // Deduplicate artists by normalized name, keeping the first display name / MBID seen.
    let mut artists: HashMap<String, (String, String)> = HashMap::new();
    for a in albums {
        if !a.available || a.artist.trim().is_empty() {
            continue;
        }
        let key = norm_key(&a.artist);
        if key.is_empty() {
            continue;
        }
        artists
            .entry(key)
            .and_modify(|(_, mbid)| {
                if mbid.is_empty() && !a.mb_artist_id.is_empty() {
                    *mbid = a.mb_artist_id.clone();
                }
            })
            .or_insert_with(|| (a.artist.trim().to_string(), a.mb_artist_id.clone()));
    }

    let mut index = LocalArtistRowIndex::default();
    for (norm_name, (display_name, mb_artist_id)) in artists {
        if let Some((_, row, _)) = resolve_artist_row(engine, &display_name, &mb_artist_id) {
            let pos = index.entries.len();
            index.entries.push(LocalArtistRowEntry {
                norm_name,
                display_name,
                mb_artist_id,
            });
            index.art_pos.push(pos);
            index.art_rows.push(row);
        }
    }
    index
}

/// Display metadata for a local artist, aggregated from their available local albums. Keyed by
/// normalized artist name; used to hydrate Similar Artists candidates without a per-request scan.
#[derive(Debug, Clone, Default)]
pub(crate) struct LocalArtistMeta {
    pub display_name: String,
    pub artwork_url: String,
    pub album_count: i32,
    pub track_count: i32,
    pub mb_artist_id: String,
    pub genre: String,
}

pub(crate) fn build_local_artist_meta(catalog: &Catalog) -> HashMap<String, LocalArtistMeta> {
    let albums = catalog
        .query_albums(&AlbumFilter {
            source_type: SOURCE_TYPE_LOCAL.into(),
            limit: 100_000,
            ..Default::default()
        })
        .map(|(v, _)| v)
        .unwrap_or_default();

    let mut out: HashMap<String, LocalArtistMeta> = HashMap::new();
    for a in albums {
        if !a.available || a.artist.trim().is_empty() {
            continue;
        }
        let key = norm_key(&a.artist);
        if key.is_empty() {
            continue;
        }
        out.entry(key)
            .and_modify(|m| {
                m.album_count += 1;
                m.track_count += a.track_count;
                if m.artwork_url.is_empty() && !a.artwork_url.is_empty() {
                    m.artwork_url = a.artwork_url.clone();
                }
                if m.mb_artist_id.is_empty() && !a.mb_artist_id.is_empty() {
                    m.mb_artist_id = a.mb_artist_id.clone();
                }
                if m.genre.is_empty() && !a.genre.is_empty() {
                    m.genre = a.genre.clone();
                }
            })
            .or_insert_with(|| LocalArtistMeta {
                display_name: a.artist.trim().to_string(),
                artwork_url: a.artwork_url,
                album_count: 1,
                track_count: a.track_count,
                mb_artist_id: a.mb_artist_id,
                genre: a.genre,
            });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{SOURCE_LOCAL, SOURCE_TYPE_LOCAL};
    use crate::recommend::profile::tests::fixture_engine;
    use std::sync::Arc;

    fn seed_catalog() -> Arc<Catalog> {
        let cat = Catalog::new_in_memory(vec![]);
        let alb = Album {
            id: "local:a1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Album A".into(),
            artist: "Artist A".into(),
            mb_release_group_id: "alb-a".into(),
            mb_artist_id: "art-a".into(),
            available: true,
            ..Default::default()
        };
        let tr = Track {
            id: "local:t1".into(),
            album_id: "local:a1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: "Song A".into(),
            artist: "Artist A".into(),
            mb_recording_id: "trk-a".into(),
            mb_artist_id: "art-a".into(),
            available: true,
            ..Default::default()
        };
        cat.store().upsert_album_with_tracks(&alb, &[tr]).unwrap();
        cat
    }

    #[test]
    fn track_index_resolves_local_tracks_to_recording_rows() {
        let (engine, _dir) = fixture_engine();
        let idx = build_local_track_row_index(&seed_catalog(), &engine);
        assert_eq!(idx.entries.len(), 1);
        assert_eq!(idx.entries[0].track_id, "local:t1");
        assert_eq!(idx.trk_rows.len(), 1);
        assert!(idx.art_rows.is_empty());
    }

    #[test]
    fn album_index_resolves_local_albums_to_release_group_rows() {
        let (engine, _dir) = fixture_engine();
        let idx = build_local_album_row_index(&seed_catalog(), &engine);
        assert_eq!(idx.entries.len(), 1);
        assert_eq!(idx.entries[0].album_id, "local:a1");
        assert_eq!(idx.alb_rows.len(), 1);
        assert!(idx.art_rows.is_empty());
    }

    #[test]
    fn artist_index_deduplicates_and_resolves_local_artists() {
        let (engine, _dir) = fixture_engine();
        let idx = build_local_artist_row_index(&seed_catalog(), &engine);
        assert_eq!(idx.entries.len(), 1);
        assert_eq!(idx.entries[0].display_name, "Artist A");
        assert_eq!(idx.art_rows.len(), 1);
    }
}
