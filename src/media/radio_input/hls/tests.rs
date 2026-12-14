use super::super::upstream_http_error;
use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use reqwest::StatusCode;

const BASE: &str = "https://cdn.example.com/live/audio.m3u8?secret=1";

fn parse(text: &str) -> io::Result<Playlist> {
    parse_playlist(text.as_bytes(), &Url::parse(BASE).unwrap())
}

fn media_text(first: u64, count: usize) -> String {
    let mut text = format!("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
    for i in 0..count {
        text.push_str(&format!("#EXTINF:5.99,\n{}.ts\n", first + i as u64));
    }
    text
}

fn media(first: u64, count: usize) -> Media {
    let Playlist::Media(media) = parse(&media_text(first, count)).unwrap() else {
        panic!("expected media playlist");
    };
    media
}

fn media_with(first: u64, count: usize, target: u64, discontinuity: u64) -> Media {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:{first}\n#EXT-X-DISCONTINUITY-SEQUENCE:{discontinuity}\n"
    );
    for i in 0..count {
        text.push_str(&format!("#EXTINF:{target},\n{}.ts\n", first + i as u64));
    }
    let Playlist::Media(media) = parse(&text).unwrap() else {
        panic!("expected media playlist");
    };
    media
}

// The non-2xx error produced by radio_input::get_with_redirects.
fn http_status_error(status: StatusCode) -> io::Error {
    upstream_http_error(status)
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
fn choose_highest_bandwidth_from_bounded_explicit_aac_variants_only() {
    let low = "#EXT-X-STREAM-INF:BANDWIDTH=48000,CODECS=\"mp4a.40.5\"\nlow.m3u8\n";
    let high = "#EXT-X-STREAM-INF:BANDWIDTH=192000,CODECS=\"mp4a.40.2\"\nhigh.m3u8\n";
    for variants in [format!("{low}{high}"), format!("{high}{low}")] {
        let Playlist::Variant(url) = parse(&format!("#EXTM3U\n{variants}")).unwrap() else {
            panic!()
        };
        assert!(url.path().ends_with("/high.m3u8"));
    }
    for invalid in [
        low.replace("low.m3u8", "http://127.0.0.1/private"),
        low.replace("mp4a.40.5", "avc1"),
        low.replace(",CODECS=\"mp4a.40.5\"", ""),
        low.repeat(16),
    ] {
        assert!(parse(&format!("#EXTM3U\n{high}{invalid}")).is_err());
    }
}

#[test]
fn reject_ambiguous_renditions_video_attributes_and_unsafe_variant_uris() {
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
fn station_metadata_discontinuity_baseline_change_rebases_to_live_edge() {
    let playlist = |baseline| {
        let Playlist::Media(media) = parse(&format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:7\n#EXT-X-MEDIA-SEQUENCE:2696583\n#EXT-X-DISCONTINUITY-SEQUENCE:{baseline}\n#EXTINF:5.991,\na.ts\n"
        )).unwrap() else { panic!("expected media playlist") };
        media
    };
    let now = Instant::now();
    for baseline in [0, 94] {
        let mut live = Live::new(Url::parse(BASE).unwrap(), playlist(baseline), now);
        // The cursor follows the media sequence, not the discontinuity baseline.
        assert_eq!(live.next_sequence, 2696583);
        live.replace(playlist(baseline), now).unwrap();
        // A changed baseline re-syncs the source: rebase, don't fail.
        live.replace(playlist(baseline + 1), now).unwrap();
        assert_eq!(live.next_sequence, 2696583);
        assert_eq!(live.playlist.discontinuity_sequence, baseline + 1);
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

#[test]
fn fetch_errors_are_classified_for_the_failure_policy() {
    // Timeouts and transport errors (connection reset, read/DNS failures) retry.
    assert_eq!(classify_fetch_error(&timed_out("x")), FetchClass::Transient);
    for message in ["radio HTTP request failed", "radio response read failed"] {
        assert_eq!(
            classify_fetch_error(&io::Error::other(message)),
            FetchClass::Transient
        );
    }
    // 5xx, 429 and 408 are transient.
    for status in [
        StatusCode::REQUEST_TIMEOUT,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::BAD_GATEWAY,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::GATEWAY_TIMEOUT,
    ] {
        assert_eq!(
            classify_fetch_error(&http_status_error(status)),
            FetchClass::Transient,
            "{status}"
        );
    }
    // 404/410 mean the resource expired: reload and rebase.
    for status in [StatusCode::NOT_FOUND, StatusCode::GONE] {
        assert_eq!(
            classify_fetch_error(&http_status_error(status)),
            FetchClass::Gone,
            "{status}"
        );
    }
    // Other client errors and validation failures are not retried.
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
    ] {
        assert_eq!(
            classify_fetch_error(&http_status_error(status)),
            FetchClass::Permanent,
            "{status}"
        );
    }
    assert_eq!(classify_fetch_error(&invalid("bad")), FetchClass::Permanent);
}

#[tokio::test]
async fn retry_recovers_from_transient_errors() {
    let deadline = Instant::now() + Duration::from_secs(5);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let out = fetch_with_retry(deadline, Duration::from_millis(1), move || -> BoxFetch {
        let c = c.clone();
        Box::pin(async move {
            let n = c.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                Err(io::Error::other("radio HTTP request failed"))
            } else {
                Ok((Bytes::from_static(b"ok"), Url::parse(BASE).unwrap()))
            }
        })
    })
    .await
    .unwrap();
    assert_eq!(out.unwrap().0, Bytes::from_static(b"ok"));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn retry_reports_gone_for_404_and_410() {
    for status in [StatusCode::NOT_FOUND, StatusCode::GONE] {
        let deadline = Instant::now() + Duration::from_secs(5);
        let out = fetch_with_retry(deadline, Duration::from_millis(1), move || -> BoxFetch {
            Box::pin(async move { Err(http_status_error(status)) })
        })
        .await
        .unwrap();
        assert!(out.is_none(), "{status}");
    }
}

#[tokio::test]
async fn retry_does_not_retry_permanent_errors() {
    let deadline = Instant::now() + Duration::from_secs(5);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let err = fetch_with_retry(deadline, Duration::from_millis(1), move || -> BoxFetch {
        let c = c.clone();
        Box::pin(async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err(http_status_error(StatusCode::FORBIDDEN))
        })
    })
    .await
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Other);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn retry_gives_up_at_the_deadline() {
    let deadline = Instant::now() + Duration::from_millis(50);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let err = fetch_with_retry(deadline, Duration::from_millis(5), move || -> BoxFetch {
        let c = c.clone();
        Box::pin(async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("radio HTTP request failed"))
        })
    })
    .await
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(calls.load(Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn retry_times_out_a_hanging_fetch() {
    let deadline = Instant::now() + Duration::from_millis(30);
    let err = fetch_with_retry(deadline, Duration::from_millis(1), || -> BoxFetch {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok((Bytes::new(), Url::parse(BASE).unwrap()))
        })
    })
    .await
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn target_duration_change_rebases_and_adopts_new_cadence() {
    let now = Instant::now();
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(100, 6), now);
    live.next_sequence = 101; // behind the live edge
    live.replace(media_with(103, 6, 8, 0), now).unwrap();
    assert_eq!(live.playlist.target, Duration::from_secs(8));
    assert_eq!(live.next_sequence, 107);
    assert_eq!(live.next_sequence, live.playlist.live_edge());
    assert!(live.reload_at >= now + Duration::from_secs(8));
}

