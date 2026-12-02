//! Shared candidate dedup keys and identity guards used by every recommendation surface
//! (Similar shelves, Radio, playlist suggestions) so the same recording/album/artist is
//! recognized identically regardless of which source produced it.
//!
//! Title normalization is deliberately conservative: only edition/deluxe/remaster suffixes are
//! stripped, so genuinely different recordings ("Song" vs "Song (Live)") stay distinct rather
//! than being collapsed into a false-positive duplicate.

use tacet_rec::RecommenderEngine;

use crate::library::{Album, Track};

use super::fusion::norm_key;

/// Strips trailing edition/deluxe/remaster/expanded/anniversary/bonus/version suffixes (in
/// brackets or after a colon) so reissues of the same recording dedupe together. Live/remix
/// variants are intentionally preserved.
pub fn strip_edition_suffix(title: &str) -> &str {
    let mut s = title.trim();
    for delim in ['(', '['] {
        if let Some(idx) = s.rfind(delim) {
            let tail = s[idx..].to_ascii_lowercase();
            // Live/remix tails mark a different performance, not a reissue — keep them distinct
            // even when they also say "version" (e.g. "(Live Version)").
            let is_performance = tail.contains("live") || tail.contains("remix");
            if !is_performance
                && (tail.contains("edition")
                    || tail.contains("deluxe")
                    || tail.contains("remaster")
                    || tail.contains("expanded")
                    || tail.contains("anniversary")
                    || tail.contains("bonus")
                    || tail.contains("version"))
            {
                s = s[..idx].trim();
            }
        }
    }
    if let Some(idx) = s.rfind(':') {
        let tail = s[idx..].to_ascii_lowercase();
        let is_performance = tail.contains("live") || tail.contains("remix");
        if !is_performance
            && (tail.contains("edition")
                || tail.contains("deluxe")
                || tail.contains("remaster")
                || tail.contains("expanded"))
        {
            s = s[..idx].trim();
        }
    }
    s
}

/// Normalized artist|title key identifying the same album across editions/sources.
pub(crate) fn album_dedupe_key(a: &Album) -> String {
    format!(
        "{}|{}",
        norm_key(&a.artist),
        norm_key(strip_edition_suffix(&a.title))
    )
}

/// Normalized artist|title key identifying the same recording across editions/sources.
pub(crate) fn track_dedupe_key(t: &Track) -> String {
    format!(
        "{}|{}",
        norm_key(&t.artist),
        norm_key(strip_edition_suffix(&t.title))
    )
}

/// Returns true when `cand` is the same album (or another edition/remaster/ensemble-credit
/// variant) as `seed`, so an album never recommends itself.
pub(crate) fn is_same_album(seed: &Album, cand: &Album) -> bool {
    if cand.id == seed.id {
        return true;
    }
    if !seed.mb_release_group_id.is_empty() && seed.mb_release_group_id == cand.mb_release_group_id
    {
        return true;
    }
    let st = norm_key(strip_edition_suffix(&seed.title));
    let ct = norm_key(strip_edition_suffix(&cand.title));
    if st.is_empty() || st != ct {
        return false;
    }
    let sa = norm_key(&seed.artist);
    let ca = norm_key(&cand.artist);
    if sa == ca {
        return true;
    }
    let min_len = sa.len().min(ca.len());
    min_len >= 4 && (sa.starts_with(&ca) || ca.starts_with(&sa))
}

/// Returns true when `cand_artist` is the seed artist (exact normalized match or a known alias).
pub(crate) fn is_self_artist(
    engine: Option<&RecommenderEngine>,
    seed_artist: &str,
    cand_artist: &str,
) -> bool {
    let sa = norm_key(seed_artist);
    let ca = norm_key(cand_artist);
    if sa.is_empty() || ca.is_empty() {
        return false;
    }
    if sa == ca {
        return true;
    }
    engine.is_some_and(|e| e.is_self_alias(seed_artist, cand_artist))
}

/// Normalized artist key that collapses ensemble variants ("Bill Evans" / "Bill Evans Trio") so
/// diversity caps and artist spacing treat them as one artist.
pub(crate) fn artist_spacing_key(artist: &str) -> String {
    const ENSEMBLE_SUFFIXES: &[&str] = &[
        " jazz orchestra",
        " big band",
        " all stars",
        " allstars",
        " orchestra",
        " collective",
        " experience",
        " ensemble",
        " swingtet",
        " quartet",
        " quintet",
        " project",
        " sextet",
        " septet",
        " octet",
        " group",
        " trio",
        " band",
    ];
    let mut s = artist.trim().to_lowercase();
    if let Some(rest) = s.strip_prefix("the ")
        && !rest.is_empty()
    {
        s = rest.to_string();
    }
    for suffix in ENSEMBLE_SUFFIXES {
        if let Some(prefix) = s.strip_suffix(suffix) {
            let trimmed = prefix.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edition_suffixes_strip_but_live_variants_stay_distinct() {
        assert_eq!(strip_edition_suffix("Album (Deluxe Edition)"), "Album");
        assert_eq!(strip_edition_suffix("Album [Remastered]"), "Album");
        assert_eq!(strip_edition_suffix("Album (Live)"), "Album (Live)");
        assert_eq!(strip_edition_suffix("Album (Remix)"), "Album (Remix)");
        assert_eq!(
            strip_edition_suffix("Song (Live Version)"),
            "Song (Live Version)"
        );
        assert_eq!(strip_edition_suffix("Song (Album Version)"), "Song");
    }

    #[test]
    fn track_key_merges_reissues_but_not_live_versions() {
        let base = Track {
            artist: "Artist".into(),
            title: "Song".into(),
            ..Default::default()
        };
        let remaster = Track {
            title: "Song (Remastered)".into(),
            ..base.clone()
        };
        let live = Track {
            title: "Song (Live)".into(),
            ..base.clone()
        };
        assert_eq!(track_dedupe_key(&base), track_dedupe_key(&remaster));
        assert_ne!(track_dedupe_key(&base), track_dedupe_key(&live));
    }

    #[test]
    fn artist_spacing_collapses_ensemble_variants() {
        assert_eq!(artist_spacing_key("Bill Evans"), "bill evans");
        assert_eq!(artist_spacing_key("Bill Evans Trio"), "bill evans");
        assert_eq!(artist_spacing_key("The Bill Evans Trio"), "bill evans");
    }
}
