use super::*;

#[test]
fn sort_and_version_keys() {
    assert_eq!(sort_key("The Beatles"), "beatles");
    assert_eq!(sort_key("A Tribe Called Quest"), "tribe called quest");
    assert_eq!(
        version_key("Pink Floyd", "Dark Side of the Moon (2011 Remaster)"),
        version_key("Pink Floyd", "Dark Side of the Moon")
    );
    assert!(
        quality_rank("FLAC", 24, 192000, SOURCE_TYPE_LOCAL)
            > quality_rank("FLAC", 16, 44100, SOURCE_TYPE_REMOTE)
    );
}

#[test]
fn store_prefs_credentials_and_search() {
    let cat = Catalog::new_in_memory(vec![]);
    assert_eq!(
        cat.schema_version().unwrap(),
        crate::library::migrations::latest_version()
    );

    cat.set_pref(PREF_STREAM_MODE, "direct").unwrap();
    assert_eq!(
        cat.get_pref(PREF_STREAM_MODE).unwrap().as_deref(),
        Some("direct")
    );
    cat.delete_pref(PREF_STREAM_MODE).unwrap();
    assert_eq!(cat.get_pref(PREF_STREAM_MODE).unwrap(), None);

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Cred {
        token: String,
    }
    cat.set_provider_credentials(
        "qobuz",
        &Cred {
            token: "abc".into(),
        },
    )
    .unwrap();
    let got: Option<Cred> = cat.get_provider_credentials("qobuz").unwrap();
    assert_eq!(
        got,
        Some(Cred {
            token: "abc".into()
        })
    );
}

#[tokio::test]
async fn empty_folder_cover_is_not_advertised_and_can_be_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let cover = dir.path().join("cover.jpg");
    std::fs::write(dir.path().join("01.flac"), b"fLaC").unwrap();
    std::fs::write(&cover, []).unwrap();
    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    cat.scan().await.unwrap();
    let album = cat
        .query_albums(&AlbumFilter::default())
        .unwrap()
        .0
        .remove(0);
    assert!(album.artwork_url.is_empty(), "{}", album.artwork_url);
    assert!(
        cat.album(&album.id).unwrap().tracks[0]
            .artwork_url
            .is_empty()
    );

    let generation = cat.catalog_generation();
    cat.scan().await.unwrap();
    assert_eq!(
        cat.catalog_generation(),
        generation,
        "still-empty covers must not invalidate the catalog"
    );

    // No change to the audio file: a later scan must still notice a repaired cover.
    image::RgbImage::new(4, 4).save(&cover).unwrap();
    cat.scan().await.unwrap();
    let art = cat.album(&album.id).unwrap().artwork_url;
    assert!(
        cat.cover_art_by_hash(art.strip_prefix("/media/art/").unwrap())
            .is_some()
    );
}

#[tokio::test]
async fn incremental_scan_finds_new_art_even_if_the_first_scan_had_no_cover_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("01.flac"), b"fLaC").unwrap();
    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    cat.scan().await.unwrap();
    image::RgbImage::new(4, 4)
        .save(dir.path().join("folder.jpg"))
        .unwrap();
    cat.scan().await.unwrap();
    let tracks = cat.query_tracks(&TrackFilter::default()).unwrap().0;
    assert!(tracks[0].artwork_url.starts_with("/media/art/"));
}