#[test]
fn discontinuity_change_rebases_and_adopts_new_cadence() {
    let now = Instant::now();
    let mut live = Live::new(Url::parse(BASE).unwrap(), media_with(100, 6, 6, 0), now);
    live.next_sequence = 101;
    live.replace(media_with(103, 6, 6, 5), now).unwrap();
    assert_eq!(live.playlist.discontinuity_sequence, 5);
    assert_eq!(live.next_sequence, 107);
    assert!(live.reload_at >= now + Duration::from_secs(6));
}

#[test]
fn rebase_never_moves_the_cursor_backwards() {
    let now = Instant::now();
    let mut live = Live::new(Url::parse(BASE).unwrap(), media_with(100, 10, 6, 0), now);
    live.next_sequence = 109; // already ahead of the live edge (108)
    live.replace(media_with(100, 10, 8, 0), now).unwrap();
    assert_eq!(live.next_sequence, 109); // not replayed back to 108
}

#[test]
fn backwards_media_sequence_is_still_fatal() {
    let now = Instant::now();
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(200, 8), now);
    assert!(live.replace(media(199, 8), now).is_err());
    // A window that shrinks below the cursor is also rejected.
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(100, 8), now);
    assert!(live.replace(media(104, 2), now).is_err());
}

#[tokio::test]
async fn segment_gone_reloads_playlist_and_rebases_without_replay() {
    let url = Url::parse(BASE).unwrap();
    let mut live = Live::new(url, media(100, 6), Instant::now());
    assert_eq!(live.next_sequence, 104);
    let playlist_hits = Arc::new(AtomicUsize::new(0));
    let ph = playlist_hits.clone();
    let fetch = move |url: Url, limit: usize| -> BoxFetch {
        let ph = ph.clone();
        Box::pin(async move {
            if limit == MAX_PLAYLIST_BYTES {
                ph.fetch_add(1, Ordering::SeqCst);
                // The window slid forward past the missing segment.
                return Ok((Bytes::from(media_text(103, 6)), url));
            }
            match url.path() {
                "/live/104.ts" => Err(http_status_error(StatusCode::NOT_FOUND)),
                "/live/107.ts" => Ok((Bytes::from_static(b"live-107"), url)),
                other => panic!("replayed or unexpected segment: {other}"),
            }
        })
    };
    let result = live
        .next_segment_with(Duration::from_secs(5), Duration::from_millis(1), &fetch)
        .await
        .unwrap();
    assert_eq!(result.unwrap(), Bytes::from_static(b"live-107"));
    assert_eq!(live.next_sequence, 108);
    assert!(playlist_hits.load(Ordering::SeqCst) >= 1);
}

