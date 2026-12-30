use rusqlite::{Connection, OptionalExtension, params, types::Value};

use super::{LibraryStore, TRACK_SELECT_COLS, TRACK_SELECT_COLS_T, row_to_track, unix_to_dt};

pub(super) const ALBUM_SELECT_COLS_A: &str = "a.id, a.source_type, a.provider, a.external_id, a.title, a.artist, a.genre, a.year, \
    a.track_count, a.duration_sec, a.artwork_url, a.primary_format, \
    a.max_bit_depth, a.max_sample_rate, a.version_group_id, a.is_primary, \
    a.is_partial, a.available, a.added_at, \
    a.upc, a.label, a.release_date, a.qobuz_artist_id, a.qobuz_genre_id, a.qobuz_label_id, \
    a.mb_release_id, a.mb_release_group_id, a.mb_artist_id";
use crate::library::types::{
    Album, AlbumFilter, AlbumVersion, ArtistSummary, FacetFilter, GenreSummary, LibraryError,
    Result, SOURCE_LOCAL, TopSearchResult, Track, TrackFilter, UnifiedSearchResult,
};

/// Lightweight 6-column projection for building the in-memory `tacet-rec` local track row index.
#[derive(Debug, Clone)]
pub struct LocalRecIndexRow {
    pub id: String,
    pub isrc: String,
    pub artist: String,
    pub title: String,
    pub mb_recording_id: String,
    pub mb_artist_id: String,
}

type RecordingKeys = std::collections::HashMap<String, Vec<(String, String)>>;

impl crate::library::Catalog {
    /// The same first 100 available tracks as an album-filtered track query,
    /// without counting or hydrating full track objects for every album.
    pub(crate) fn recording_keys(&self, albums: &[&str]) -> Result<RecordingKeys> {
        let mut keys = RecordingKeys::new();
        if albums.is_empty() {
            return Ok(keys);
        }
        let inner = self.store.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let placeholders = vec!["?"; albums.len()].join(",");
        let order = track_order_by(&TrackFilter::default());
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT album_id, mb_recording_id, isrc FROM (
                SELECT album_id, mb_recording_id, isrc,
                       ROW_NUMBER() OVER (PARTITION BY t.album_id ORDER BY {order}) AS position
                FROM tracks t WHERE t.available = 1 AND t.album_id IN ({placeholders})
             ) WHERE position <= 100 ORDER BY album_id, position"
        ))?;
        let mut rows = stmt.query(rusqlite::params_from_iter(albums.iter()))?;
        while let Some(row) = rows.next()? {
            keys.entry(row.get(0)?)
                .or_default()
                .push((row.get(1)?, row.get(2)?));
        }
        Ok(keys)
    }
}