#[tokio::test]
async fn scan_local_wav_and_fts_search() {
    let dir = tempfile::tempdir().unwrap();
    let alb_dir = dir.path().join("Kind of Blue");
    std::fs::create_dir_all(&alb_dir).unwrap();
    let wav_path = alb_dir.join("So What.wav");

    // Write a minimal valid 16-bit 44.1kHz stereo WAV header + 1 sec of silence.
    let mut wav = Vec::new();
    let data_size: u32 = 44100 * 4;
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&44100u32.to_le_bytes());
    wav.extend_from_slice(&(44100u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.resize(44 + data_size as usize, 0);
    std::fs::write(&wav_path, &wav).unwrap();

    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    let n = cat.scan().await.unwrap();
    assert_eq!(n, 1);

    let (albums, total) = cat.query_albums(&AlbumFilter::default()).unwrap();
    assert_eq!(total, 1);
    assert_eq!(albums[0].title, "Kind of Blue");
    assert_eq!(albums[0].max_sample_rate, 44100);
    assert_eq!(albums[0].max_bit_depth, 16);

    let search = cat.unified_search("So What", 10).unwrap();
    assert_eq!(search.tracks.len(), 1);
    assert_eq!(search.tracks[0].title, "So What");

    // Record play & check heavy rotation.
    cat.record_play(&search.tracks[0]);
    let hr = cat.heavy_rotation(30, 10).unwrap();
    assert_eq!(hr.len(), 1);
    assert_eq!(hr[0].recent_plays, 1);
}

#[tokio::test]
async fn incremental_scan_uses_now_for_new_files_with_old_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let make_wav = |path: &std::path::Path| {
        let mut wav = Vec::new();
        let data_size: u32 = 44100 * 4;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_size).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&44100u32.to_le_bytes());
        wav.extend_from_slice(&(44100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_size.to_le_bytes());
        wav.resize(wav.len() + data_size as usize, 0);
        std::fs::write(path, wav).unwrap();
    };

    let first_dir = dir.path().join("Kind of Blue");
    std::fs::create_dir_all(&first_dir).unwrap();
    make_wav(&first_dir.join("So What.wav"));

    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    assert_eq!(cat.scan().await.unwrap(), 1);

    // Add a brand-new album whose file mtime is backdated to 2020 (like a copied folder).
    let second_dir = dir.path().join("Waltz For Debby");
    std::fs::create_dir_all(&second_dir).unwrap();
    let second_path = second_dir.join("My Foolish Heart.wav");
    make_wav(&second_path);
    let old_mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_583_120_811);
    std::fs::File::options()
        .write(true)
        .open(&second_path)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();

    let before_scan = chrono::Utc::now().timestamp() - 2;
    assert_eq!(cat.scan().await.unwrap(), 2);

    let (albums, _) = cat
        .query_albums(&AlbumFilter {
            sort: "added".into(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    let waltz = albums
        .iter()
        .find(|a| a.title == "Waltz For Debby")
        .expect("new album scanned");
    assert!(
        waltz.added_at.unwrap().timestamp() >= before_scan,
        "newly added album should use scan time, not 2020 mtime (got {:?})",
        waltz.added_at
    );
}

#[tokio::test]
async fn unmounted_root_preserves_library_and_prefer_local_uses_etag_cache() {
    let dir = tempfile::tempdir().unwrap();
    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    let alb = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        title: "A Love Supreme".into(),
        artist: "John Coltrane".into(),
        available: true,
        in_library: true,
        ..Default::default()
    };
    let tr = Track {
        id: "local:t1".into(),
        album_id: alb.id.clone(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        title: "Acknowledgement".into(),
        artist: "John Coltrane".into(),
        album: "A Love Supreme".into(),
        available: true,
        in_library: true,
        ..Default::default()
    };
    cat.store()
        .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
        .unwrap();

    // prefer_local_albums swaps a remote duplicate for the local album and caches by ETag
    let remote_dup = Album {
        id: "qobuz:999".into(),
        source: "qobuz".into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: "qobuz".into(),
        title: "A Love Supreme".into(),
        artist: "John Coltrane".into(),
        ..Default::default()
    };
    let preferred = cat.prefer_local_albums(vec![remote_dup.clone()]);
    assert_eq!(preferred[0].id, "local:a1");
    let preferred2 = cat.prefer_local_albums(vec![remote_dup]);
    assert_eq!(preferred2[0].id, "local:a1");

    // Adding a new local album bumps the ETag and invalidates the cached lookup map
    let alb2 = Album {
        id: "local:a2".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        title: "Giant Steps".into(),
        artist: "John Coltrane".into(),
        available: true,
        in_library: true,
        ..Default::default()
    };
    cat.store().upsert_album_with_tracks(&alb2, &[]).unwrap();
    let remote_dup2 = Album {
        id: "qobuz:1000".into(),
        source: "qobuz".into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: "qobuz".into(),
        title: "Giant Steps".into(),
        artist: "John Coltrane".into(),
        ..Default::default()
    };
    let preferred3 = cat.prefer_local_albums(vec![remote_dup2]);
    assert_eq!(preferred3[0].id, "local:a2");

    // Remove the configured root directory to simulate an unmounted NAS
    std::fs::remove_dir_all(dir.path()).unwrap();
    let scanned = cat.scan().await.unwrap();
    assert_eq!(scanned, 0);
    // Existing local album must NOT be wiped
    assert!(cat.has_album("local:a1"));
}

#[test]
fn probe_dsf_bounds_absurd_sample_count_without_panic() {
    let dir = tempfile::tempdir().unwrap();
    let dsf_path = dir.path().join("crafted.dsf");
    let mut hdr = [0u8; 80];
    hdr[0..4].copy_from_slice(b"DSD ");
    hdr[28..32].copy_from_slice(b"fmt ");
    hdr[28 + 24..28 + 28].copy_from_slice(&2u32.to_le_bytes());
    hdr[28 + 28..28 + 32].copy_from_slice(&1u32.to_le_bytes());
    hdr[28 + 32..28 + 36].copy_from_slice(&1u32.to_le_bytes());
    hdr[28 + 36..28 + 44].copy_from_slice(&u64::MAX.to_le_bytes());
    std::fs::write(&dsf_path, hdr).unwrap();

    let props = probe::probe_audio(&dsf_path);
    assert_eq!(props.duration, std::time::Duration::ZERO);
}

#[tokio::test]
async fn scan_local_dsf_reads_id3v2_tags_and_embedded_art() {
    use lofty::config::WriteOptions;
    use lofty::id3::v2::Id3v2Tag;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::prelude::{Accessor, TagExt};
    use lofty::tag::items::Timestamp;
    use lofty::tag::{ItemKey, Tag};

    let dir = tempfile::tempdir().unwrap();
    let alb_dir = dir.path().join("Keith Jarrett - Standards (Vol. 1)");
    std::fs::create_dir_all(&alb_dir).unwrap();
    let dsf_path = alb_dir.join("01 Meaning Of The Blues.dsf");

    // Build a valid ID3v2 tag using lofty.
    let mut tag = Tag::new(lofty::tag::TagType::Id3v2);
    tag.set_title("Meaning Of The Blues".into());
    tag.set_artist("Keith Jarrett".into());
    tag.insert_text(ItemKey::AlbumArtist, "Keith Jarrett".into());
    tag.set_album("Standards (Vol. 1)".into());
    tag.set_genre("Jazz".into());
    tag.set_track(1);
    tag.set_date(Timestamp {
        year: 1983,
        ..Default::default()
    });
    tag.insert_text(ItemKey::Isrc, "DEB338325501".into());
    let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
    tag.push_picture(
        Picture::unchecked(fake_jpeg.clone())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Jpeg)
            .build(),
    );
    let id3: Id3v2Tag = tag.into();
    let mut id3_bytes = Vec::new();
    id3.dump_to(&mut id3_bytes, WriteOptions::default())
        .unwrap();

    // Build a minimal DSF file: 28-byte DSD chunk + 52-byte fmt chunk + 12-byte data chunk + ID3v2.
    let metadata_offset: u64 = 28 + 52 + 12;
    let total_size: u64 = metadata_offset + id3_bytes.len() as u64;
    let mut buf = Vec::with_capacity(total_size as usize);
    // DSD chunk (28 bytes)
    buf.extend_from_slice(b"DSD ");
    buf.extend_from_slice(&28u64.to_le_bytes());
    buf.extend_from_slice(&total_size.to_le_bytes());
    buf.extend_from_slice(&metadata_offset.to_le_bytes());
    // fmt chunk (52 bytes)
    let mut fmt = [0u8; 52];
    fmt[0..4].copy_from_slice(b"fmt ");
    fmt[4..12].copy_from_slice(&52u64.to_le_bytes());
    fmt[24..28].copy_from_slice(&2u32.to_le_bytes()); // stereo
    fmt[28..32].copy_from_slice(&2_822_400u32.to_le_bytes()); // DSD64
    fmt[32..36].copy_from_slice(&1u32.to_le_bytes()); // 1-bit
    fmt[36..44].copy_from_slice(&(2_822_400u64 * 570).to_le_bytes()); // 570s
    buf.extend_from_slice(&fmt);
    // data chunk (12 bytes, 0 payload)
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&12u64.to_le_bytes());
    // ID3v2 metadata at metadata_offset
    buf.extend_from_slice(&id3_bytes);
    std::fs::write(&dsf_path, &buf).unwrap();

    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    cat.scan().await.unwrap();

    let (albums, total) = cat.query_albums(&AlbumFilter::default()).unwrap();
    assert_eq!(total, 1);
    assert_eq!(albums[0].title, "Standards (Vol. 1)");
    assert_eq!(albums[0].artist, "Keith Jarrett");
    assert_eq!(albums[0].year, 1983);
    assert_eq!(albums[0].genre, "Jazz");

    let detail = cat.album(&albums[0].id).unwrap();
    assert_eq!(detail.tracks.len(), 1);
    let tr = &detail.tracks[0];
    assert_eq!(tr.title, "Meaning Of The Blues");
    assert_eq!(tr.artist, "Keith Jarrett");
    assert_eq!(tr.track_number, 1);
    assert_eq!(tr.isrc, "DEB338325501");
    assert_eq!(tr.sample_rate, 2_822_400);
    assert!(tr.has_embed_art);

    let (art, mime) = probe::read_embedded_art(&dsf_path, 1_000_000).unwrap();
    assert_eq!(art, fake_jpeg);
    assert_eq!(mime, "image/jpeg");
}