#[tokio::test(start_paused = true)]
async fn stuck_gone_segment_throttles_instead_of_bursting() {
    // The playlist keeps listing the same gone segment (CDN eviction lag):
    // the live loop must hold off between attempts instead of refetching in a
    // zero-delay burst until the segment deadline expires.
    let url = Url::parse(BASE).unwrap();
    let mut live = Live::new(url, media(100, 6), Instant::now());
    let gone_calls = Arc::new(AtomicUsize::new(0));
    let playlist_calls = Arc::new(AtomicUsize::new(0));
    let (g, p) = (gone_calls.clone(), playlist_calls.clone());
    let fetch = move |url: Url, limit: usize| -> BoxFetch {
        let (g, p) = (g.clone(), p.clone());
        Box::pin(async move {
            if limit == MAX_PLAYLIST_BYTES {
                p.fetch_add(1, Ordering::SeqCst);
                return Ok((Bytes::from(media_text(100, 6)), url));
            }
            g.fetch_add(1, Ordering::SeqCst);
            Err(http_status_error(StatusCode::NOT_FOUND))
        })
    };
    // A 1s window bounds the burst even though the deadline is normally 60s.
    let started = Instant::now();
    let err = live
        .next_segment_with(Duration::from_secs(1), Duration::from_millis(1), &fetch)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    // Without the throttle each cycle is ~0ms, so a 1s window would fit dozens
    // of attempts; with it, each refetch waits out the backoff cap.
    let attempts = gone_calls.load(Ordering::SeqCst);
    assert!(attempts <= 2, "throttle missing: {attempts} attempts in 1s");
    assert!(playlist_calls.load(Ordering::SeqCst) >= 1);
    assert!(started.elapsed() >= Duration::from_millis(500));
}