impl LibraryStore {
    pub fn query_albums(&self, f: &AlbumFilter) -> Result<(Vec<Album>, i32)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        query_albums_conn(conn, f, false)
    }

    pub fn get_album(&self, id: &str) -> Result<Option<Album>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;

        let row: Option<Album> = conn
            .query_row(
                &format!(
                    "SELECT {ALBUM_SELECT_COLS_A},
                            COALESCE((SELECT SUM(t.play_count) FROM tracks t WHERE t.album_id = a.id), 0)
                     FROM albums a WHERE a.id = ?1"
                ),
                params![id],
                |r| row_to_album(r, false),
            )
            .optional()?;

        let Some(mut album) = row else {
            return Ok(None);
        };

        {
            let mut stmt = conn.prepare(&format!(
                "SELECT {TRACK_SELECT_COLS}
                 FROM tracks WHERE album_id = ?1 AND available = 1
                 ORDER BY disc_number ASC, track_number ASC, sort_title ASC, id ASC"
            ))?;
            let rows = stmt.query_map(params![album.id], row_to_track)?;
            for r in rows {
                album.tracks.push(r?);
            }
        }

        if !album.version_group_id.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT id, source_type, provider, title, year, track_count,
                        primary_format, max_sample_rate, max_bit_depth, is_primary, available
                 FROM albums WHERE version_group_id = ?1 AND available = 1
                 ORDER BY is_primary DESC, max_bit_depth DESC, max_sample_rate DESC, id ASC",
            )?;
            let rows = stmt.query_map(params![album.version_group_id], |r| {
                let provider: String = r.get(2)?;
                Ok(AlbumVersion {
                    id: r.get(0)?,
                    source: provider.clone(),
                    source_type: r.get(1)?,
                    provider,
                    title: r.get(3)?,
                    year: r.get(4)?,
                    track_count: r.get(5)?,
                    primary_format: r.get(6)?,
                    max_sample_rate: r.get(7)?,
                    max_bit_depth: r.get(8)?,
                    is_primary: r.get::<_, i32>(9)? != 0,
                    available: r.get::<_, i32>(10)? != 0,
                })
            })?;
            for r in rows {
                album.versions.push(r?);
            }
            album.version_count = album.versions.len() as i32;
        } else {
            album.version_count = 1;
        }

        Ok(Some(album))
    }

    pub fn has_album(&self, id: &str) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = inner.conn.as_ref() else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM albums WHERE id = ?1 AND available = 1 AND is_partial = 0",
            params![id],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }

    pub fn query_tracks(&self, f: &TrackFilter) -> Result<(Vec<Track>, i32)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        query_tracks_conn(conn, f)
    }

    /// Lightweight 6-column projection for building the in-memory `tacet-rec` local track row
    /// index without `COUNT(*)`, `ORDER BY`, or hydrating full `Track` structs.
    pub fn list_local_rec_index_rows(&self, limit: i32) -> Result<Vec<LocalRecIndexRow>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let cap = limit.clamp(1, 200_000);
        let mut stmt = conn.prepare(
            "SELECT id, isrc, artist, title, mb_recording_id, mb_artist_id
             FROM tracks
             WHERE source_type = 'local' AND available = 1
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![cap], |r| {
            Ok(LocalRecIndexRow {
                id: r.get(0)?,
                isrc: r.get(1)?,
                artist: r.get(2)?,
                title: r.get(3)?,
                mb_recording_id: r.get(4)?,
                mb_artist_id: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Resolves a Qobuz artist ID to an artist name present in the local catalog
    /// (tracks first, then albums) so offline/local-scope lookups can match by name.
    pub fn artist_name_by_qobuz_id(&self, qobuz_artist_id: i64) -> Option<String> {
        if qobuz_artist_id <= 0 {
            return None;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref()?;
        let from_tracks: Option<String> = conn
            .query_row(
                "SELECT artist FROM tracks WHERE qobuz_artist_id = ?1 AND available = 1 AND artist != '' LIMIT 1",
                params![qobuz_artist_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if from_tracks.is_some() {
            return from_tracks;
        }
        conn.query_row(
            "SELECT artist FROM albums WHERE qobuz_artist_id = ?1 AND available = 1 AND artist != '' LIMIT 1",
            params![qobuz_artist_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn get_track(&self, id: &str) -> Result<Option<Track>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let row = conn
            .query_row(
                &format!("SELECT {TRACK_SELECT_COLS} FROM tracks WHERE id = ?1"),
                params![id],
                row_to_track,
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_track_by_artwork_url(&self, artwork_url: &str) -> Result<Option<Track>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let row = conn
            .query_row(
                &format!(
                    "SELECT {TRACK_SELECT_COLS} FROM tracks WHERE artwork_url = ?1 AND available = 1 LIMIT 1"
                ),
                params![artwork_url],
                row_to_track,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_local_art_hashes(&self) -> Result<Vec<String>> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT artwork_url FROM tracks
             WHERE provider = ?1 AND available = 1 AND artwork_url LIKE '/media/art/%'",
        )?;
        let rows = stmt.query_map(params![SOURCE_LOCAL], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            let url = r?;
            if let Some(hash) = url.strip_prefix("/media/art/")
                && hash.len() == 16
                && hash.chars().all(|c| c.is_ascii_hexdigit())
            {
                out.push(hash.to_string());
            }
        }
        Ok(out)
    }

    pub fn list_artists(&self, f: &FacetFilter) -> Result<(Vec<ArtistSummary>, i32)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        list_artists_conn(conn, f, false)
    }

    pub fn list_genres(&self, f: &FacetFilter) -> Result<(Vec<GenreSummary>, i32)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;
        list_genres_conn(conn, f)
    }

    pub fn unified_search(&self, raw_query: &str, mut limit: i32) -> Result<UnifiedSearchResult> {
        let q = raw_query.trim().to_string();
        if limit <= 0 {
            limit = 8;
        }
        limit = limit.min(50);

        let mut res = UnifiedSearchResult {
            query: q.clone(),
            top_result: None,
            artists: Vec::new(),
            albums: Vec::new(),
            tracks: Vec::new(),
            playlists: Vec::new(),
        };
        if q.is_empty() {
            return Ok(res);
        }

        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = inner.conn.as_ref().ok_or(LibraryError::NotFound)?;

        // Fetch a generous candidate set: stage-1 SQL ordering is alphabetical,
        // so a tight cap would drop the best relevance match before ranking.
        // Scoring a few hundred rows in Rust is sub-millisecond.
        const MAX_SEARCH_CANDIDATES: i32 = 2000;
        let candidate_limit = MAX_SEARCH_CANDIDATES;
        let (artists, _) = list_artists_conn(
            conn,
            &FacetFilter {
                query: q.clone(),
                limit: candidate_limit,
                ..Default::default()
            },
            true,
        )?;
        let (albums, _) = query_albums_conn(
            conn,
            &AlbumFilter {
                query: q.clone(),
                group_versions: true,
                limit: candidate_limit,
                ..Default::default()
            },
            true,
        )?;
        let (tracks, _) = query_tracks_conn(
            conn,
            &TrackFilter {
                query: q.clone(),
                limit: candidate_limit,
                ..Default::default()
            },
        )?;

        let norm_q = normalize_search_text(&q);
        if norm_q.is_empty() {
            // Punctuation-only queries normalize to nothing; match nothing.
            return Ok(res);
        }
        let q_tokens: Vec<&str> = norm_q.split_whitespace().collect();
        let scored_artists = rank_artists(artists, &norm_q, &q_tokens);
        let scored_albums = rank_albums(albums, &norm_q, &q_tokens);
        let scored_tracks = rank_tracks(tracks, &norm_q, &q_tokens);

        res.top_result = pick_top_result(
            scored_artists.first(),
            scored_albums.first(),
            scored_tracks.first(),
        );
        let lim = limit as usize;
        res.artists = scored_artists.into_iter().take(lim).map(|x| x.0).collect();
        res.albums = scored_albums.into_iter().take(lim).map(|x| x.0).collect();
        res.tracks = scored_tracks.into_iter().take(lim).map(|x| x.0).collect();
        res.playlists = super::playlists::rank_playlist_matches(conn, &norm_q, lim)?;
        Ok(res)
    }
}

fn rank_artists(
    artists: Vec<ArtistSummary>,
    norm_q: &str,
    q_tokens: &[&str],
) -> Vec<(ArtistSummary, i32)> {
    let mut scored: Vec<(ArtistSummary, i32)> = artists
        .into_iter()
        .map(|a| {
            let mut sc = score_search_text(&a.name, norm_q, q_tokens);
            if sc > 0 {
                if normalize_search_text(&a.name) == norm_q {
                    sc += 40;
                }
                sc += (a.album_count * 5).min(30);
            }
            (a, sc)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.0.album_count.cmp(&a.0.album_count))
            .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
    });
    scored
}

fn rank_albums(albums: Vec<Album>, norm_q: &str, q_tokens: &[&str]) -> Vec<(Album, i32)> {
    let mut scored: Vec<(Album, i32)> = albums
        .into_iter()
        .map(|a| {
            let title_sc = score_search_text(&a.title, norm_q, q_tokens);
            let combo_sc =
                score_search_text(&format!("{} {}", a.artist, a.title), norm_q, q_tokens);
            let artist_sc = score_search_text(&a.artist, norm_q, q_tokens) / 3;
            let mut sc = title_sc.max(combo_sc).max(artist_sc);
            if title_sc >= 500 {
                sc += (a.play_count * 3).min(25);
            }
            (a, sc)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.0.play_count.cmp(&a.0.play_count))
            .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
    });
    scored
}

fn rank_tracks(tracks: Vec<Track>, norm_q: &str, q_tokens: &[&str]) -> Vec<(Track, i32)> {
    let mut scored: Vec<(Track, i32)> = tracks
        .into_iter()
        .map(|t| {
            let title_sc = score_search_text(&t.title, norm_q, q_tokens);
            let combo_sc =
                score_search_text(&format!("{} {}", t.artist, t.title), norm_q, q_tokens);
            let meta_sc = score_search_text(&t.artist, norm_q, q_tokens)
                .max(score_search_text(&t.album, norm_q, q_tokens))
                / 4;
            let mut sc = title_sc.max(combo_sc).max(meta_sc);
            if title_sc >= 500 {
                sc += (t.play_count * 3).min(25);
            }
            (t, sc)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.0.play_count.cmp(&a.0.play_count))
            .then_with(|| a.0.title.to_lowercase().cmp(&b.0.title.to_lowercase()))
    });
    scored
}

fn pick_top_result(
    artist: Option<&(ArtistSummary, i32)>,
    album: Option<&(Album, i32)>,
    track: Option<&(Track, i32)>,
) -> Option<TopSearchResult> {
    let mut best: Option<TopSearchResult> = None;
    if let Some((a, sc)) = artist {
        best = Some(TopSearchResult {
            kind: "artist".into(),
            score: *sc,
            artist: Some(a.clone()),
            album: None,
            track: None,
        });
    }
    if let Some((a, sc)) = album
        && best.as_ref().is_none_or(|b| *sc > b.score)
    {
        best = Some(TopSearchResult {
            kind: "album".into(),
            score: *sc,
            artist: None,
            album: Some(a.clone()),
            track: None,
        });
    }
    if let Some((t, sc)) = track
        && best.as_ref().is_none_or(|b| *sc > b.score)
    {
        best = Some(TopSearchResult {
            kind: "track".into(),
            score: *sc,
            artist: None,
            album: None,
            track: Some(t.clone()),
        });
    }
    best
}

pub(super) fn row_to_album(
    r: &rusqlite::Row<'_>,
    with_version_count: bool,
) -> rusqlite::Result<Album> {
    let provider: String = r.get(2)?;
    let is_partial = r.get::<_, i32>(16)? != 0;
    let available = r.get::<_, i32>(17)? != 0;
    Ok(Album {
        id: r.get(0)?,
        source: provider.clone(),
        source_type: r.get(1)?,
        provider,
        external_id: r.get(3)?,
        title: r.get(4)?,
        artist: r.get(5)?,
        genre: r.get(6)?,
        year: r.get(7)?,
        track_count: r.get(8)?,
        duration_sec: r.get(9)?,
        artwork_url: r.get(10)?,
        primary_format: r.get(11)?,
        max_bit_depth: r.get(12)?,
        max_sample_rate: r.get(13)?,
        version_group_id: r.get(14)?,
        is_primary: r.get::<_, i32>(15)? != 0,
        is_partial,
        available,
        added_at: unix_to_dt(r.get(18)?),
        upc: r.get(19)?,
        label: r.get(20)?,
        release_date: r.get(21)?,
        qobuz_artist_id: r.get(22)?,
        qobuz_genre_id: r.get(23)?,
        qobuz_label_id: r.get(24)?,
        mb_release_id: r.get(25)?,
        mb_release_group_id: r.get(26)?,
        mb_artist_id: r.get(27)?,
        play_count: r.get(28)?,
        version_count: if with_version_count { r.get(29)? } else { 0 },
        in_library: available && !is_partial,
        ..Default::default()
    })
}

fn build_album_filter_where(f: &AlbumFilter, search: bool) -> (String, Vec<Value>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut bind_vals: Vec<Value> = Vec::new();

    if search {
        clauses.push("a.is_partial = 0".into());
    }
    if !f.include_unavailable {
        clauses.push("a.available = 1".into());
    }
    let st = f.source_type.trim().to_ascii_lowercase();
    if !st.is_empty() && st != "all" {
        bind_vals.push(Value::Text(st));
        clauses.push(format!("a.source_type = ?{}", bind_vals.len()));
    }
    let prov = f.provider.trim().to_ascii_lowercase();
    if !prov.is_empty() && prov != "all" {
        bind_vals.push(Value::Text(prov));
        clauses.push(format!("a.provider = ?{}", bind_vals.len()));
    }
    let artist = f.artist.trim();
    if !artist.is_empty() {
        bind_vals.push(Value::Text(artist.to_lowercase()));
        clauses.push(format!("LOWER(a.artist) = ?{}", bind_vals.len()));
    }
    let genre = f.genre.trim();
    if !genre.is_empty() {
        bind_vals.push(Value::Text(genre.to_lowercase()));
        clauses.push(format!("LOWER(a.genre) = ?{}", bind_vals.len()));
    }
    if f.group_versions {
        clauses.push("a.is_primary = 1".into());
    }
    let fts = build_fts_query(&f.query);
    if !fts.is_empty() {
        bind_vals.push(Value::Text(fts.clone()));
        let alb_idx = bind_vals.len();
        bind_vals.push(Value::Text(fts));
        let trk_idx = bind_vals.len();
        clauses.push(format!(
            "(a.id IN (SELECT album_id FROM albums_fts WHERE albums_fts MATCH ?{alb_idx}) \
             OR a.id IN (SELECT t.album_id FROM tracks t WHERE t.available = 1 AND t.id IN (SELECT track_id FROM tracks_fts WHERE tracks_fts MATCH ?{trk_idx})))"
        ));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    (where_sql, bind_vals)
}

fn query_albums_conn(
    conn: &Connection,
    f: &AlbumFilter,
    search: bool,
) -> Result<(Vec<Album>, i32)> {
    let (where_sql, bind_vals) = build_album_filter_where(f, search);
    let count_sql = format!("SELECT COUNT(*) FROM albums a {where_sql}");
    let total: i32 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(bind_vals.iter()),
        |r| r.get(0),
    )?;

    let order_by = match f.sort.trim().to_ascii_lowercase().as_str() {
        "title" => "a.sort_title ASC, a.sort_artist ASC, a.id ASC",
        "year" => "a.year DESC, a.sort_artist ASC, a.sort_title ASC, a.id ASC",
        "added" => "a.added_at DESC, a.sort_title ASC, a.id ASC",
        "plays" => "play_count DESC, a.sort_artist ASC, a.sort_title ASC, a.id ASC",
        _ => "a.sort_artist ASC, a.sort_title ASC, a.id ASC",
    };

    let limit = if f.limit <= 0 {
        200
    } else {
        f.limit.min(100_000)
    };
    let offset = f.offset.max(0);

    let mut query_vals = bind_vals;
    query_vals.push(Value::Integer(i64::from(limit)));
    let lim_idx = query_vals.len();
    query_vals.push(Value::Integer(i64::from(offset)));
    let off_idx = query_vals.len();

    let sql = format!(
        "SELECT {ALBUM_SELECT_COLS_A},
                COALESCE((SELECT SUM(t.play_count) FROM tracks t WHERE t.album_id = a.id), 0) AS play_count,
                CASE WHEN a.version_group_id != '' THEN
                    (SELECT COUNT(*) FROM albums b WHERE b.version_group_id = a.version_group_id AND b.available = 1)
                ELSE 1 END AS version_count
         FROM albums a
         {where_sql}
         ORDER BY {order_by}
         LIMIT ?{lim_idx} OFFSET ?{off_idx}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(query_vals.iter()), |r| {
        row_to_album(r, true)
    })?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok((out, total))
}

fn build_track_filter_where(f: &TrackFilter) -> (String, Vec<Value>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut bind_vals: Vec<Value> = Vec::new();

    if !f.include_unavailable {
        clauses.push("t.available = 1".into());
    }
    let st = f.source_type.trim().to_ascii_lowercase();
    if !st.is_empty() && st != "all" {
        bind_vals.push(Value::Text(st));
        clauses.push(format!("t.source_type = ?{}", bind_vals.len()));
    }
    let prov = f.provider.trim().to_ascii_lowercase();
    if !prov.is_empty() && prov != "all" {
        bind_vals.push(Value::Text(prov));
        clauses.push(format!("t.provider = ?{}", bind_vals.len()));
    }
    if !f.album_id.trim().is_empty() {
        bind_vals.push(Value::Text(f.album_id.trim().to_string()));
        clauses.push(format!("t.album_id = ?{}", bind_vals.len()));
    }
    if !f.artist.trim().is_empty() {
        let low = f.artist.trim().to_lowercase();
        bind_vals.push(Value::Text(low.clone()));
        let p1 = bind_vals.len();
        bind_vals.push(Value::Text(low));
        let p2 = bind_vals.len();
        clauses.push(format!(
            "(LOWER(t.artist) = ?{p1} OR LOWER(t.album_artist) = ?{p2})"
        ));
    }
    if !f.album.trim().is_empty() {
        bind_vals.push(Value::Text(f.album.trim().to_lowercase()));
        clauses.push(format!("LOWER(t.album) = ?{}", bind_vals.len()));
    }
    if !f.genre.trim().is_empty() {
        bind_vals.push(Value::Text(f.genre.trim().to_lowercase()));
        clauses.push(format!("LOWER(t.genre) = ?{}", bind_vals.len()));
    }
    let fts = build_fts_query(&f.query);
    if !fts.is_empty() {
        bind_vals.push(Value::Text(fts));
        clauses.push(format!(
            "t.id IN (SELECT track_id FROM tracks_fts WHERE tracks_fts MATCH ?{})",
            bind_vals.len()
        ));
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    (where_sql, bind_vals)
}

fn track_order_by(f: &TrackFilter) -> String {
    let dir = if f.sort_dir.eq_ignore_ascii_case("desc") {
        "DESC"
    } else {
        "ASC"
    };
    match f.sort.trim().to_ascii_lowercase().as_str() {
        "title" => format!("t.sort_title {dir}, t.sort_artist ASC, t.id ASC"),
        "album" => format!(
            "t.sort_album {dir}, t.disc_number ASC, t.track_number ASC, t.sort_title ASC, t.id ASC"
        ),
        "artist" => format!(
            "t.sort_artist {dir}, t.sort_album ASC, t.disc_number ASC, t.track_number ASC, t.id ASC"
        ),
        "year" => format!(
            "t.year {dir}, t.sort_album ASC, t.disc_number ASC, t.track_number ASC, t.id ASC"
        ),
        "added" => format!(
            "t.added_at {dir}, t.sort_album ASC, t.disc_number ASC, t.track_number ASC, t.id ASC"
        ),
        "plays" => format!("t.play_count {dir}, t.last_played_at DESC, t.sort_title ASC, t.id ASC"),
        "duration" => format!("t.duration_sec {dir}, t.sort_title ASC, t.id ASC"),
        "quality" => format!("t.bit_depth {dir}, t.sample_rate {dir}, t.sort_title ASC, t.id ASC"),
        _ => format!(
            "t.sort_artist {dir}, t.sort_album ASC, t.disc_number ASC, t.track_number ASC, t.sort_title ASC, t.id ASC"
        ),
    }
}

fn query_tracks_conn(conn: &Connection, f: &TrackFilter) -> Result<(Vec<Track>, i32)> {
    let (where_sql, bind_vals) = build_track_filter_where(f);
    let count_sql = format!("SELECT COUNT(*) FROM tracks t {where_sql}");
    let total: i32 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(bind_vals.iter()),
        |r| r.get(0),
    )?;

    let order_by = track_order_by(f);
    let limit = if f.limit <= 0 {
        500
    } else {
        f.limit.min(100_000)
    };
    let offset = f.offset.max(0);

    let mut query_vals = bind_vals;
    query_vals.push(Value::Integer(i64::from(limit)));
    let lim_idx = query_vals.len();
    query_vals.push(Value::Integer(i64::from(offset)));
    let off_idx = query_vals.len();

    let sql = format!(
        "SELECT {TRACK_SELECT_COLS_T}
         FROM tracks t
         {where_sql}
         ORDER BY {order_by}
         LIMIT ?{lim_idx} OFFSET ?{off_idx}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(query_vals.iter()), row_to_track)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok((out, total))
}

fn list_artists_conn(
    conn: &Connection,
    f: &FacetFilter,
    search: bool,
) -> Result<(Vec<ArtistSummary>, i32)> {
    let mut clauses: Vec<String> = vec!["a.artist != ''".into()];
    let mut bind_vals: Vec<Value> = Vec::new();

    // Match SearchIdentity: track-only containers belong in the remote
    // album tier, while their individual tracks remain library results.
    if search {
        clauses.push("a.is_partial = 0".into());
    }
    if !f.include_unavailable {
        clauses.push("a.available = 1".into());
    }
    let st = f.source_type.trim().to_ascii_lowercase();
    if !st.is_empty() && st != "all" {
        bind_vals.push(Value::Text(st));
        clauses.push(format!("a.source_type = ?{}", bind_vals.len()));
    }
    let prov = f.provider.trim().to_ascii_lowercase();
    if !prov.is_empty() && prov != "all" {
        bind_vals.push(Value::Text(prov));
        clauses.push(format!("a.provider = ?{}", bind_vals.len()));
    }
    if !f.genre.trim().is_empty() {
        bind_vals.push(Value::Text(f.genre.trim().to_lowercase()));
        clauses.push(format!("LOWER(a.genre) = ?{}", bind_vals.len()));
    }
    if !f.query.trim().is_empty() {
        let like = format!("%{}%", f.query.trim().to_lowercase());
        bind_vals.push(Value::Text(like));
        let like = format!("LOWER(a.artist) LIKE ?{}", bind_vals.len());
        // Preserve substring matches, but let search find accented artists just
        // as it finds their albums and tracks through unicode61.
        let fts = build_fts_query(&f.query);
        if search && !fts.is_empty() {
            bind_vals.push(Value::Text(format!("artist : ({fts})")));
            clauses.push(format!(
                "({like} OR a.id IN (SELECT album_id FROM albums_fts WHERE albums_fts MATCH ?{}))",
                bind_vals.len()
            ));
        } else {
            clauses.push(like);
        }
    }

    let where_sql = format!("WHERE {}", clauses.join(" AND "));
    let count_sql = format!("SELECT COUNT(DISTINCT LOWER(a.artist)) FROM albums a {where_sql}");
    let total: i32 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(bind_vals.iter()),
        |r| r.get(0),
    )?;

    let limit = if f.limit <= 0 { 200 } else { f.limit.min(5000) };
    let offset = f.offset.max(0);

    let mut query_vals = bind_vals;
    query_vals.push(Value::Integer(i64::from(limit)));
    let lim_idx = query_vals.len();
    query_vals.push(Value::Integer(i64::from(offset)));
    let off_idx = query_vals.len();

    let sql = format!(
        "SELECT MIN(a.artist) AS name,
                COUNT(DISTINCT CASE WHEN a.version_group_id != '' THEN a.version_group_id ELSE a.id END) AS album_count,
                COALESCE(SUM(CASE WHEN a.is_primary = 1 THEN a.track_count ELSE 0 END), 0) AS track_count,
                MAX(CASE WHEN a.artwork_url != '' THEN a.artwork_url ELSE '' END) AS artwork_url,
                GROUP_CONCAT(DISTINCT a.provider) AS providers,
                MIN(a.sort_artist) AS sort_key
         FROM albums a
         {where_sql}
         GROUP BY LOWER(a.artist)
         ORDER BY sort_key ASC, LOWER(name) ASC
         LIMIT ?{lim_idx} OFFSET ?{off_idx}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(query_vals.iter()), |r| {
        let raw_provs: Option<String> = r.get(4)?;
        let mut providers: Vec<String> = raw_provs
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        providers.sort();
        providers.dedup();
        Ok(ArtistSummary {
            name: r.get(0)?,
            album_count: r.get(1)?,
            track_count: r.get(2)?,
            artwork_url: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            providers,
        })
    })?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok((out, total))
}

fn list_genres_conn(conn: &Connection, f: &FacetFilter) -> Result<(Vec<GenreSummary>, i32)> {
    let mut clauses: Vec<String> = vec!["a.genre != ''".into()];
    let mut bind_vals: Vec<Value> = Vec::new();

    if !f.include_unavailable {
        clauses.push("a.available = 1".into());
    }
    let st = f.source_type.trim().to_ascii_lowercase();
    if !st.is_empty() && st != "all" {
        bind_vals.push(Value::Text(st));
        clauses.push(format!("a.source_type = ?{}", bind_vals.len()));
    }
    let prov = f.provider.trim().to_ascii_lowercase();
    if !prov.is_empty() && prov != "all" {
        bind_vals.push(Value::Text(prov));
        clauses.push(format!("a.provider = ?{}", bind_vals.len()));
    }
    if !f.query.trim().is_empty() {
        let like = format!("%{}%", f.query.trim().to_lowercase());
        bind_vals.push(Value::Text(like));
        clauses.push(format!("LOWER(a.genre) LIKE ?{}", bind_vals.len()));
    }

    let where_sql = format!("WHERE {}", clauses.join(" AND "));
    let count_sql = format!("SELECT COUNT(DISTINCT LOWER(a.genre)) FROM albums a {where_sql}");
    let total: i32 = conn.query_row(
        &count_sql,
        rusqlite::params_from_iter(bind_vals.iter()),
        |r| r.get(0),
    )?;

    let limit = if f.limit <= 0 { 200 } else { f.limit.min(5000) };
    let offset = f.offset.max(0);

    let mut query_vals = bind_vals;
    query_vals.push(Value::Integer(i64::from(limit)));
    let lim_idx = query_vals.len();
    query_vals.push(Value::Integer(i64::from(offset)));
    let off_idx = query_vals.len();

    let sql = format!(
        "SELECT MIN(a.genre) AS name,
                COUNT(DISTINCT CASE WHEN a.version_group_id != '' THEN a.version_group_id ELSE a.id END) AS album_count,
                COALESCE(SUM(CASE WHEN a.is_primary = 1 THEN a.track_count ELSE 0 END), 0) AS track_count
         FROM albums a
         {where_sql}
         GROUP BY LOWER(a.genre)
         ORDER BY album_count DESC, LOWER(name) ASC
         LIMIT ?{lim_idx} OFFSET ?{off_idx}"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(query_vals.iter()), |r| {
        Ok(GenreSummary {
            name: r.get(0)?,
            album_count: r.get(1)?,
            track_count: r.get(2)?,
        })
    })?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok((out, total))
}

pub fn build_fts_query(raw: &str) -> String {
    const MAX_FTS_CHARS: usize = 512;
    const MAX_FTS_TOKENS: usize = 32;
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in raw.trim().chars().take(MAX_FTS_CHARS) {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            tokens.push(format!("\"{}\"*", cur.replace('"', "")));
            cur.clear();
            if tokens.len() >= MAX_FTS_TOKENS {
                break;
            }
        }
    }
    if !cur.is_empty() && tokens.len() < MAX_FTS_TOKENS {
        tokens.push(format!("\"{}\"*", cur.replace('"', "")));
    }
    tokens.join(" ")
}

pub(super) fn normalize_search_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

pub(super) fn score_search_text(candidate: &str, norm_q: &str, q_tokens: &[&str]) -> i32 {
    if norm_q.is_empty() {
        return 0;
    }
    let cand = normalize_search_text(candidate);
    if cand.is_empty() {
        return 0;
    }
    if cand == norm_q {
        return 1000;
    }
    let trimmed = cand.strip_prefix("the ").unwrap_or(&cand);
    if trimmed != cand && trimmed == norm_q {
        return 960;
    }
    if cand.starts_with(norm_q) {
        return 820 - ((cand.len().saturating_sub(norm_q.len())) as i32).min(120);
    }
    if trimmed != cand && trimmed.starts_with(norm_q) {
        return 790 - ((trimmed.len().saturating_sub(norm_q.len())) as i32).min(120);
    }
    let words: Vec<&str> = cand.split_whitespace().collect();
    if !q_tokens.is_empty() {
        let all_prefix = q_tokens
            .iter()
            .all(|qt| words.iter().any(|w| w.starts_with(qt)));
        if all_prefix {
            return 620 - ((cand.len().saturating_sub(norm_q.len())) as i32).min(120);
        }
    }
    if cand.contains(norm_q) {
        return 420 - ((cand.len().saturating_sub(norm_q.len())) as i32).min(120);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::types::{SOURCE_QOBUZ, SOURCE_TYPE_LOCAL, SOURCE_TYPE_REMOTE};

    fn mk_album(id: &str, title: &str, artist: &str, genre: &str, year: i32) -> Album {
        Album {
            id: id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: title.into(),
            artist: artist.into(),
            genre: genre.into(),
            year,
            available: true,
            ..Default::default()
        }
    }

    fn mk_track(id: &str, album_id: &str, title: &str, artist: &str, album: &str) -> Track {
        Track {
            id: id.into(),
            album_id: album_id.into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            available: true,
            ..Default::default()
        }
    }

    fn seed_local(store: &LibraryStore, albums: &[Album], tracks: &[Track]) {
        store
            .replace_provider(SOURCE_LOCAL, SOURCE_TYPE_LOCAL, albums, tracks, true)
            .unwrap();
    }

    #[test]
    fn build_fts_query_tokenizes_punctuation_and_caps_tokens() {
        assert_eq!(build_fts_query(""), "");
        assert_eq!(build_fts_query("   "), "");
        assert_eq!(build_fts_query("!!! ???"), "");
        assert_eq!(build_fts_query("So What!"), "\"so\"* \"what\"*");
        assert_eq!(build_fts_query("AC/DC"), "\"ac\"* \"dc\"*");

        let many: Vec<String> = (0..40).map(|i| format!("tok{i}")).collect();
        let tokens = build_fts_query(&many.join(" "));
        assert_eq!(tokens.split(' ').count(), 32);
        assert!(tokens.starts_with("\"tok0\"*"));
    }

    #[test]
    fn query_albums_filters_by_artist_genre_and_sorts() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb1 = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let alb2 = mk_album("local:a2", "Bitches Brew", "Miles Davis", "Jazz", 1970);
        let alb3 = mk_album("local:a3", "Blues Suite", "Charles Mingus", "Blues", 1960);
        seed_local(&store, &[alb1, alb2, alb3], &[]);

        let (rows, total) = store.query_albums(&AlbumFilter::default()).unwrap();
        assert_eq!(total, 3);
        // Default sort is by artist.
        assert_eq!(rows[0].artist, "Charles Mingus");

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                artist: "MILES DAVIS".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 2);
        assert!(rows.iter().all(|a| a.artist == "Miles Davis"));

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                genre: "blues".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].id, "local:a3");

        let (_, total) = store
            .query_albums(&AlbumFilter {
                artist: "Miles Davis".into(),
                genre: "Blues".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 0);

        // Year sort is descending.
        let (rows, _) = store
            .query_albums(&AlbumFilter {
                sort: "year".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows[0].year, 1970);
        assert_eq!(rows[2].year, 1959);

        // Title sort strips leading articles.
        let (rows, _) = store
            .query_albums(&AlbumFilter {
                sort: "title".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows[0].title, "Bitches Brew");
        assert_eq!(rows[1].title, "Blues Suite");
        assert_eq!(rows[2].title, "Kind of Blue");
    }

    #[test]
    fn query_albums_respects_availability_limit_and_offset() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb1 = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let alb2 = mk_album("local:a2", "Bitches Brew", "Miles Davis", "Jazz", 1970);
        let alb3 = mk_album("local:a3", "Blues Suite", "Charles Mingus", "Blues", 1960);
        seed_local(&store, &[alb1.clone(), alb2.clone(), alb3.clone()], &[]);

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                limit: 2,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 3);
        assert_eq!(rows.len(), 2);

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                limit: 2,
                offset: 2,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 3);
        assert_eq!(rows.len(), 1);

        // Soft-delete a3, then availability toggles the default result set.
        seed_local(&store, &[alb1, alb2], &[]);
        let (_, total) = store.query_albums(&AlbumFilter::default()).unwrap();
        assert_eq!(total, 2);
        let (rows, total) = store
            .query_albums(&AlbumFilter {
                include_unavailable: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 3);
        assert!(rows.iter().any(|a| a.id == "local:a3" && !a.available));
    }

    #[test]
    fn query_albums_provider_filter_is_case_insensitive() {
        let store = LibraryStore::open(":memory:").unwrap();
        let local = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        seed_local(&store, &[local], &[]);
        let remote = Album {
            id: "qobuz:b1".into(),
            source: SOURCE_QOBUZ.into(),
            source_type: SOURCE_TYPE_REMOTE.into(),
            provider: SOURCE_QOBUZ.into(),
            title: "Ascenseur Pour l'Echafaud".into(),
            artist: "Miles Davis".into(),
            available: true,
            ..Default::default()
        };
        store
            .replace_provider(SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, &[remote], &[], true)
            .unwrap();

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                provider: "QOBUZ".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].id, "qobuz:b1");

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                source_type: "local".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].id, "local:a1");
    }

    #[test]
    fn query_albums_group_versions_returns_only_primary_edition() {
        let store = LibraryStore::open(":memory:").unwrap();
        let hires = Album {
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
        seed_local(&store, &[hires, mp3], &[]);

        let (_, total) = store.query_albums(&AlbumFilter::default()).unwrap();
        assert_eq!(total, 2);

        let (rows, total) = store
            .query_albums(&AlbumFilter {
                group_versions: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].id, "local:v1");
        assert!(rows[0].is_primary);
        assert!(!rows[0].version_group_id.is_empty());
    }

    #[test]
    fn batched_recording_keys_match_individual_album_queries() {
        let catalog = crate::library::Catalog::new_in_memory(vec![]);
        assert!(catalog.recording_keys(&[]).unwrap().is_empty());
        let ids = ["local:a", "local:b"];
        for id in ids {
            let album = mk_album(id, id, "Artist", "Jazz", 2025);
            let tracks: Vec<_> = (1..=108)
                .rev()
                .map(|i| {
                    let mut t = mk_track(&format!("{id}:{i}"), id, "Track", "Artist", id);
                    t.track_number = i;
                    t.mb_recording_id = format!("recording-{id}-{i}");
                    t.isrc = format!("USABC23{i:05}");
                    t
                })
                .collect();
            catalog
                .store()
                .upsert_album_with_tracks(&album, &tracks)
                .unwrap();
        }
        let batch = catalog.recording_keys(&ids).unwrap();
        for id in ids {
            let (tracks, _) = catalog
                .query_tracks(&TrackFilter {
                    album_id: id.into(),
                    limit: 100,
                    ..Default::default()
                })
                .unwrap();
            let expected: Vec<_> = tracks
                .into_iter()
                .map(|t| (t.mb_recording_id, t.isrc))
                .collect();
            assert_eq!(expected.len(), 100);
            assert_eq!(batch[id], expected);
        }
    }

    #[test]
    fn query_tracks_sorts_filters_and_pages() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.disc_number = 1;
        t1.track_number = 1;
        t1.duration_sec = 545;
        let mut t2 = mk_track(
            "local:t2",
            "local:a1",
            "Blue in Green",
            "Miles Davis",
            "Kind of Blue",
        );
        t2.disc_number = 1;
        t2.track_number = 2;
        t2.duration_sec = 337;
        let mut t3 = mk_track(
            "local:t3",
            "local:a1",
            "Flamenco Sketches",
            "Miles Davis",
            "Kind of Blue",
        );
        t3.disc_number = 1;
        t3.track_number = 3;
        t3.duration_sec = 552;
        seed_local(&store, &[alb], &[t1, t2, t3]);

        // Default ordering follows disc/track within artist/album.
        let (rows, total) = store.query_tracks(&TrackFilter::default()).unwrap();
        assert_eq!(total, 3);
        let ids: Vec<&str> = rows.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["local:t1", "local:t2", "local:t3"]);

        // Title sort + desc direction.
        let (rows, _) = store
            .query_tracks(&TrackFilter {
                sort: "title".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows[0].title, "Blue in Green");
        let (rows, _) = store
            .query_tracks(&TrackFilter {
                sort: "title".into(),
                sort_dir: "DESC".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows[0].title, "So What");

        // Duration sort ascending.
        let (rows, _) = store
            .query_tracks(&TrackFilter {
                sort: "duration".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(rows[0].duration_sec, 337);

        // Pagination keeps the total stable.
        let (rows, total) = store
            .query_tracks(&TrackFilter {
                limit: 2,
                offset: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 3);
        assert_eq!(rows[0].id, "local:t2");
    }

    #[test]
    fn query_tracks_matches_artist_via_album_artist_and_case_insensitive_fields() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Compilation", "Various", "Jazz", 2000);
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.genre = "Jazz".into();
        let mut t2 = mk_track(
            "local:t2",
            "local:a1",
            "Take Five",
            "Dave Brubeck",
            "Compilation",
        );
        t2.album_artist = "Miles Davis".into();
        t2.genre = "Jazz".into();
        seed_local(&store, &[alb], &[t1, t2]);

        let (rows, total) = store
            .query_tracks(&TrackFilter {
                artist: "MILES DAVIS".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 2);
        assert!(rows.iter().any(|t| t.id == "local:t1"));
        assert!(rows.iter().any(|t| t.id == "local:t2"));

        let (_, total) = store
            .query_tracks(&TrackFilter {
                album: "kind of blue".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);

        let (_, total) = store
            .query_tracks(&TrackFilter {
                album_id: "local:a1".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 2);

        let (_, total) = store
            .query_tracks(&TrackFilter {
                genre: "jazz".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 2);
    }

    #[test]
    fn query_tracks_fts_prefix_and_availability() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let t1 = mk_track(
            "local:t1",
            "local:a1",
            "Flamenco Sketches",
            "Miles Davis",
            "Kind of Blue",
        );
        let mut t2 = mk_track(
            "local:t2",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t2.available = false;
        seed_local(&store, &[alb], &[t1, t2]);

        // FTS matches on token prefixes.
        let (rows, total) = store
            .query_tracks(&TrackFilter {
                query: "flam".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].id, "local:t1");

        // Unavailable tracks are hidden by default but included on request.
        let (_, total) = store.query_tracks(&TrackFilter::default()).unwrap();
        assert_eq!(total, 1);
        let (rows, total) = store
            .query_tracks(&TrackFilter {
                include_unavailable: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 2);
        assert!(rows.iter().any(|t| t.id == "local:t2" && !t.available));
    }

    #[test]
    fn get_track_and_get_album_shape_results() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.disc_number = 1;
        t1.track_number = 1;
        let mut t2 = mk_track(
            "local:t2",
            "local:a1",
            "Blue in Green",
            "Miles Davis",
            "Kind of Blue",
        );
        t2.disc_number = 1;
        t2.track_number = 2;
        seed_local(&store, &[alb], &[t1, t2]);

        assert!(store.get_track("local:missing").unwrap().is_none());
        let t = store.get_track("local:t1").unwrap().unwrap();
        assert_eq!(t.title, "So What");
        assert!(t.in_library && t.available);

        let album = store.get_album("local:a1").unwrap().unwrap();
        assert_eq!(album.tracks.len(), 2);
        assert_eq!(album.tracks[0].id, "local:t1");
        assert_eq!(album.tracks[1].id, "local:t2");
        assert_eq!(album.version_count, 1);
        assert!(album.versions.is_empty());
        assert!(store.get_album("local:missing").unwrap().is_none());
        assert!(store.has_album("local:a1"));
        assert!(!store.has_album("local:missing"));
    }

    #[test]
    fn get_track_by_artwork_url_only_matches_available_rows() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.artwork_url = "/media/art/0123456789abcdef".into();
        let mut t2 = mk_track(
            "local:t2",
            "local:a1",
            "Blue in Green",
            "Miles Davis",
            "Kind of Blue",
        );
        t2.artwork_url = "/media/art/fedcba9876543210".into();
        t2.available = false;
        seed_local(&store, &[alb], &[t1, t2]);

        let hit = store
            .get_track_by_artwork_url("/media/art/0123456789abcdef")
            .unwrap();
        assert_eq!(hit.unwrap().id, "local:t1");
        assert!(
            store
                .get_track_by_artwork_url("/media/art/fedcba9876543210")
                .unwrap()
                .is_none()
        );
        assert!(store.get_track_by_artwork_url("/nope").unwrap().is_none());
    }

    #[test]
    fn list_local_art_hashes_filters_by_provider_and_hex_shape() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.artwork_url = "/media/art/0123456789abcdef".into();
        let mut t2 = mk_track(
            "local:t2",
            "local:a1",
            "Blue in Green",
            "Miles Davis",
            "Kind of Blue",
        );
        t2.artwork_url = "/media/art/NOTHEX00000000".into();
        let mut t3 = mk_track(
            "local:t3",
            "local:a1",
            "Flamenco Sketches",
            "Miles Davis",
            "Kind of Blue",
        );
        t3.artwork_url = "/media/art/short".into();
        let mut t4 = mk_track(
            "local:t4",
            "local:a1",
            "All Blues",
            "Miles Davis",
            "Kind of Blue",
        );
        t4.artwork_url = "https://example.com/cover.jpg".into();
        seed_local(&store, &[alb], &[t1, t2, t3, t4]);

        let remote_alb = Album {
            id: "qobuz:b1".into(),
            source: SOURCE_QOBUZ.into(),
            source_type: SOURCE_TYPE_REMOTE.into(),
            provider: SOURCE_QOBUZ.into(),
            title: "Remote Album".into(),
            artist: "X".into(),
            available: true,
            ..Default::default()
        };
        let mut t5 = mk_track("qobuz:t5", "qobuz:b1", "Remote", "X", "B");
        t5.source = SOURCE_QOBUZ.into();
        t5.source_type = SOURCE_TYPE_REMOTE.into();
        t5.provider = SOURCE_QOBUZ.into();
        t5.artwork_url = "/media/art/aaaaaaaabbbbbbbb".into();
        store
            .replace_provider(SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, &[remote_alb], &[t5], true)
            .unwrap();

        assert_eq!(store.list_local_art_hashes().unwrap(), ["0123456789abcdef"]);
    }

    #[test]
    fn list_local_rec_index_rows_limits_to_available_local_tracks() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.isrc = "USBN15900001".into();
        t1.available = false;
        seed_local(&store, &[alb], std::slice::from_ref(&t1));
        let remote_alb = Album {
            id: "qobuz:b1".into(),
            source: SOURCE_QOBUZ.into(),
            source_type: SOURCE_TYPE_REMOTE.into(),
            provider: SOURCE_QOBUZ.into(),
            title: "Remote".into(),
            artist: "X".into(),
            available: true,
            ..Default::default()
        };
        let mut t2 = mk_track("qobuz:t2", "qobuz:b1", "Remote", "X", "Remote");
        t2.source = SOURCE_QOBUZ.into();
        t2.source_type = SOURCE_TYPE_REMOTE.into();
        t2.provider = SOURCE_QOBUZ.into();
        store
            .replace_provider(SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, &[remote_alb], &[t2], true)
            .unwrap();

        assert!(store.list_local_rec_index_rows(10).unwrap().is_empty());

        // Make the local track available and confirm the projection shape.
        let mut t1_ok = t1;
        t1_ok.available = true;
        let alb_again = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        seed_local(&store, &[alb_again], &[t1_ok]);
        let rows = store.list_local_rec_index_rows(1).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "local:t1");
        assert_eq!(rows[0].isrc, "USBN15900001");
    }

    #[test]
    fn artist_name_by_qobuz_id_prefers_tracks_then_albums() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        alb.qobuz_artist_id = 200;
        let mut t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        t1.qobuz_artist_id = 100;
        seed_local(&store, &[alb], &[t1]);

        assert_eq!(
            store.artist_name_by_qobuz_id(100).as_deref(),
            Some("Miles Davis")
        );
        assert_eq!(store.artist_name_by_qobuz_id(0), None);
        assert_eq!(store.artist_name_by_qobuz_id(-1), None);
        assert_eq!(store.artist_name_by_qobuz_id(999), None);

        // Album-only artist falls back to the albums table.
        let mut alb2 = mk_album(
            "local:a2",
            "Mingus Big Band Town",
            "Charles Mingus",
            "Jazz",
            1998,
        );
        alb2.qobuz_artist_id = 300;
        seed_local(&store, &[alb2], &[]);
        assert_eq!(
            store.artist_name_by_qobuz_id(300).as_deref(),
            Some("Charles Mingus")
        );
    }

    #[test]
    fn list_artists_groups_case_insensitively_and_skips_empty() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut a1 = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        a1.track_count = 9;
        let mut a2 = mk_album("local:a2", "Bitches Brew", "Miles Davis", "Jazz", 1970);
        a2.track_count = 8;
        let mut a3 = mk_album("local:a3", "Dummy Album", "miles davis", "Jazz", 2001);
        a3.track_count = 4;
        let a4 = mk_album("local:a4", "No Artist", "", "Jazz", 2002);
        seed_local(&store, &[a1, a2, a3, a4], &[]);

        let (rows, total) = store.list_artists(&FacetFilter::default()).unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows.len(), 1);
        // Case-insensitive grouping merges "miles davis" into "Miles Davis";
        // track_count only counts primary editions.
        assert_eq!(rows[0].name, "Miles Davis");
        assert_eq!(rows[0].album_count, 3);
        assert_eq!(rows[0].track_count, 9 + 8 + 4);

        let (rows, total) = store
            .list_artists(&FacetFilter {
                query: "miles".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows.len(), 1);

        let (_, total) = store
            .list_artists(&FacetFilter {
                query: "nobody".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 0);
    }

    #[test]
    fn list_genres_orders_by_album_count_and_skips_empty() {
        let store = LibraryStore::open(":memory:").unwrap();
        let mut a1 = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        a1.track_count = 9;
        let mut a2 = mk_album("local:a2", "Bitches Brew", "Miles Davis", "Jazz", 1970);
        a2.track_count = 8;
        let a3 = mk_album("local:a3", "Blues Suite", "Charles Mingus", "Blues", 1960);
        let a4 = mk_album("local:a4", "No Genre", "Charles Mingus", "", 2002);
        seed_local(&store, &[a1, a2, a3, a4], &[]);

        let (rows, total) = store.list_genres(&FacetFilter::default()).unwrap();
        assert_eq!(total, 2);
        assert_eq!(rows[0].name, "Jazz");
        assert_eq!(rows[0].album_count, 2);
        assert_eq!(rows[0].track_count, 17);
        assert_eq!(rows[1].name, "Blues");

        let (rows, total) = store
            .list_genres(&FacetFilter {
                query: "lue".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 1);
        assert_eq!(rows[0].name, "Blues");
    }

    #[test]
    fn unified_search_ranks_exact_artist_and_track_hits() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        let beatles = mk_album("local:a2", "Abbey Road", "The Beatles", "Rock", 1969);
        let t2 = mk_track(
            "local:t2",
            "local:a2",
            "Come Together",
            "The Beatles",
            "Abbey Road",
        );
        seed_local(&store, &[alb, beatles], &[t1, t2]);

        let empty = store.unified_search("   ", 10).unwrap();
        assert!(empty.top_result.is_none());
        assert!(empty.artists.is_empty() && empty.albums.is_empty() && empty.tracks.is_empty());

        let res = store.unified_search("miles davis", 10).unwrap();
        let top = res.top_result.unwrap();
        assert_eq!(top.kind, "artist");
        assert_eq!(top.artist.unwrap().name, "Miles Davis");

        // "The Beatles" matches an exact query of "beatles" via the leading-article rule.
        let res = store.unified_search("beatles", 10).unwrap();
        let top = res.top_result.unwrap();
        assert_eq!(top.kind, "artist");
        assert_eq!(top.artist.unwrap().name, "The Beatles");

        // A track title hit wins the top slot for its exact query.
        let res = store.unified_search("so what", 10).unwrap();
        let top = res.top_result.unwrap();
        assert_eq!(top.kind, "track");
        assert_eq!(top.track.unwrap().id, "local:t1");
    }

    #[test]
    fn unified_search_applies_limit_to_each_section() {
        let store = LibraryStore::open(":memory:").unwrap();
        let alb = mk_album("local:a1", "Kind of Blue", "Miles Davis", "Jazz", 1959);
        let t1 = mk_track(
            "local:t1",
            "local:a1",
            "So What",
            "Miles Davis",
            "Kind of Blue",
        );
        let alb2 = mk_album("local:a2", "Miles Ahead", "Miles Davis", "Jazz", 1957);
        let t2 = mk_track(
            "local:t2",
            "local:a2",
            "Miles Ahead",
            "Miles Davis",
            "Miles Ahead",
        );
        seed_local(&store, &[alb, alb2], &[t1, t2]);

        let res = store.unified_search("miles", 1).unwrap();
        assert!(res.artists.len() <= 1);
        assert!(res.albums.len() <= 1);
        assert!(res.tracks.len() <= 1);
        assert!(res.top_result.is_some());
    }

    #[test]
    fn unified_search_includes_matching_playlists() {
        let store = LibraryStore::open(":memory:").unwrap();
        let input = || crate::library::PlaylistTrackInput {
            track_id: "local:t1".to_string(),
            title: "So What".to_string(),
            artist: "Miles Davis".to_string(),
            album: "Kind of Blue".to_string(),
            album_id: String::new(),
            duration_sec: 0,
            artwork_url: String::new(),
            isrc: String::new(),
        };
        store
            .create_playlist("Jazz Nights", "late sets", &[input()])
            .unwrap();
        store.create_playlist("Rock Hits", "", &[]).unwrap();

        let res = store.unified_search("jazz", 10).unwrap();
        assert_eq!(res.playlists.len(), 1);
        assert_eq!(res.playlists[0].name, "Jazz Nights");

        let none = store.unified_search("classical", 10).unwrap();
        assert!(none.playlists.is_empty());
    }

    #[test]
    fn playlist_search_scores_like_other_sections() {
        let store = LibraryStore::open(":memory:").unwrap();
        // "Vol. 2" is created second so recency would put it first under the
        // old two-pass ordering.
        store
            .create_playlist("Jazz Nights Vol. 2", "", &[])
            .unwrap();
        store.create_playlist("Jazz Nights", "", &[]).unwrap();
        store
            .create_playlist("Late Sets", "smooth jazz after hours", &[])
            .unwrap();

        // Exact name wins over the more recently updated partial match.
        let res = store.unified_search("jazz nights", 10).unwrap();
        let names: Vec<&str> = res.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.first(), Some(&"Jazz Nights"));

        // Reordered tokens match via the all-tokens-prefix tier.
        let res = store.unified_search("night jazz", 10).unwrap();
        assert!(res.playlists.iter().any(|p| p.name == "Jazz Nights"));

        // A description-only match never outranks any name match.
        let res = store.unified_search("jazz", 10).unwrap();
        let names: Vec<&str> = res.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.last(), Some(&"Late Sets"));
        assert!(names.contains(&"Jazz Nights"));
    }

    #[test]
    fn punctuation_only_query_matches_nothing() {
        let store = LibraryStore::open(":memory:").unwrap();
        store.create_playlist("Jazz Nights", "", &[]).unwrap();
        let res = store.unified_search("!!!", 10).unwrap();
        assert!(res.playlists.is_empty());
        assert!(res.artists.is_empty());
        assert!(res.albums.is_empty());
        assert!(res.tracks.is_empty());
    }

    #[test]
    fn unified_search_keeps_candidates_beyond_the_old_32_cap() {
        let store = LibraryStore::open(":memory:").unwrap();
        // 40 albums/tracks all matching "jazz" via genre; the pre-fix
        // candidate cap of 32 would drop the alphabetically late ones before
        // ranking ever sees them.
        let mut albums = Vec::new();
        let mut tracks = Vec::new();
        for i in 0..40 {
            let id = format!("local:a{i:02}");
            albums.push(mk_album(
                &id,
                &format!("Album {i:02}"),
                &format!("Artist {i:02}"),
                "Jazz",
                2000,
            ));
            let mut tr = mk_track(
                &format!("local:t{i:02}"),
                &id,
                &format!("Song {i:02}"),
                &format!("Artist {i:02}"),
                &format!("Album {i:02}"),
            );
            tr.genre = "Jazz".into();
            tracks.push(tr);
        }
        seed_local(&store, &albums, &tracks);

        let res = store.unified_search("jazz", 50).unwrap();
        assert_eq!(res.tracks.len(), 40);
        assert_eq!(res.albums.len(), 40);
    }

    #[test]
    fn queries_after_close_report_not_found() {
        let store = LibraryStore::open(":memory:").unwrap();
        store.close();
        assert!(matches!(
            store.query_tracks(&TrackFilter::default()),
            Err(LibraryError::NotFound)
        ));
        assert!(matches!(
            store.query_albums(&AlbumFilter::default()),
            Err(LibraryError::NotFound)
        ));
        assert!(!store.has_album("local:a1"));
    }
}