#[test]
fn soft_delete_fts_track_search_and_partial_in_library_parity() {
    let store = super::store::LibraryStore::open(":memory:").unwrap();
    let alb = Album {
        id: "qobuz:a1".into(),
        source: SOURCE_QOBUZ.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_QOBUZ.into(),
        title: "Kind of Blue".into(),
        artist: "Miles Davis".into(),
        genre: "Jazz".into(),
        year: 1959,
        available: true,
        is_partial: false,
        ..Default::default()
    };
    let tr = Track {
        id: "qobuz:t1".into(),
        album_id: "qobuz:a1".into(),
        source: SOURCE_QOBUZ.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_QOBUZ.into(),
        title: "Flamenco Sketches".into(),
        artist: "Miles Davis".into(),
        album: "Kind of Blue".into(),
        available: true,
        ..Default::default()
    };
    store
        .replace_provider(
            SOURCE_QOBUZ,
            SOURCE_TYPE_REMOTE,
            std::slice::from_ref(&alb),
            &[tr],
            true,
        )
        .unwrap();

    // Searching albums by track title must surface the album via tracks_fts.
    let (found, total) = store
        .query_albums(&AlbumFilter {
            query: "Flamenco".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(found[0].id, "qobuz:a1");
    assert!(found[0].in_library);

    // Partial album must report in_library = false and preserve genre/year when incoming blank.
    let partial = Album {
        id: "qobuz:a1".into(),
        source: SOURCE_QOBUZ.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_QOBUZ.into(),
        title: "Kind of Blue".into(),
        artist: "Miles Davis".into(),
        is_partial: true,
        available: true,
        ..Default::default()
    };
    store.upsert_album_with_tracks(&partial, &[]).unwrap();
    let got = store.get_album("qobuz:a1").unwrap().unwrap();
    assert!(!got.in_library);
    assert_eq!(got.genre, "Jazz");
    assert_eq!(got.year, 1959);

    // Soft-deleting provider removes rows from FTS and track lists.
    store
        .replace_provider(SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, &[], &[], true)
        .unwrap();
    let (after, total_after) = store
        .query_albums(&AlbumFilter {
            query: "Flamenco".into(),
            include_unavailable: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(total_after, 0);
    assert!(after.is_empty());
    let got_after = store.get_album("qobuz:a1").unwrap().unwrap();
    assert!(!got_after.in_library);
    assert!(got_after.tracks.is_empty());
}

#[test]
fn normalize_isrc_handles_formatting_and_rejects_invalid() {
    assert_eq!(normalize_isrc("us-at2-15-01950"), "USAT21501950");
    assert_eq!(normalize_isrc("  GBZN81300014 "), "GBZN81300014");
    assert_eq!(normalize_isrc("short"), "");
    assert_eq!(normalize_isrc("TOO-LONG-ISRC-12345"), "");
}

fn sample_enriched_album_and_track() -> (Album, Track) {
    let alb = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "Kind of Blue".into(),
        artist: "Miles Davis".into(),
        genre: "Jazz".into(),
        label: "Columbia".into(),
        upc: "886973355220".into(),
        release_date: "1959-08-17".into(),
        year: 1959,
        qobuz_artist_id: 100,
        qobuz_genre_id: 80,
        qobuz_label_id: 42,
        mb_release_id: "rel-mbid-1".into(),
        mb_release_group_id: "rg-mbid-1".into(),
        mb_artist_id: "art-mbid-1".into(),
        available: true,
        ..Default::default()
    };
    let tr = Track {
        id: "local:t1".into(),
        album_id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "So What".into(),
        artist: "Miles Davis".into(),
        album: "Kind of Blue".into(),
        isrc: "USBJN0920070".into(),
        mb_recording_id: "rec-mbid-1".into(),
        mb_artist_id: "art-mbid-1".into(),
        qobuz_track_id: 555,
        qobuz_artist_id: 100,
        qobuz_genre_id: 80,
        qobuz_label_id: 42,
        replaygain_gain: Some(0.0),
        replaygain_peak: Some(0.95),
        composer: "Miles Davis".into(),
        performers: "Miles Davis, Trumpet".into(),
        available: true,
        ..Default::default()
    };
    (alb, tr)
}

#[test]
fn migration_3_metadata_roundtrip_preserves_enrichment() {
    let store = store::LibraryStore::open(":memory:").unwrap();
    let (alb, tr) = sample_enriched_album_and_track();
    store.upsert_album_with_tracks(&alb, &[tr]).unwrap();

    let got_alb = store.get_album("local:a1").unwrap().unwrap();
    assert_eq!(got_alb.upc, "886973355220");
    assert_eq!(got_alb.label, "Columbia");
    assert_eq!(got_alb.release_date, "1959-08-17");
    assert_eq!(
        (
            got_alb.qobuz_artist_id,
            got_alb.qobuz_genre_id,
            got_alb.qobuz_label_id
        ),
        (100, 80, 42)
    );
    assert_eq!(
        (
            got_alb.mb_release_id.as_str(),
            got_alb.mb_release_group_id.as_str(),
            got_alb.mb_artist_id.as_str()
        ),
        ("rel-mbid-1", "rg-mbid-1", "art-mbid-1")
    );

    let got_tr = store.get_track("local:t1").unwrap().unwrap();
    assert_eq!(got_tr.isrc, "USBJN0920070");
    assert_eq!(got_tr.mb_recording_id, "rec-mbid-1");
    assert_eq!(got_tr.mb_artist_id, "art-mbid-1");
    assert_eq!(
        (
            got_tr.qobuz_artist_id,
            got_tr.qobuz_genre_id,
            got_tr.qobuz_label_id
        ),
        (100, 80, 42)
    );
    assert_eq!(
        (got_tr.replaygain_gain, got_tr.replaygain_peak),
        (Some(0.0), Some(0.95))
    );
    assert_eq!(
        (got_tr.composer.as_str(), got_tr.performers.as_str()),
        ("Miles Davis", "Miles Davis, Trumpet")
    );

    // Re-scanning an untagged copy must preserve resolver/enrichment IDs and ReplayGain.
    let bare_alb = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "Kind of Blue".into(),
        artist: "Miles Davis".into(),
        available: true,
        ..Default::default()
    };
    let bare_tr = Track {
        id: "local:t1".into(),
        album_id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "So What".into(),
        artist: "Miles Davis".into(),
        album: "Kind of Blue".into(),
        available: true,
        ..Default::default()
    };
    store
        .upsert_album_with_tracks(&bare_alb, &[bare_tr])
        .unwrap();
    let after_alb = store.get_album("local:a1").unwrap().unwrap();
    assert_eq!(
        (after_alb.upc.as_str(), after_alb.mb_release_id.as_str()),
        ("886973355220", "rel-mbid-1")
    );
    let after_tr = store.get_track("local:t1").unwrap().unwrap();
    assert_eq!(
        (
            after_tr.isrc.as_str(),
            after_tr.mb_recording_id.as_str(),
            after_tr.replaygain_gain
        ),
        ("USBJN0920070", "rec-mbid-1", Some(0.0))
    );
}

#[test]
fn migration_3_satellite_tables_and_entity_tags_triggers() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    migrations::run_migrations(&mut conn).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         INSERT INTO albums(id, source_type, provider, external_id, title, sort_title, artist, sort_artist, added_at, updated_at)
         VALUES ('a1', 'local', 'local', 'a1', 'T', 't', 'A', 'a', 1, 1);
         INSERT INTO tracks(id, album_id, source_type, provider, external_id, title, sort_title, artist, sort_artist, album, sort_album, added_at, updated_at)
         VALUES ('t1', 'a1', 'local', 'local', 't1', 'S', 's', 'A', 'a', 'T', 't', 1, 1);
         INSERT INTO album_enrichment(album_id, status, confidence, resolved_at) VALUES ('a1', 'matched', 1.0, 1);
         INSERT INTO track_qobuz_match(track_id, qobuz_track_id, match_method, matched_at) VALUES ('t1', 99, 'isrc', 1);
         INSERT INTO entity_tags(entity_type, entity_id, kind, tag, score, source) VALUES ('album', 'a1', 'genre', 'jazz', 1.0, 'resolver');
         INSERT INTO entity_tags(entity_type, entity_id, kind, tag, score, source) VALUES ('track', 't1', 'mood', 'relaxed', 0.85, 'head');",
    )
    .unwrap();
    conn.execute("DELETE FROM albums WHERE id = 'a1'", [])
        .unwrap();
    let remaining_tags: i64 = conn
        .query_row("SELECT COUNT(*) FROM entity_tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(remaining_tags, 0);
    // Migration 7 removed sonic analysis: its tables must no longer exist.
    let sonic_tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('track_sonic','track_sonic_heads')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sonic_tables, 0);
}

