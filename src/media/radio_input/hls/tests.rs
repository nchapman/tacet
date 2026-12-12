use super::*;

const BASE: &str = "https://cdn.example.com/live/audio.m3u8?secret=1";

fn parse(text: &str) -> io::Result<Playlist> {
    parse_playlist(text.as_bytes(), &Url::parse(BASE).unwrap())
}

fn media(first: u64, count: usize) -> Media {
    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
    for i in 0..count {
        text.push_str(&format!("#EXTINF:5.99,\n{}.ts\n", first + i as u64));
    }
    let Playlist::Media(media) = parse(&text).unwrap() else {
        panic!("expected media playlist");
    };
    media
}

#[test]
fn single_audio_variant_is_resolved_relative_to_response_url() {
    let Playlist::Variant(uri) = parse(
        "#EXTM3U\r\n#EXT-X-VERSION:3\r\n#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\"\r\n../audio.m3u8\r\n",
    ).unwrap() else {
        panic!("expected one variant");
    };
    assert_eq!(uri.as_str(), "https://cdn.example.com/audio.m3u8");
}

#[test]
fn reject_multiple_renditions_video_attributes_and_unsafe_variant_uris() {
    for tail in [
        "#EXT-X-STREAM-INF:BANDWIDTH=10\na.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=20\nb.m3u8\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\"\n#EXT-X-STREAM-INF:BANDWIDTH=10\na.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=10,AUDIO=\"a\"\na.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=10,CODECS=\"mp4a.40.2,avc1.4d401f\"\na.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=10,CODECS=\"mp3\"\na.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=10,RESOLUTION=480x360\na.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=10\n//127.0.0.1/a.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=10\n{$host}/audio.m3u8\n",
    ] {
        assert!(
            parse(&format!("#EXTM3U\n{tail}")).is_err(),
            "accepted {tail}"
        );
    }
}

#[test]
fn reject_unsupported_tags_and_revalidate_every_segment() {
    for extra in [
        "#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n",
        "#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"key\"\n",
        "#EXT-X-BYTERANGE:10@0\n",
        "#EXT-X-MAP:URI=\"init.mp4\"\n",
        "#EXT-X-DISCONTINUITY\n",
        "#EXT-X-PART:URI=\"part.aac\",DURATION=0.3\n",
        "#EXT-X-DEFINE:NAME=\"host\",VALUE=\"host.example.com\"\n",
    ] {
        let text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:3\n{extra}#EXTINF:3,title\nfoo.aac\n");
        assert!(parse(&text).is_err(), "accepted {extra}");
    }
    for uri in [
        "file:///dev/zero",
        "http://169.254.169.254/latest",
        "{$host}/foo.aac",
        "https://foo:secret@cdn.example.com/foo.aac",
        "foo\taac",
    ] {
        assert!(
            parse(&format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:3,\nfoo.aac\n#EXTINF:3,\n{uri}\n"
            ))
            .is_err(),
            "accepted {uri}"
        );
    }
}

#[test]
fn enforce_playlist_limits_and_required_fields() {
    let segments = "#EXTINF:1,\npart.ts\n".repeat(MAX_SEGMENTS + 1);
    assert!(parse(&format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n{segments}")).is_err());
    for text in [
        "#EXTM3U\n#EXT-X-TARGETDURATION:31\n#EXTINF:1,\nx.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:0\n#EXTINF:1,\nx.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\nx.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:1,\n",
        "#EXTM3U\n#EXTINF:1,\nx.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:18446744073709551615\n#EXTINF:1,\nx.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:NaN,\nx.ts\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5.5,\nx.ts\n",
    ] {
        assert!(parse(text).is_err(), "accepted {text}");
    }
    let Playlist::Media(ended) =
        parse("#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:1,\nx.ts\n#EXT-X-ENDLIST\n").unwrap()
    else {
        panic!("expected media playlist");
    };
    assert!(ended.ended);
}

#[test]
fn live_cursor_starts_near_edge_and_does_not_replay_on_updates() {
    let now = Instant::now();
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(100, 6), now);
    assert_eq!(live.next_sequence, 104);
    assert_eq!(live.playlist.segment(104).unwrap().path(), "/live/104.ts");
    assert_eq!(live.reload_at - now, Duration::from_secs(6));
    assert_eq!(media(200, 1).live_edge(), 200);
    live.next_sequence = 106;
    live.replace(media(100, 6), now).unwrap();
    assert!(live.playlist.segment(live.next_sequence).is_none());
    live.replace(media(103, 4), now).unwrap();
    assert_eq!(
        live.playlist.segment(live.next_sequence).unwrap().path(),
        "/live/106.ts"
    );
    live.replace(media(200, 8), now).unwrap();
    assert_eq!(live.next_sequence, 206);
    assert!(live.replace(media(199, 8), now).is_err());
}

#[test]
fn france_info_start_and_program_time_do_not_move_the_live_edge() {
    // Redacted station playlist: the real tags, with local segment names.
    let Playlist::Media(playlist) = parse(concat!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:999575\n",
        "#EXT-X-TARGETDURATION:4\n#EXT-X-START:TIME-OFFSET=0\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-11T19:33:48Z\n#EXTINF:4.000,\na.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-11T19:33:52Z\n#EXTINF:4.000,\nb.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-11T19:33:56Z\n#EXTINF:4.000,\nc.ts\n",
    ))
    .unwrap() else {
        panic!("expected media playlist");
    };
    assert_eq!(playlist.live_edge(), 999576);
    assert_eq!(
        playlist.segment(playlist.live_edge()).unwrap().path(),
        "/live/b.ts"
    );
}

