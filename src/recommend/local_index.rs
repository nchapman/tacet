//! In-memory mapping between local `Catalog` entities and `tacet-rec` row indices.
//!
//! Built lazily when `RecommenderEngine` loads or `catalog_generation` changes, enabling
//! sub-millisecond bulk scoring via `RecommenderEngine::score_table_rows` without per-request
//! SQLite lookups or JSON metadata deserialization.

use std::collections::HashMap;

use serde::Serialize;
use tacet_rec::RecommenderEngine;

use crate::library::{
    Album, AlbumFilter, Catalog, SOURCE_TYPE_LOCAL, Track, TrackFilter, normalize_isrc,
};

use super::fusion::norm_key;

/// Confidence assigned to each resolution tier (`conf_cand` / `conf_seed`).
pub const CONF_TIER0_MBID: f32 = 1.00;
pub const CONF_TIER1_CODE: f32 = 0.95; // ISRC / UPC
pub const CONF_TIER2_FUZZY: f32 = 0.80; // artist+title / exact artist name
pub const CONF_TIER3_ACAREC: f32 = 0.55; // cold-start ACARec projection
pub const CONF_GENRE_FALLBACK: f32 = 0.20; // coarse genre-only seed fallback

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalIndexStats {
    pub matched_tracks: usize,
    pub total_tracks: usize,
    pub matched_albums: usize,
    pub total_albums: usize,
    pub matched_artists: usize,
    pub total_artists: usize,
}

/// RAM-resident mapping between local library items and `tacet-rec` embedding rows.
pub struct LocalRecIndex {
    pub generation: u64,
    pub stats: LocalIndexStats,

    // Tracks
    pub track_rows: HashMap<String, (usize, f32)>,
    pub row_to_tracks: HashMap<usize, Vec<String>>,
    pub track_row_list: Vec<(String, usize, f32)>,

    // Albums
    pub album_rows: HashMap<String, (usize, f32)>,
    pub row_to_album: HashMap<usize, String>,
    pub album_row_list: Vec<(String, usize, f32)>,

    // Artists (keyed by lowercase trimmed artist name)
    pub artist_rows: HashMap<String, (usize, f32)>,
    pub row_to_artist: HashMap<usize, String>,
    pub artist_row_list: Vec<(String, usize, f32)>,
}

impl LocalRecIndex {
    pub fn build(catalog: &Catalog, engine: &RecommenderEngine) -> Self {
        let generation = catalog.catalog_generation();

        let local_tracks = catalog
            .query_tracks(&TrackFilter {
                source_type: SOURCE_TYPE_LOCAL.into(),
                limit: 100_000,
                ..Default::default()
            })
            .map(|(v, _)| v)
            .unwrap_or_default();

        let local_albums = catalog
            .query_albums(&AlbumFilter {
                source_type: SOURCE_TYPE_LOCAL.into(),
                limit: 100_000,
                ..Default::default()
            })
            .map(|(v, _)| v)
            .unwrap_or_default();

        let mut track_rows = HashMap::with_capacity(local_tracks.len());
        let mut row_to_tracks: HashMap<usize, Vec<String>> = HashMap::new();
        let mut track_row_list = Vec::with_capacity(local_tracks.len());

        for t in &local_tracks {
            if !t.available {
                continue;
            }
            if let Some((_, row, conf)) = resolve_track_row(engine, t) {
                track_rows.insert(t.id.clone(), (row, conf));
                row_to_tracks.entry(row).or_default().push(t.id.clone());
                track_row_list.push((t.id.clone(), row, conf));
            }
        }

        let mut album_rows = HashMap::with_capacity(local_albums.len());
        let mut row_to_album: HashMap<usize, String> = HashMap::new();
        let mut album_row_list = Vec::with_capacity(local_albums.len());

        // Also build artist set while iterating local albums (plus track artists)
        let mut artist_names: HashMap<String, (String, String)> = HashMap::new();
        for a in &local_albums {
            if !a.available {
                continue;
            }
            if let Some((_, row, conf)) = resolve_album_row(engine, a) {
                album_rows.insert(a.id.clone(), (row, conf));
                row_to_album.entry(row).or_insert_with(|| a.id.clone());
                album_row_list.push((a.id.clone(), row, conf));
            }
            let artist = a.artist.trim();
            if !artist.is_empty() {
                let key = artist.to_lowercase();
                artist_names
                    .entry(key)
                    .and_modify(|e| {
                        if e.1.is_empty() && !a.mb_artist_id.is_empty() {
                            e.1 = a.mb_artist_id.clone();
                        }
                    })
                    .or_insert_with(|| (artist.to_string(), a.mb_artist_id.clone()));
            }
        }

        let mut artist_rows = HashMap::with_capacity(artist_names.len());
        let mut row_to_artist: HashMap<usize, String> = HashMap::new();
        let mut artist_row_list = Vec::with_capacity(artist_names.len());

        for (key, (display_name, mbid)) in &artist_names {
            if let Some((_, row, conf)) = resolve_artist_row(engine, display_name, mbid) {
                artist_rows.insert(key.clone(), (row, conf));
                row_to_artist
                    .entry(row)
                    .or_insert_with(|| display_name.clone());
                artist_row_list.push((display_name.clone(), row, conf));
            }
        }

        let stats = LocalIndexStats {
            matched_tracks: track_rows.len(),
            total_tracks: local_tracks.len(),
            matched_albums: album_rows.len(),
            total_albums: local_albums.len(),
            matched_artists: artist_rows.len(),
            total_artists: artist_names.len(),
        };

        Self {
            generation,
            stats,
            track_rows,
            row_to_tracks,
            track_row_list,
            album_rows,
            row_to_album,
            album_row_list,
            artist_rows,
            row_to_artist,
            artist_row_list,
        }
    }
}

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

fn strip_edition_suffix(title: &str) -> &str {
    let mut s = title.trim();
    for delim in ['(', '['] {
        if let Some(idx) = s.rfind(delim) {
            let tail = s[idx..].to_ascii_lowercase();
            if tail.contains("edition")
                || tail.contains("deluxe")
                || tail.contains("remaster")
                || tail.contains("expanded")
                || tail.contains("anniversary")
                || tail.contains("bonus")
                || tail.contains("version")
            {
                s = s[..idx].trim();
            }
        }
    }
    if let Some(idx) = s.rfind(':') {
        let tail = s[idx..].to_ascii_lowercase();
        if tail.contains("edition")
            || tail.contains("deluxe")
            || tail.contains("remaster")
            || tail.contains("expanded")
        {
            s = s[..idx].trim();
        }
    }
    s
}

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
    let _ = norm_key(trimmed);
    None
}