#[test]
fn prefer_local_tracks_matches_by_isrc_before_title() {
    let cat = Catalog::new_in_memory(vec![]);
    let alb = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "Kind of Blue".into(),
        artist: "Miles Davis".into(),
        available: true,
        ..Default::default()
    };
    let local_tr = Track {
        id: "local:t1".into(),
        album_id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "So What".into(),
        artist: "Miles Davis".into(),
        album: "Kind of Blue".into(),
        isrc: "USBJN0920070".into(),
        available: true,
        ..Default::default()
    };
    cat.store()
        .upsert_album_with_tracks(&alb, &[local_tr])
        .unwrap();

    let remote_tr = Track {
        id: "qobuz:999".into(),
        source: SOURCE_QOBUZ.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_QOBUZ.into(),
        title: "So What (Legacy Edition 2009 Remaster - Studio Version)".into(),
        artist: "Miles Davis".into(),
        album: "Kind of Blue (Legacy Edition)".into(),
        isrc: "US-BJN-09-20070".into(),
        artwork_url: "https://static.qobuz.com/cover.jpg".into(),
        available: true,
        ..Default::default()
    };
    let matched = cat.prefer_local_tracks(vec![remote_tr]);
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].id, "local:t1");
    assert!(matched[0].in_library);
    assert_eq!(matched[0].artwork_url, "https://static.qobuz.com/cover.jpg");
}