#[test]
fn bbc_radio_1_playlist_accepts_rounded_duration_and_ignores_usp_comment() {
    let Playlist::Media(playlist) = parse(concat!(
        "#EXTM3U\n#EXT-X-VERSION:3\n## Created with Unified Streaming Platform\n",
        "#EXT-X-MEDIA-SEQUENCE:100\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-TARGETDURATION:6\n",
        "#USP-X-TIMESTAMP-MAP:MPEGTS=474385824,LOCAL=2026-12-11T20:06:17.600000Z\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-11T20:06:17.600000Z\n",
        "#EXTINF:6.4, no desc\na.ts\n#EXTINF:6.4, no desc\nb.ts\n#EXTINF:6.4, no desc\nc.ts\n",
    ))
    .unwrap() else {
        panic!("expected media playlist");
    };
    assert_eq!(playlist.target, Duration::from_secs(6));
    assert_eq!(playlist.live_edge(), 101);
    assert_eq!(
        playlist.segment(101).unwrap().as_str(),
        "https://cdn.example.com/live/b.ts"
    );
}

#[test]
fn validate_ignored_timing_tags() {
    for tags in [
        "#EXT-X-START:PRECISE=YES\n",
        "#EXT-X-START:TIME-OFFSET=NaN\n",
        "#EXT-X-START:TIME-OFFSET=1e1\n",
        "#EXT-X-START:TIME-OFFSET=0,TIME-OFFSET=1\n",
        "#EXT-X-START:TIME-OFFSET=0,PRECISE=no\n",
        "#EXT-X-START:TIME-OFFSET=0,UNKNOWN=YES\n",
        "#EXT-X-START:TIME-OFFSET=0\n#EXT-X-START:TIME-OFFSET=-1.5\n",
        "#EXT-X-PROGRAM-DATE-TIME:bad-date\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-11T19:33:48Z\n#EXT-X-PROGRAM-DATE-TIME:2026-12-11T19:33:52Z\n",
    ] {
        assert!(
            parse(&format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n{tags}#EXTINF:4,\na.ts\n"
            ))
            .is_err()
        );
    }
    assert!(
        parse(concat!(
            "#EXTM3U\n#EXT-X-START:PRECISE=NO,TIME-OFFSET=-1.5\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=64000\naudio.m3u8\n",
        ))
        .is_ok()
    );
}

#[test]
fn station_metadata_discontinuity_baseline_is_not_a_media_sequence() {
    let playlist = |baseline| {
        let Playlist::Media(media) = parse(&format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:7\n#EXT-X-MEDIA-SEQUENCE:2696583\n#EXT-X-DISCONTINUITY-SEQUENCE:{baseline}\n#EXTINF:5.991,\na.ts\n"
        )).unwrap() else { panic!("expected media playlist") };
        media
    };
    let now = Instant::now();
    for baseline in [0, 94] {
        let mut live = Live::new(Url::parse(BASE).unwrap(), playlist(baseline), now);
        assert_eq!(live.next_sequence, 2696583);
        live.replace(playlist(baseline), now).unwrap();
        assert!(live.replace(playlist(baseline + 1), now).is_err());
    }
}

#[test]
fn station_metadata_fine_music_cache_hint_and_basic_timezone() {
    assert!(
        parse(concat!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-ALLOW-CACHE:NO\n#EXT-X-TARGETDURATION:10\n",
            "#EXTINF:10.007800,\n#EXT-X-PROGRAM-DATE-TIME:2026-12-12T05:39:53.686+0200\na.ts\n",
        ))
        .is_ok()
    );
}

#[test]
fn reject_invalid_station_metadata() {
    for tags in [
        "#EXT-X-DISCONTINUITY-SEQUENCE:+1",
        "#EXT-X-DISCONTINUITY-SEQUENCE:18446744073709551616",
        "#EXT-X-DISCONTINUITY-SEQUENCE:0\n#EXT-X-DISCONTINUITY-SEQUENCE:0",
        "#EXTINF:1,\na.ts\n#EXT-X-DISCONTINUITY-SEQUENCE:1",
        "#EXT-X-DISCONTINUITY-SEQUENCE:2\n#EXT-X-DISCONTINUITY",
        "#EXT-X-ALLOW-CACHE:maybe",
        "#EXT-X-ALLOW-CACHE:NO\n#EXT-X-ALLOW-CACHE:YES",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-12T05:39:53.686+0270",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-12T05:39:53.686+020",
    ] {
        assert!(
            parse(&format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:6\n{tags}\n#EXTINF:6,\na.ts\n"
            ))
            .is_err(),
            "accepted {tags}"
        );
    }
}

#[test]
fn segments_are_forwarded_intact_including_packed_audio_metadata() {
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(100, 2), Instant::now());
    for timestamp in [0u64, 90_000] {
        let mut bytes = b"ID3\x04\0\0\0\0\0\x3fPRIV\0\0\0\x35\0\0com.apple.streaming.transportStreamTimestamp\0".to_vec();
        bytes.extend(timestamp.to_be_bytes());
        bytes.extend([0xff, 0xf1, 0x50, 0x80, 0x01, 0x1f, 0xfc, 0]);
        let body = Bytes::from(bytes);
        assert_eq!(live.accept_segment(body.clone()).unwrap(), body);
    }
    assert_eq!(live.next_sequence, 102);
}

#[test]
fn empty_segment_does_not_advance_the_cursor() {
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(100, 1), Instant::now());
    assert_eq!(
        live.accept_segment(Bytes::new()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(live.next_sequence, 100);
}