#[tokio::test]
async fn segment_transient_error_is_retried_within_the_deadline() {
    let url = Url::parse(BASE).unwrap();
    let mut live = Live::new(url, media(100, 6), Instant::now());
    let attempts = Arc::new(AtomicUsize::new(0));
    let a = attempts.clone();
    let fetch = move |_url: Url, _limit: usize| -> BoxFetch {
        let a = a.clone();
        Box::pin(async move {
            let n = a.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Err(io::Error::other("radio HTTP request failed"))
            } else {
                Ok((Bytes::from_static(b"segment"), Url::parse(BASE).unwrap()))
            }
        })
    };
    let result = live
        .next_segment_with(Duration::from_secs(5), Duration::from_millis(1), &fetch)
        .await
        .unwrap();
    assert_eq!(result.unwrap(), Bytes::from_static(b"segment"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(live.next_sequence, 105);
}

#[tokio::test(start_paused = true)]
async fn stale_live_playlist_is_polled_again_before_the_second_segment_runs_out() {
    let start = Instant::now();
    let mut live = Live::new(Url::parse(BASE).unwrap(), media(100, 6), start);
    live.next_sequence = live.playlist.end();
    let polls = AtomicUsize::new(0);
    let fetch = move |url: Url, limit: usize| -> BoxFetch {
        let bytes = if limit == MAX_PLAYLIST_BYTES {
            let n = polls.fetch_add(1, Ordering::SeqCst);
            Bytes::from(media_text(100 + n as u64, 6))
        } else {
            assert_eq!(url.path(), "/live/106.ts");
            Bytes::from_static(b"next")
        };
        Box::pin(async move { Ok((bytes, url)) })
    };
    let segment = live
        .next_segment_with(HLS_SEGMENT_TIMEOUT, RETRY_BACKOFF, &fetch)
        .await
        .unwrap();
    assert_eq!(segment.unwrap(), "next");
    assert_eq!(start.elapsed(), Duration::from_secs(9));
    assert_eq!(live.reload_at - Instant::now(), Duration::from_secs(6));
}

#[tokio::test]
async fn playlist_transient_error_is_retried_during_poll() {
    let url = Url::parse(BASE).unwrap();
    let mut live = Live::new(url, media(100, 6), Instant::now());
    live.next_sequence = live.playlist.end(); // force a playlist poll
    live.reload_at = Instant::now(); // poll immediately
    let polls = Arc::new(AtomicUsize::new(0));
    let p = polls.clone();
    let fetch = move |url: Url, limit: usize| -> BoxFetch {
        let p = p.clone();
        Box::pin(async move {
            if limit == MAX_PLAYLIST_BYTES {
                let n = p.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return Err(io::Error::other("radio HTTP request failed"));
                }
                return Ok((Bytes::from(media_text(103, 6)), url));
            }
            Ok((Bytes::from_static(b"seg"), url))
        })
    };
    let result = live
        .next_segment_with(Duration::from_secs(5), Duration::from_millis(1), &fetch)
        .await
        .unwrap();
    assert_eq!(result.unwrap(), Bytes::from_static(b"seg"));
    assert!(polls.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn endlist_ends_the_stream_cleanly_without_fetching() {
    let url = Url::parse(BASE).unwrap();
    let text = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:5.99,\n100.ts\n#EXTINF:5.99,\n101.ts\n#EXT-X-ENDLIST\n";
    let Playlist::Media(playlist) = parse(text).unwrap() else {
        panic!("expected media playlist");
    };
    let mut live = Live::new(url, playlist, Instant::now());
    live.next_sequence = live.playlist.end(); // past the final segment
    let fetch = |_url: Url, _limit: usize| -> BoxFetch {
        Box::pin(async { panic!("ENDLIST must not fetch") })
    };
    let result = live
        .next_segment_with(Duration::from_secs(5), Duration::from_millis(1), &fetch)
        .await
        .unwrap();
    assert!(result.is_none());
}