fn seed_history_catalog() -> (tempfile::TempDir, std::sync::Arc<Catalog>, Track, Track) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lib.db");
    let cat = Catalog::open(&db.to_string_lossy(), vec![]).unwrap();
    let a1 = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        external_id: "local:a1".into(),
        title: "Intentional Album".into(),
        artist: "Artist One".into(),
        available: true,
        ..Default::default()
    };
    let t1 = Track {
        id: "local:t1".into(),
        album_id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "Track One".into(),
        artist: "Artist One".into(),
        file_path: "/music/t1.flac".into(),
        duration_sec: 200,
        available: true,
        ..Default::default()
    };
    let a2 = Album {
        id: "local:a2".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        external_id: "local:a2".into(),
        title: "Autoplay Album".into(),
        artist: "Artist Two".into(),
        available: true,
        ..Default::default()
    };
    let t2 = Track {
        id: "local:t2".into(),
        album_id: "local:a2".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "Track Two".into(),
        artist: "Artist Two".into(),
        file_path: "/music/t2.flac".into(),
        duration_sec: 200,
        available: true,
        ..Default::default()
    };
    cat.store()
        .upsert_album_with_tracks(&a1, std::slice::from_ref(&t1))
        .unwrap();
    cat.store()
        .upsert_album_with_tracks(&a2, std::slice::from_ref(&t2))
        .unwrap();
    (dir, cat, t1, t2)
}

fn record_test_event(
    cat: &Catalog,
    track: &Track,
    zone: &str,
    ctx: PlayContext,
    sec: i32,
    outcome: PlayOutcome,
) {
    let now = chrono::Utc::now();
    cat.record_play_event(&PlayEventRecord {
        track: track.clone(),
        zone_id: zone.into(),
        source_context: ctx,
        started_at: now - chrono::Duration::seconds(i64::from(sec)),
        played_at: now,
        listened_sec: sec,
        duration_sec: track.duration_sec,
        outcome,
    });
}

#[test]
fn listening_history_outcomes_and_heavy_rotation_weighting() {
    let (_dir, cat, t1, t2) = seed_history_catalog();

    // 1 intentional play on a1 (100 * 1.0 = 100), plus skipped & partial (must not bump play_count)
    record_test_event(
        &cat,
        &t1,
        "living-room",
        PlayContext::Manual,
        195,
        PlayOutcome::Completed,
    );
    record_test_event(
        &cat,
        &t1,
        "living-room",
        PlayContext::Radio,
        12,
        PlayOutcome::Skipped,
    );
    record_test_event(
        &cat,
        &t1,
        "living-room",
        PlayContext::Manual,
        40,
        PlayOutcome::Partial,
    );
    // 2 passive autoplay plays on a2 (2 * 100 * 0.25 = 50 < 100)
    record_test_event(
        &cat,
        &t2,
        "kitchen",
        PlayContext::Autoplay,
        180,
        PlayOutcome::Completed,
    );
    record_test_event(
        &cat,
        &t2,
        "kitchen",
        PlayContext::Autoplay,
        180,
        PlayOutcome::Completed,
    );

    assert_eq!(
        cat.store()
            .get_track("local:t1")
            .unwrap()
            .unwrap()
            .play_count,
        1
    );
    assert_eq!(
        cat.store()
            .get_track("local:t2")
            .unwrap()
            .unwrap()
            .play_count,
        2
    );

    let hr = cat.heavy_rotation(30, 10).unwrap();
    assert_eq!(hr.len(), 2);
    assert_eq!(hr[0].album.id, "local:a1");
    assert_eq!(hr[1].album.id, "local:a2");
}

#[test]
fn listening_history_snapshots_cooldowns_and_stats() {
    let (_dir, cat, t1, _) = seed_history_catalog();
    let qobuz_tr = Track {
        id: "qobuz:555".into(),
        album_id: "qobuz:alb555".into(),
        source: SOURCE_QOBUZ.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_QOBUZ.into(),
        title: "Streamed Gem".into(),
        artist: "Qobuz Artist".into(),
        album: "Streamed Album".into(),
        isrc: "USABC2400001".into(),
        qobuz_track_id: 555,
        duration_sec: 240,
        ..Default::default()
    };

    record_test_event(
        &cat,
        &t1,
        "living-room",
        PlayContext::Manual,
        195,
        PlayOutcome::Completed,
    );
    record_test_event(
        &cat,
        &t1,
        "living-room",
        PlayContext::Radio,
        12,
        PlayOutcome::Skipped,
    );
    record_test_event(
        &cat,
        &qobuz_tr,
        "living-room",
        PlayContext::Radio,
        230,
        PlayOutcome::Completed,
    );

    let (all_hist, total) = cat.play_history(50, 0, None, None).unwrap();
    assert_eq!(total, 3);
    assert!(all_hist.iter().any(|h| h.track_id == "qobuz:555"
        && h.title == "Streamed Gem"
        && h.isrc == "USABC2400001"));

    let (skips, skip_total) = cat
        .play_history(50, 0, Some(PlayOutcome::Skipped), Some("living-room"))
        .unwrap();
    assert_eq!(skip_total, 1);
    assert_eq!(
        (skips[0].track_id.as_str(), skips[0].listened_sec),
        ("local:t1", 12)
    );

    let since = chrono::Utc::now().timestamp() - 3600;
    let recent_ids = cat.recent_played_track_ids(since).unwrap();
    assert!(recent_ids.contains("local:t1") && recent_ids.contains("qobuz:555"));
    assert!(
        cat.recent_played_artists(since)
            .unwrap()
            .contains_key("qobuz artist")
    );

    let cooldowns = cat.recent_cooldowns(since).unwrap();
    let alt_local = Track {
        id: "local:other".into(),
        isrc: "USABC2400001".into(),
        ..Default::default()
    };
    assert!(
        cooldowns.contains_track(&alt_local),
        "cross-provider ISRC match should trigger cooldown"
    );
    assert!(cooldowns.qobuz_track_ids.contains(&555));

    let fb = cat.track_feedback_since(since).unwrap();
    let t1_fb = fb.get("local:t1").unwrap();
    assert_eq!((t1_fb.completions, t1_fb.skips), (1, 1));

    let stats = cat.listening_stats(30, 10).unwrap();
    assert_eq!((stats.total_plays, stats.total_skips), (2, 1));
    assert_eq!(stats.total_listened_sec, 195 + 12 + 230);
    assert!(stats.top_artists.iter().any(|a| a.artist == "Qobuz Artist"));
}

