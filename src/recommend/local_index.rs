//! Entity resolution helpers mapping `Catalog` tracks, albums, and artists onto `tacet-rec`
//! embedding row indices (tier 0 MBID → tier 1 ISRC/UPC → tier 2 exact/normalized name).

use tacet_rec::RecommenderEngine;

use crate::library::{Album, Track, normalize_isrc};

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