fn seed_legacy_v3_play_events_db(db: &std::path::Path) {
    {
        let cat = Catalog::open(&db.to_string_lossy(), vec![]).unwrap();
        let local_alb = Album {
            id: "local:a1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            external_id: "a1".into(),
            title: "Kind of Blue".into(),
            artist: "Miles Davis".into(),
            genre: "Jazz".into(),
            artwork_url: "/art/a1.jpg".into(),
            mb_artist_id: "mb-art-1".into(),
            available: true,
            ..Default::default()
        };
        let local_tr = Track {
            id: "local:t1".into(),
            album_id: "local:a1".into(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            provider: SOURCE_LOCAL.into(),
            external_id: "t1".into(),
            title: "So What".into(),
            artist: "Miles Davis".into(),
            album_artist: "Miles Davis".into(),
            album: "Kind of Blue".into(),
            isrc: "USBJN0920070".into(),
            mb_recording_id: "mb-rec-1".into(),
            duration_sec: 562,
            available: true,
            ..Default::default()
        };
        let qobuz_alb = Album {
            id: "qobuz:a2".into(),
            source: SOURCE_QOBUZ.into(),
            source_type: SOURCE_TYPE_REMOTE.into(),
            provider: SOURCE_QOBUZ.into(),
            external_id: "a2".into(),
            title: "Kind of Blue".into(),
            artist: "Miles Davis".into(),
            genre: "Jazz".into(),
            qobuz_artist_id: 42,
            mb_artist_id: "mb-art-1".into(),
            available: true,
            ..Default::default()
        };
        let qobuz_tr = Track {
            id: "qobuz:t2".into(),
            album_id: "qobuz:a2".into(),
            source: SOURCE_QOBUZ.into(),
            source_type: SOURCE_TYPE_REMOTE.into(),
            provider: SOURCE_QOBUZ.into(),
            external_id: "999".into(),
            title: "Blue in Green".into(),
            artist: "Miles Davis".into(),
            album_artist: "Miles Davis".into(),
            album: "Kind of Blue".into(),
            genre: "Jazz".into(),
            isrc: "USBJN0920071".into(),
            qobuz_track_id: 999,
            qobuz_artist_id: 42,
            mb_artist_id: "mb-art-1".into(),
            duration_sec: 337,
            available: true,
            ..Default::default()
        };
        cat.store()
            .upsert_album_with_tracks(&local_alb, std::slice::from_ref(&local_tr))
            .unwrap();
        cat.store()
            .upsert_album_with_tracks(&qobuz_alb, std::slice::from_ref(&qobuz_tr))
            .unwrap();
    }
    // Roll back migration 4 to simulate an existing v3 database with legacy play_events
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute_batch(
        "DROP TABLE play_events;
         DELETE FROM schema_migrations WHERE version = 4;
         CREATE TABLE play_events (
             id        INTEGER PRIMARY KEY AUTOINCREMENT,
             track_id  TEXT NOT NULL,
             album_id  TEXT NOT NULL,
             provider  TEXT NOT NULL,
             played_at INTEGER NOT NULL
         );
         INSERT INTO play_events(id, track_id, album_id, provider, played_at) VALUES
             (1, 'local:t1', 'local:a1', 'local', 1700001000),
             (2, 'qobuz:t2', 'qobuz:a2', 'qobuz', 1700002000),
             (3, 'orphan:t3', 'orphan:a3', 'qobuz', 1700003000);",
    )
    .unwrap();
}

#[test]
fn migration_4_backfills_legacy_play_events_and_preserves_monotonic_last_played() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("legacy_v3.db");
    seed_legacy_v3_play_events_db(&db);

    let cat = Catalog::open(&db.to_string_lossy(), vec![]).unwrap();
    assert_eq!(cat.schema_version().unwrap(), 4);

    let (hist, total) = cat.play_history(10, 0, None, None).unwrap();
    assert_eq!(total, 3);
    let by_id = |id: &str| hist.iter().find(|h| h.track_id == id).unwrap();

    let local = by_id("local:t1");
    assert_eq!(
        local.qobuz_track_id, None,
        "local qobuz_track_id 0 must backfill as NULL"
    );
    assert_eq!(local.qobuz_artist_id, None);
    assert_eq!(local.artwork_url, "/art/a1.jpg");
    assert_eq!(local.genre, "Jazz");
    assert_eq!(local.isrc, "USBJN0920070");
    assert_eq!(local.mb_recording_id, "mb-rec-1");
    assert_eq!(local.mb_artist_id, "mb-art-1");
    assert_eq!(local.started_at.timestamp(), 1700001000 - 562);
    assert_eq!(local.listened_sec, 562);
    assert_eq!(local.outcome, PlayOutcome::Completed);
    assert_eq!(local.source_context, PlayContext::Manual);

    let qobuz = by_id("qobuz:t2");
    assert_eq!(qobuz.qobuz_track_id, Some(999));
    assert_eq!(qobuz.qobuz_artist_id, Some(42));

    let orphan = by_id("orphan:t3");
    assert_eq!(orphan.started_at.timestamp(), 1700003000);
    assert_eq!(orphan.outcome, PlayOutcome::Completed);

    // Monotonic last_played_at: recording an older completed event must not regress it
    let t_new = chrono::DateTime::from_timestamp(1700005000, 0).unwrap();
    let t_old = chrono::DateTime::from_timestamp(1700000500, 0).unwrap();
    let tr = cat.store().get_track("local:t1").unwrap().unwrap();
    cat.record_play_event(&PlayEventRecord {
        track: tr.clone(),
        zone_id: String::new(),
        source_context: PlayContext::Manual,
        started_at: t_new - chrono::Duration::seconds(500),
        played_at: t_new,
        listened_sec: 500,
        duration_sec: 562,
        outcome: PlayOutcome::Completed,
    });
    cat.record_play_event(&PlayEventRecord {
        track: tr,
        zone_id: String::new(),
        source_context: PlayContext::Manual,
        started_at: t_old - chrono::Duration::seconds(500),
        played_at: t_old,
        listened_sec: 500,
        duration_sec: 562,
        outcome: PlayOutcome::Completed,
    });
    let updated = cat.store().get_track("local:t1").unwrap().unwrap();
    assert_eq!(updated.play_count, 2);
    assert_eq!(updated.last_played_at.unwrap().timestamp(), 1700005000);
}

#[test]
fn prefer_local_albums_matches_by_normalized_upc_before_title() {
    let cat = Catalog::new_in_memory(vec![]);
    let local_alb = Album {
        id: "local:mbv".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        external_id: "local:mbv".into(),
        title: "Loveless".into(),
        artist: "My Bloody Valentine".into(),
        upc: "887830015998".into(),
        available: true,
        ..Default::default()
    };
    cat.store()
        .upsert_album_with_tracks(&local_alb, &[])
        .unwrap();

    let qobuz_alb = Album {
        id: "qobuz:999".into(),
        source: SOURCE_QOBUZ.into(),
        source_type: SOURCE_TYPE_REMOTE.into(),
        provider: SOURCE_QOBUZ.into(),
        external_id: "999".into(),
        title: "Loveless (2012 Remaster)".into(),
        artist: "my bloody valentine".into(),
        upc: "0887830015998".into(), // EAN-13 leading zero
        artwork_url: "https://example.com/art.jpg".into(),
        available: true,
        ..Default::default()
    };

    let out = cat.prefer_local_albums(vec![qobuz_alb]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].id, "local:mbv");
    assert!(out[0].in_library);
    assert_eq!(out[0].artwork_url, "https://example.com/art.jpg");
}

#[test]
fn daily_pick_seen_window_records_and_prunes() {
    let cat = Catalog::new_in_memory(vec![]);
    let now = 1_700_000_000i64;
    let window_start = now - 30 * 86_400;

    assert!(cat.recent_picked_album_ids(window_start).is_empty());

    cat.record_daily_picks(
        &["local:a".into(), "local:b".into(), "  ".into()],
        now,
        window_start,
    )
    .unwrap();
    let seen = cat.recent_picked_album_ids(window_start);
    assert!(seen.contains("local:a"));
    assert!(seen.contains("local:b"));
    assert_eq!(seen.len(), 2, "blank ids must not be recorded");

    // Re-recording refreshes presented_at (upsert), and pruning drops expired rows.
    let old = now - 60 * 86_400;
    cat.record_daily_picks(&["local:c".into()], old, window_start)
        .unwrap();
    assert!(
        !cat.recent_picked_album_ids(window_start)
            .contains("local:c")
    );
    cat.record_daily_picks(&["local:c".into()], now, window_start)
        .unwrap();
    assert!(
        cat.recent_picked_album_ids(window_start)
            .contains("local:c")
    );
}

#[test]
fn recent_picks_upper_bound_keeps_same_day_rows_stable() {
    let cat = Catalog::new_in_memory(vec![]);
    let day_start = 1_700_000_000i64;
    let recorded_at = day_start + 3_600; // presented later the same day
    let window_start = day_start - 30 * 86_400;

    cat.record_daily_picks(&["local:a".into()], recorded_at, window_start)
        .unwrap();

    // A rebuild later the same day sees no suppression: today's row cannot suppress itself.
    assert!(cat.recent_picks(window_start, day_start).is_empty());
    // From the next day on, it suppresses — ordered by presentation time.
    let picks = cat.recent_picks(window_start, day_start + 86_400);
    assert_eq!(picks, vec![("local:a".to_string(), recorded_at)]);
}

struct Favorites;

#[async_trait::async_trait]
impl RemoteSource for Favorites {
    fn provider_id(&self) -> &str {
        SOURCE_QOBUZ
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn auth_gen(&self) -> u64 {
        0
    }
    fn publish_sync(
        &self,
        _: u64,
        publish: Box<dyn FnOnce() -> Result<usize> + '_>,
    ) -> Result<usize> {
        publish()
    }
    async fn sync_collection(&self) -> Result<RemoteCollection> {
        Ok(RemoteCollection {
            albums: vec![self.get_album("a").await?],
            tracks: vec![self.get_track("1").await?],
        })
    }
    async fn get_album(&self, _: &str) -> Result<Album> {
        Ok(Album {
            id: "qobuz:a".into(),
            title: "Aurora".into(),
            artist: "Orbit".into(),
            tracks: vec![self.get_track("1").await?, self.get_track("2").await?],
            ..Default::default()
        })
    }
    async fn get_track(&self, id: &str) -> Result<Track> {
        Ok(Track {
            id: format!("qobuz:{id}"),
            album_id: "qobuz:a".into(),
            title: format!("Song {id}"),
            album: "Aurora".into(),
            artist: "Orbit".into(),
            duration_sec: 42,
            ..Default::default()
        })
    }
    async fn add_favorite(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    async fn remove_favorite(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn favorite_membership_independent_after_sync_and_edits() {
    let cat = Catalog::new_in_memory(vec![]);
    cat.register_remote_source(std::sync::Arc::new(Favorites));
    assert_eq!(cat.sync_remote(SOURCE_QOBUZ).await.unwrap(), 2);
    let check = |id: &str, saved: bool| {
        let track = cat.track(id).unwrap();
        assert!(track.in_library);
        assert_eq!(
            serde_json::to_value(track).unwrap()["savedIndividually"],
            saved
        );
    };
    check("qobuz:1", true);
    check("qobuz:2", false);
    cat.remove_remote_track(SOURCE_QOBUZ, "1").await.unwrap();
    check("qobuz:1", false);
    cat.add_remote_track(SOURCE_QOBUZ, "2").await.unwrap();
    check("qobuz:2", true);
    cat.remove_remote_album(SOURCE_QOBUZ, "a").await.unwrap();
    let partial = cat.album("qobuz:a").unwrap();
    assert!(partial.is_partial && !partial.in_library);
    assert_eq!((partial.track_count, partial.duration_sec), (1, 42));
    assert!(cat.track("qobuz:1").is_none());
    check("qobuz:2", true);
    cat.add_remote_album(SOURCE_QOBUZ, "a").await.unwrap();
    check("qobuz:2", true);
    cat.sync_remote(SOURCE_QOBUZ).await.unwrap();
    check("qobuz:2", false);
    cat.remove_remote_album(SOURCE_QOBUZ, "a").await.unwrap();
    check("qobuz:1", true);
    cat.remove_remote_track(SOURCE_QOBUZ, "1").await.unwrap();
    assert!(cat.album("qobuz:a").is_none());
}

#[tokio::test]
async fn favorite_membership_partial_is_not_a_saved_album() {
    let cat = Catalog::new_in_memory(vec![]);
    cat.register_remote_source(std::sync::Arc::new(Favorites));
    let track = cat.add_remote_track(SOURCE_QOBUZ, "1").await.unwrap();
    cat.record_play(&track);
    let remote = Favorites.get_album("a").await.unwrap();
    assert!(!cat.prefer_local_albums(vec![remote.clone()])[0].in_library);
    assert!(cat.unified_search("Aurora", 10).unwrap().albums.is_empty());
    assert!(cat.unified_search("Orbit", 10).unwrap().artists.is_empty());
    assert_eq!(cat.unified_search("Song", 10).unwrap().tracks.len(), 1);
    let mut additional = vec![remote];
    cat.search_identity()
        .unwrap()
        .additional_albums(&mut additional, 10);
    assert_eq!(additional.len(), 1);
    assert!(!cat.recently_played_albums(10).unwrap()[0].in_library);
    assert!(!cat.heavy_rotation(30, 10).unwrap()[0].album.in_library);
}

#[tokio::test]
async fn favorite_membership_migration_keeps_library_and_infers_only_partial_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("legacy_v12.db");
    {
        let cat = Catalog::open(&db.to_string_lossy(), vec![]).unwrap();
        cat.register_remote_source(std::sync::Arc::new(Favorites));
        cat.sync_remote(SOURCE_QOBUZ).await.unwrap();
        cat.set_pref("preserve", "yes").unwrap();
        cat.record_play(&cat.track("qobuz:1").unwrap());
    }
    // Simulate a pre-provenance database with both a full album and a track-only container.
    rusqlite::Connection::open(&db).unwrap().execute_batch(
        "ALTER TABLE tracks DROP COLUMN saved_individually;
         DELETE FROM schema_migrations WHERE version = 13;
         INSERT INTO albums(id, source_type, provider, external_id, title, sort_title, artist, sort_artist, is_partial, added_at, updated_at)
             VALUES('qobuz:b', 'remote', 'qobuz', 'b', 'B', 'b', 'Orbit', 'orbit', 1, 1, 1);
         UPDATE tracks SET album_id = 'qobuz:b' WHERE id = 'qobuz:2';"
    ).unwrap();
    let cat = Catalog::open(&db.to_string_lossy(), vec![]).unwrap();
    assert_eq!(cat.get_pref("preserve").unwrap().as_deref(), Some("yes"));
    let one = cat.track("qobuz:1").unwrap();
    assert!(one.in_library && !one.saved_individually);
    assert_eq!(one.play_count, 1);
    let two = cat.track("qobuz:2").unwrap();
    assert!(two.in_library && two.saved_individually);
}

#[tokio::test]
async fn favorite_membership_cached_shelves_follow_sync_without_resurrecting_missing_rows() {
    let cat = Catalog::new_in_memory(vec![]);
    cat.register_remote_source(std::sync::Arc::new(Favorites));
    let mut albums = vec![Favorites.get_album("a").await.unwrap()];
    let mut track = Favorites.get_track("1").await.unwrap();
    cat.sync_remote(SOURCE_QOBUZ).await.unwrap();
    cat.refresh_album_membership(&mut albums);
    cat.refresh_track_membership(&mut track);
    assert!(albums[0].in_library && track.in_library && track.saved_individually);
    assert!(albums[0].tracks[0].saved_individually);
    cat.store()
        .replace_provider(SOURCE_QOBUZ, SOURCE_TYPE_REMOTE, &[], &[], true)
        .unwrap();
    cat.set_provider_available(SOURCE_QOBUZ, true).unwrap();
    cat.refresh_album_membership(&mut albums);
    cat.refresh_track_membership(&mut track);
    assert!(!albums[0].in_library && !track.in_library && !track.saved_individually);
    assert!(!albums[0].tracks[0].saved_individually);
    cat.add_remote_track(SOURCE_QOBUZ, "2").await.unwrap();
    assert!(!cat.has_album("qobuz:a"));
    cat.remove_remote_track(SOURCE_QOBUZ, "2").await.unwrap();
    assert!(cat.album("qobuz:a").is_none());
}
