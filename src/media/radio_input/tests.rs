use super::*;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use futures_util::{StreamExt, TryStreamExt, stream};

#[test]
fn station_requests_identify_the_player_to_stream_hosts() {
    let url = Url::parse("https://radio.example.org/live").unwrap();
    let request = station_request(&reqwest::Client::new(), &url)
        .build()
        .unwrap();
    assert_eq!(
        request
            .headers()
            .get(header::USER_AGENT)
            .and_then(|value| value.to_str().ok()),
        Some(concat!("tacet/", env!("CARGO_PKG_VERSION")))
    );
}

#[test]
fn radio_urls_require_public_http_and_no_userinfo_or_control_characters() {
    for url in [
        "file:///tmp/audio",
        "ftp://example.com/audio",
        "http://user:secret@example.com/audio",
        "http://@example.com/audio",
        "http://%75ser@example.com/audio",
        "http://example.com/\nsecret",
        "http://example.com/\u{7f}",
        " http://example.com/",
        "http://example.com\\@10.0.0.1/",
        "http://localhost./audio",
        "http://station.localhost/audio",
        "http://station.local/audio",
        "http://station.home.arpa/audio",
        "http://singlelabel/audio",
        "http://example.com:0/",
        "http://0177.0.0.1/audio",
        "http://2130706433/audio",
        "http://0x7f000001/audio",
        "http://169.254.169.254/audio",
        "http://[::ffff:127.0.0.1]/audio",
        "http://[fe80::1%25en0]/audio",
    ] {
        assert!(checked_url(None, url).is_err(), "accepted {url}");
    }

    for url in [
        "https://example.com/live?token=secret",
        "http://93.184.216.34:8080/",
        "https://[2606:4700:4700::1111]/",
    ] {
        assert!(checked_url(None, url).is_ok(), "rejected {url}");
    }
}

#[test]
fn radio_relative_targets_receive_the_same_validation() {
    let base = checked_url(None, "https://cdn.example.com/live/playlist?secret=1").unwrap();
    assert_eq!(
        checked_url(Some(&base), "../segment.aac#not-sent")
            .unwrap()
            .as_str(),
        "https://cdn.example.com/segment.aac"
    );
    for target in [
        "//192.168.0.1/audio",
        "file:///tmp/test",
        "//a@b.example/",
        "///@b.example/",
        "//[fd00::1]/audio",
    ] {
        assert!(
            checked_url(Some(&base), target).is_err(),
            "accepted {target}"
        );
    }
    let err = checked_url(Some(&base), "https://user:secret@example.com").unwrap_err();
    assert!(!err.to_string().contains("secret"));
}

#[test]
fn dns_answers_must_all_be_public_and_unscoped() {
    let public = ["8.8.8.8:80", "[2001:4860:4860::8888]:80"].map(|addr| addr.parse().unwrap());
    assert_eq!(checked_answers(public).unwrap(), public);
    assert_eq!(checked_answers([public[0]; 2]).unwrap(), public[..1]);
    assert!(checked_answers(std::iter::empty()).is_err());
    assert!(checked_answers([public[0]; MAX_DNS_ANSWERS + 1]).is_err());
    assert!(
        checked_answers([SocketAddr::V6(std::net::SocketAddrV6::new(
            "2001:4860:4860::8888".parse().unwrap(),
            80,
            0,
            1
        ))])
        .is_err()
    );

    for addr in [
        "0.0.0.0:80",
        "10.0.0.1:80",
        "100.64.0.1:80",
        "127.0.0.1:80",
        "169.254.1.1:80",
        "172.31.0.1:80",
        "192.0.2.1:80",
        "192.88.99.1:80",
        "192.168.0.1:80",
        "198.19.0.1:80",
        "198.51.100.1:80",
        "203.0.113.1:80",
        "224.0.0.1:80",
        "240.0.0.1:80",
        "255.255.255.255:80",
        "[::]:80",
        "[::1]:80",
        "[::ffff:8.8.8.8]:80",
        "[64:ff9b::a00:1]:80",
        "[2001:0::1]:80",
        "[2001:db8::1]:80",
        "[2002:a00:1::1]:80",
        "[3fff:f00::1]:80",
        "[fc00::1]:80",
        "[fe80::1]:80",
        "[fec0::1]:80",
        "[ff02::1]:80",
    ] {
        assert!(
            checked_answers([public[0], addr.parse().unwrap()]).is_err(),
            "accepted {addr}"
        );
    }
}

#[tokio::test]
async fn unpinned_name_has_no_dns_fallback() {
    use reqwest::dns::Resolve;
    assert!(
        NoDnsFallback
            .resolve("cdn.example.com".parse().unwrap())
            .await
            .is_err()
    );
}

fn response(url: Url, mime: Option<&str>, chunks: Vec<Bytes>) -> Response {
    use reqwest::ResponseBuilderExt;

    let mut builder = http::Response::builder().url(url);
    if let Some(mime) = mime {
        builder = builder.header(header::CONTENT_TYPE, mime);
    }
    builder
        .body(reqwest::Body::wrap_stream(futures_util::stream::iter(
            chunks.into_iter().map(Ok::<_, io::Error>),
        )))
        .unwrap()
        .into()
}

const ADTS: &[u8] = &[0xff, 0xf1, 0x50, 0x80, 0x01, 0x1f, 0xfc, 0x00];

fn bitrate_response(mime: &[&str], rates: &[&str], body: reqwest::Body) -> Response {
    let mut response = http::Response::builder();
    for value in mime {
        response = response.header(header::CONTENT_TYPE, *value);
    }
    for value in rates {
        response = response.header("icy-br", *value);
    }
    response.body(body).unwrap().into()
}

fn unreadable_probe_body() -> reqwest::Body {
    reqwest::Body::wrap_stream(futures_util::stream::poll_fn(
        |_| -> std::task::Poll<Option<io::Result<Bytes>>> { panic!("probe read the body") },
    ))
}

#[test]
fn bitrate_requires_a_single_valid_header_and_matching_audio_type() {
    let expected = audio::Format::Aac;
    let response = bitrate_response(
        &["Audio/AAC+; charset=binary"],
        &["192"],
        unreadable_probe_body(),
    );
    assert_eq!(response_bitrate(&response, expected), Some(192));
    for rates in [
        &[][..],
        &[""],
        &["0"],
        &["+192"],
        &["-192"],
        &["192k"],
        &["192.0"],
        &["192, 256"],
        &["192", "192"],
        &["192", "256"],
        &["4294967296"],
    ] {
        let response = bitrate_response(&["audio/aac"], rates, unreadable_probe_body());
        assert_eq!(response_bitrate(&response, expected), None, "{rates:?}");
    }
    for mime in [
        &[][..],
        &["application/octet-stream"],
        &["audio/mpeg"],
        &["audio/x-mpegurl"],
        &["audio/aac", "audio/aac"],
        &["audio/aac, audio/mpeg"],
        &["audio/aac; charset=binary, audio/mpeg"],
    ] {
        let response = bitrate_response(mime, &["192"], unreadable_probe_body());
        assert_eq!(response_bitrate(&response, expected), None, "{mime:?}");
    }
    let response = bitrate_response(&["application/ogg"], &["192"], unreadable_probe_body());
    assert_eq!(response_bitrate(&response, audio::Format::Ogg), None);
}

#[tokio::test]
async fn bitrate_probe_is_header_only_and_skips_requests_when_saturated() {
    let slots = Semaphore::new(1);
    let url = "https://radio.example.com/listen";
    assert_eq!(
        probe_bitrate(url, "audio/aac", &slots, async |url| {
            assert_eq!(url.path(), "/listen");
            Ok(bitrate_response(
                &["audio/aacp"],
                &["192"],
                unreadable_probe_body(),
            ))
        })
        .await,
        Some(192)
    );
    let _permit = slots.try_acquire().unwrap();
    assert_eq!(
        probe_bitrate(url, "audio/aac", &slots, async |_| {
            panic!("saturated probe tried to open a request")
        })
        .await,
        None
    );
}

#[tokio::test]
async fn bitrate_probe_deadline_releases_its_slot() {
    let slots = Semaphore::new(1);
    let result = timeout(
        Duration::from_secs(3),
        probe_bitrate(
            "https://radio.example.com/listen",
            "audio/aac",
            &slots,
            async |_| std::future::pending().await,
        ),
    )
    .await
    .expect("probe did not enforce its own deadline");
    assert_eq!(result, None);
    assert_eq!(slots.available_permits(), 1);
}

#[tokio::test]
async fn relay_rechecks_its_own_rate_strictly_then_validates_audio_bytes() {
    use futures_util::TryStreamExt;

    let expected = audio::Format::Aac;
    for rates in [&[][..], &["127"], &["128"], &["129", "129"], &["129kbps"]] {
        let result = audio_above_bitrate(
            bitrate_response(&["audio/aac"], rates, unreadable_probe_body()),
            expected,
            128,
        )
        .await;
        assert!(
            matches!(result, Err(err) if err.kind() == io::ErrorKind::Unsupported),
            "{rates:?}"
        );
    }
    let response = bitrate_response(&["audio/aac"], &["129"], reqwest::Body::from("#EXTM3U\n"));
    let result = audio_above_bitrate(response, expected, 128).await;
    assert!(matches!(result, Err(err) if err.kind() == io::ErrorKind::InvalidData));

    let response = bitrate_response(&["audio/aac"], &["129"], reqwest::Body::from(ADTS));
    let input = audio_above_bitrate(response, expected, 128).await.unwrap();
    assert_eq!(input.try_collect::<Vec<_>>().await.unwrap().concat(), ADTS);
}

#[tokio::test]
async fn audio_requires_matching_mime_and_header_and_preserves_original_bytes() {
    use futures_util::TryStreamExt;

    let url = Url::parse("https://radio.example.com/audio").unwrap();
    let expected = audio::Format::from_mime("audio/aac").unwrap();
    let id3 = b"ID3\x04\x00\x00\x00\x00\x00\x04time";
    let chunks = [id3.as_slice(), &ADTS[..3], &ADTS[3..], ADTS];
    let input = audio::open(
        response(
            url.clone(),
            Some("Audio/AAC+; charset=binary"),
            chunks.map(Bytes::from_static).to_vec(),
        ),
        expected,
    )
    .await
    .unwrap();
    let body = input.try_collect::<Vec<_>>().await.unwrap().concat();
    assert_eq!(body, chunks.concat());

    for (mime, body) in [
        (None, ADTS),
        (Some("application/octet-stream"), ADTS),
        (Some("audio/mp4"), ADTS),
        (Some("text/html"), ADTS),
        (Some("audio/aac"), b"<html>not audio</html>".as_slice()),
        (Some("audio/aacp"), b"#EXTM3U\nstream.aac\n".as_slice()),
        (
            Some("audio/aac"),
            b"[playlist]\nFile1=stream.aac".as_slice(),
        ),
        (Some("audio/aac"), &ADTS[..3]),
    ] {
        assert!(
            audio::open(
                response(url.clone(), mime, vec![Bytes::from_static(body)]),
                expected
            )
            .await
            .is_err(),
            "accepted {mime:?}: {body:?}"
        );
    }
}

#[tokio::test]
async fn aac_mid_frame_join_preserves_audio_from_the_verified_boundary() {
    use futures_util::TryStreamExt;

    let url = Url::parse("https://radio.example.com/kalx-320.aac").unwrap();
    let frames = ADTS.repeat(4);
    let open = |prefix: &[u8], data: &[u8]| {
        let body = [prefix, data].concat();
        let chunks = body.chunks(3).map(Bytes::copy_from_slice).collect();
        audio::open(
            response(url.clone(), Some("audio/aacp"), chunks),
            audio::Format::Aac,
        )
    };
    let input = open(&[0xaf, 0xa1, 0x26, 0xca, 0x33], &frames)
        .await
        .unwrap();
    assert_eq!(
        input.try_collect::<Vec<_>>().await.unwrap().concat(),
        frames
    );
    // A stray sync word, or a second one at a different distance than the
    // claimed frame length, is not enough to identify a boundary.
    assert!(open(b"junk", ADTS).await.is_err());
    assert!(open(b"junk", &[ADTS, b"gap", ADTS].concat()).await.is_err());
    let mut mismatched = ADTS.repeat(3);
    mismatched[ADTS.len() + 2] ^= 0x04; // Different sample rate at the correct boundary.
    assert!(open(b"junk", &mismatched).await.is_err());
    assert!(open(&vec![0; 8192], &frames).await.is_err());
}

#[tokio::test]
async fn playlist_resolves_nested_wrappers_and_uses_final_response_url() {
    use futures_util::TryStreamExt;

    let start = checked_url(None, "https://radio.example.com/listen.pls").unwrap();
    let expected = audio::Format::from_mime("audio/aac").unwrap();
    let (input, resolved) = playlist::open(start, expected, async |url: Url| {
        let (base, mime, body): (_, _, &[u8]) = match url.as_str() {
            "https://radio.example.com/listen.pls" => (
                Url::parse("https://cdn.example.com/path/listen.pls").unwrap(),
                Some("audio/x-scpls"),
                b"[Playlist]\nFile2=primary.m3u\nFile1=backup\nNumberOfEntries=2\n".as_slice(),
            ),
            "https://cdn.example.com/path/backup" => {
                (url, Some("text/html"), b"<html>offline</html>")
            }
            "https://cdn.example.com/path/primary.m3u" => (
                url,
                None,
                b"\xef\xbb\xbf#EXTM3U\r\n#EXTINF:-1,Radio\r\n../live\r\n",
            ),
            "https://cdn.example.com/live" => (
                Url::parse("https://audio.example.com/final").unwrap(),
                Some("audio/x-aacp"),
                ADTS,
            ),
            _ => panic!("unexpected URL: {url}"),
        };
        Ok(response(base, mime, vec![Bytes::from_static(body)]))
    })
    .await
    .unwrap();
    assert_eq!(
        resolved.unwrap().as_str(),
        "https://audio.example.com/final"
    );
    assert_eq!(input.try_collect::<Vec<_>>().await.unwrap().concat(), ADTS);
}

#[tokio::test]
async fn playlist_rejects_unsafe_targets_hls_and_unbounded_wrappers() {
    let start = checked_url(None, "https://radio.example.com/0").unwrap();
    let expected = audio::Format::from_mime("audio/aac").unwrap();
    for body in [
        b"#EXTM3U\nvalid.aac\n//127.0.0.1/live".to_vec(),
        b"#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:3,\nsegment.aac".to_vec(),
        b"[playlist]\nFile1=audio\nFile1=second".to_vec(),
        b"<html>error</html>".to_vec(),
        b"audio.aac\n".repeat(17),
        vec![b'#'; 64 * 1024 + 1],
    ] {
        let result = playlist::open(start.clone(), expected, async |url: Url| {
            assert_eq!(url, start, "playlist target should not be fetched");
            Ok(response(
                url,
                Some("text/plain"),
                vec![Bytes::copy_from_slice(&body)],
            ))
        })
        .await;
        assert!(result.is_err());
    }

    let result = playlist::open(start, expected, async |url: Url| {
        let depth = url.path()[1..].parse::<usize>().unwrap();
        assert!(
            depth <= 3,
            "wrapper nesting limit did not stop further fetches"
        );
        let body = format!("#EXTM3U\n/{}\n", depth + 1);
        Ok(response(url, Some("audio/x-mpegurl"), vec![body.into()]))
    })
    .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn hls_rejects_a_non_aac_relay_type_before_fetching() {
    let result = open(
        "https://radio.example.com/live.m3u8",
        RadioInputKind::Hls,
        "audio/mpeg",
    )
    .await;
    assert!(matches!(result, Err(err) if err.to_string().contains("requires an AAC")));
}

// --- Bounded mid-stream recovery for direct radio audio ---------------------

/// Scripts the guarded reopen fetch: each call pops the next response and
/// records the URL it was asked to reopen. Running out of scripted responses
/// panics, so an unexpected extra retry fails the test loudly.
fn scripted_fetch(responses: Vec<io::Result<Response>>) -> (ReopenFetch, Arc<Mutex<Vec<Url>>>) {
    let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (q, s) = (queue.clone(), seen.clone());
    let fetch: ReopenFetch = Arc::new(move |url: Url| {
        let (q, s) = (q.clone(), s.clone());
        Box::pin(async move {
            s.lock().unwrap().push(url);
            q.lock()
                .unwrap()
                .pop_front()
                .expect("reopen exceeded the scripted responses")
        })
    });
    (fetch, seen)
}

#[tokio::test]
async fn direct_rejoins_only_live_framed_audio() {
    check_passthrough_recovery(RadioInputKind::Audio).await;
}

#[tokio::test]
async fn playlist_rejoins_only_live_framed_audio() {
    check_passthrough_recovery(RadioInputKind::Playlist).await;
}

async fn check_passthrough_recovery(kind: RadioInputKind) {
    let wrapper = Url::parse("https://radio.example.com/listen.m3u").unwrap();
    let target = wrapper.join("audio").unwrap();
    let endpoint = Url::parse("https://cdn.example.com/final").unwrap();
    for (format, prefix, finite) in [
        (audio::Format::Mpeg, &b"\xff\xfb\x90\x64"[..], false),
        (audio::Format::Aac, ADTS, false),
        (audio::Format::Aac, ADTS, true),
        (audio::Format::Wav, b"RIFF\0\0\0\0WAVE", false),
    ] {
        let audio = || {
            response(
                endpoint.clone(),
                Some(format.mime()),
                vec![Bytes::from_static(prefix)],
            )
        };
        let mut first = audio();
        if finite {
            first
                .headers_mut()
                .insert(header::CONTENT_LENGTH, prefix.len().into());
        }
        let list = response(
            wrapper.clone(),
            Some("audio/x-mpegurl"),
            vec![Bytes::from_static(b"#EXTM3U\naudio\n")],
        );
        let mut responses = vec![Ok(first), Ok(audio())];
        let mut expected = vec![target.clone()];
        if kind == RadioInputKind::Playlist {
            responses.insert(0, Ok(list));
            expected.insert(0, wrapper.clone());
        }
        let (fetch, seen) = scripted_fetch(responses);
        let mut stream = open_passthrough(
            expected[0].clone(),
            kind,
            format,
            |url| fetch(url),
            fetch.clone(),
        )
        .await
        .unwrap();
        assert_eq!(stream.next().await.unwrap().unwrap(), prefix);
        if format != audio::Format::Wav && !finite {
            assert_eq!(stream.next().await.unwrap().unwrap(), prefix);
            expected.push(endpoint.clone());
        } else {
            assert!(
                stream.next().await.is_none(),
                "replayed {format:?} (finite={finite})"
            );
        }
        assert_eq!(*seen.lock().unwrap(), expected);
    }
}

#[tokio::test]
async fn reopen_rejects_a_newly_finite_response_before_splicing() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    let mut file = response(
        url.clone(),
        Some("audio/aac"),
        vec![Bytes::from_static(ADTS)],
    );
    file.headers_mut()
        .insert(header::CONTENT_LENGTH, ADTS.len().into());
    let (fetch, seen) = scripted_fetch(vec![Ok(file)]);
    let mut input = recoverable(
        Box::pin(stream::empty()),
        url.clone(),
        audio::Format::Aac,
        fetch,
    );
    let err = input.next().await.unwrap().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(*seen.lock().unwrap(), [url]);
}

#[tokio::test]
async fn eof_reopens_the_resolved_url_and_splices_continuation() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    let first = Bytes::from_static(ADTS);
    let second = Bytes::from_static(ADTS);
    let original: RadioInput = Box::pin(stream::iter([Ok(first.clone())]));
    let (fetch, seen) = scripted_fetch(vec![Ok(response(
        url.clone(),
        Some("audio/aacp"),
        vec![second.clone()],
    ))]);
    let mut input = recoverable(original, url.clone(), audio::Format::Aac, fetch);
    assert_eq!(input.next().await.unwrap().unwrap(), first);
    assert_eq!(input.next().await.unwrap().unwrap(), second);
    // The continuation came from one guarded reopen of the final resolved URL.
    assert_eq!(*seen.lock().unwrap(), vec![url]);
}

#[tokio::test]
async fn recovery_splices_passthrough_bytes_without_transformation() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    // Distinct frames so any dropped, duplicated, reordered, or rewritten byte
    // (or merged/split chunk) is visible.
    let frames: Vec<Bytes> = (0..5u8)
        .map(|i| {
            let mut frame = ADTS.to_vec();
            frame[7] = i;
            Bytes::from(frame)
        })
        .collect();
    let head = frames[..2].to_vec();
    let original: RadioInput = Box::pin(stream::iter(head.into_iter().map(Ok)));
    let (fetch, _seen) = scripted_fetch(vec![Ok(response(
        url.clone(),
        Some("audio/aacp"),
        frames[2..].to_vec(),
    ))]);
    let mut input = recoverable(original, url, audio::Format::Aac, fetch);
    let mut got = Vec::new();
    for _ in 0..frames.len() {
        got.push(input.next().await.unwrap().unwrap());
    }
    assert_eq!(got, frames);
}

#[tokio::test]
async fn permanent_validation_failure_during_reopen_is_not_retried() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    // A mismatched content type on reopen is a permanent validation failure.
    let original: RadioInput = Box::pin(stream::iter([Ok(Bytes::from_static(ADTS))]));
    let (fetch, seen) = scripted_fetch(vec![Ok(response(
        url.clone(),
        Some("text/html"),
        vec![Bytes::from_static(b"<html></html>")],
    ))]);
    let mut input = recoverable(original, url.clone(), audio::Format::Aac, fetch);
    assert_eq!(
        input.next().await.unwrap().unwrap(),
        Bytes::from_static(ADTS)
    );
    let err = input.next().await.unwrap().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(seen.lock().unwrap().len(), 1);

    // A reopen fetch that fails validation outright (e.g. non-public DNS) also
    // surfaces immediately without a retry loop.
    let (fetch, seen) = scripted_fetch(vec![Err(invalid(
        "radio destination is not a public address",
    ))]);
    let mut input = recoverable(Box::pin(stream::empty()), url, audio::Format::Aac, fetch);
    let err = input.next().await.unwrap().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn deterministic_upstream_status_on_reopen_is_not_retried() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    // A 403 on reopen is a permanent application failure: one attempt, no loop.
    let (fetch, seen) = scripted_fetch(vec![Err(io::Error::other(
        "radio upstream HTTP 403 Forbidden",
    ))]);
    let mut input = recoverable(
        Box::pin(stream::empty()),
        url.clone(),
        audio::Format::Aac,
        fetch,
    );
    assert!(input.next().await.unwrap().is_err());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn retryable_upstream_status_keeps_using_the_reopen_budget() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    // 503 says "retry": recovery keeps attempting within the bounded budget.
    let (fetch, seen) = scripted_fetch(
        (0..MAX_REOPENS)
            .map(|_| Err(io::Error::other("radio upstream HTTP 503")))
            .collect(),
    );
    let input = recoverable(Box::pin(stream::empty()), url, audio::Format::Aac, fetch);
    // Budget exhaustion ends the body cleanly; the point is the attempt count.
    input.try_collect::<Vec<_>>().await.unwrap();
    assert_eq!(seen.lock().unwrap().len(), MAX_REOPENS as usize);
}

#[tokio::test]
async fn reopen_budget_exhaustion_ends_the_stream() {
    let url = Url::parse("https://radio.example.com/live").unwrap();
    let original: RadioInput = Box::pin(stream::empty());
    // Every reopen validates, but the station immediately ends again.
    let responses = (0..MAX_REOPENS)
        .map(|_| {
            Ok(response(
                url.clone(),
                Some("audio/aacp"),
                vec![Bytes::from_static(ADTS)],
            ))
        })
        .collect();
    let (fetch, seen) = scripted_fetch(responses);
    let input = recoverable(original, url, audio::Format::Aac, fetch);
    let body = input.try_collect::<Vec<_>>().await.unwrap().concat();
    assert_eq!(body, ADTS.repeat(MAX_REOPENS as usize));
    assert_eq!(seen.lock().unwrap().len(), MAX_REOPENS as usize);
}

#[tokio::test]
async fn consumer_disconnect_cancels_the_inflight_reopen() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll};

    let url = Url::parse("https://radio.example.com/live").unwrap();
    let (opened_tx, mut opened_rx) = tokio::sync::mpsc::unbounded_channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let fetch: ReopenFetch = {
        let cancelled = cancelled.clone();
        Arc::new(move |_url: Url| {
            let opened_tx = opened_tx.clone();
            let cancelled = cancelled.clone();
            Box::pin(async move {
                opened_tx.send(()).unwrap();
                struct CancelGuard(Arc<AtomicBool>);
                impl Drop for CancelGuard {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _guard = CancelGuard(cancelled);
                std::future::pending::<io::Result<Response>>().await
            })
        })
    };
    let mut input = recoverable(Box::pin(stream::empty()), url, audio::Format::Aac, fetch);
    // One poll drives the EOF into an in-flight reopen that never completes.
    let mut next = Box::pin(input.next());
    let mut cx = Context::from_waker(std::task::Waker::noop());
    assert!(matches!(next.as_mut().poll(&mut cx), Poll::Pending));
    assert!(opened_rx.try_recv().is_ok());
    assert!(!cancelled.load(Ordering::SeqCst));
    // The consumer disconnects: dropping the stream cancels the reopen.
    drop(next);
    drop(input);
    assert!(cancelled.load(Ordering::SeqCst));
}

#[test]
fn reopen_budget_resets_after_a_healthy_run() {
    let t0 = Instant::now();
    let mut budget = ReopenBudget {
        attempts: 0,
        window_start: None,
        healthy_since: Some(t0),
    };
    assert!(budget.allow(t0));
    assert!(budget.allow(t0));
    assert_eq!(budget.attempts, 2);
    // ~30s of continuous audio restores the full budget.
    budget.on_audio(t0 + AUDIO_BUDGET_RESET);
    assert_eq!(budget.attempts, 0);
    assert!(budget.window_start.is_none());
    assert!(budget.allow(t0 + AUDIO_BUDGET_RESET));
    assert_eq!(budget.attempts, 1);
}

#[test]
fn reopen_budget_is_bounded_by_attempts_and_wall_time() {
    let t0 = Instant::now();
    let mut budget = ReopenBudget {
        attempts: 0,
        window_start: None,
        healthy_since: Some(t0),
    };
    for _ in 0..MAX_REOPENS {
        assert!(budget.allow(t0));
    }
    assert!(!budget.allow(t0));
    // An old episode window ends recovery even with attempts remaining.
    let mut budget = ReopenBudget {
        attempts: 0,
        window_start: Some(t0),
        healthy_since: Some(t0),
    };
    assert!(!budget.allow(t0 + REOPEN_WINDOW + Duration::from_secs(1)));
}

#[test]
fn reopen_budget_does_not_count_outage_time_toward_reset() {
    let t0 = Instant::now();
    let mut budget = ReopenBudget::new();
    budget.on_audio(t0);
    budget.allow(t0 + Duration::from_secs(20));
    // A failure at t=20 breaks the healthy run; audio resumes at t=25.
    budget.note_interruption();
    budget.on_audio(t0 + Duration::from_secs(25));
    // At t=30 only ~5s of post-recovery audio has flowed: no reset yet.
    budget.on_audio(t0 + Duration::from_secs(30));
    assert_eq!(budget.attempts, 1);
    // 30s after audio actually resumed (t=55) the budget resets.
    budget.on_audio(t0 + Duration::from_secs(55));
    assert_eq!(budget.attempts, 0);
}

#[test]
fn reopen_budget_trickle_of_slow_reopens_stays_bounded() {
    let t0 = Instant::now();
    let mut budget = ReopenBudget::new();
    // A station where each reopen is slow (~30s), yields one chunk, then EOFs.
    // Outage and reopen time must not count toward the healthy-run reset, or
    // the budget would restore every cycle and reopens would be unbounded.
    let mut denied = false;
    for cycle in 0..10u64 {
        let now = t0 + Duration::from_secs(30 * (cycle + 1));
        budget.note_interruption();
        if !budget.allow(now) {
            denied = true;
            break;
        }
        budget.on_audio(now);
    }
    assert!(denied, "a trickle of slow reopens must stay bounded");
}

#[tokio::test]
async fn inspection_requires_a_public_station_and_verifies_declared_audio() {
    assert!(
        crate::media::inspect_radio("http://127.0.0.1/live")
            .await
            .is_err()
    );
    let start = checked_url(None, "https://radio.example.com/misleading.m3u8").unwrap();
    for (declared, canonical, data) in [
        ("Audio/AAC+; charset=binary", "audio/aac", ADTS),
        ("audio/mp3", "audio/mpeg", &[0xff, 0xfb, 0x90, 0x64]),
        ("audio/x-flac", "audio/flac", b"fLaC\0\0\0\x22"),
        ("audio/m4a", "audio/mp4", b"\0\0\0\x10ftypM4A \0\0\0\0"),
        ("audio/x-wav", "audio/wav", b"RIFF\0\0\0\0WAVE"),
    ] {
        let inspection: crate::media::RadioInspection =
            playlist::inspect(start.clone(), async |_| {
                Ok(bitrate_response(
                    &[declared],
                    &["192"],
                    reqwest::Body::from(data),
                ))
            })
            .await
            .unwrap();
        assert_eq!(inspection.kind, RadioRelayKind::Audio);
        assert_eq!(inspection.mime, canonical);
        assert_eq!(inspection.bitrate_kbps, Some(192));
    }
    for mime in [
        &["audio/mpeg"][..],
        &["text/html"],
        &["audio/aac", "audio/aac"],
    ] {
        assert!(
            playlist::inspect(start.clone(), async |_| {
                Ok(bitrate_response(
                    mime,
                    &["192"],
                    reqwest::Body::from(ADTS.repeat(3)),
                ))
            })
            .await
            .is_err()
        );
    }
}

#[tokio::test]
async fn generic_audio_inspection_and_relay_require_strong_matching_bytes() {
    let start = checked_url(None, "https://radio.example.com/live").unwrap();
    let mut frame = vec![0xff, 0xfb, 0x90, 0x64];
    frame.resize(417, 0x55);
    for (mime, data, canonical) in [
        (None, ADTS.repeat(4), "audio/aac"),
        (
            Some("application/octet-stream"),
            frame.repeat(3),
            "audio/mpeg",
        ),
        (None, b"fLaC\0\0\0\x22".to_vec(), "audio/flac"),
    ] {
        let source = || {
            response(
                start.clone(),
                mime,
                data.chunks(3).map(Bytes::copy_from_slice).collect(),
            )
        };
        let result = playlist::inspect(start.clone(), async |_| Ok(source()))
            .await
            .unwrap();
        assert_eq!(
            result,
            RadioInspection {
                kind: RadioRelayKind::Audio,
                mime: canonical,
                bitrate_kbps: None
            }
        );
        let expected = audio::Format::from_mime(result.mime).unwrap();
        let input = audio::open(source(), expected).await.unwrap();
        assert_eq!(input.try_collect::<Vec<_>>().await.unwrap().concat(), data);
        assert!(audio::open(source(), audio::Format::Wav).await.is_err());
    }
    for data in [
        ADTS.repeat(2),
        frame.repeat(2),
        b"\0\0\0\x10ftypmp42\0\0\0\0".to_vec(),
        vec![0; 128 * 1024 + 1],
    ] {
        assert!(
            playlist::inspect(start.clone(), async |url| {
                Ok(response(url, None, vec![Bytes::copy_from_slice(&data)]))
            })
            .await
            .is_err()
        );
    }
}

#[tokio::test]
async fn inspection_follows_plain_wrappers_like_playback_without_inheriting_target_bitrate() {
    let start = checked_url(None, "https://radio.example.com/start").unwrap();
    let fetch = async |url: Url| {
        let mut response = match url.path() {
            "/start" => response(
                Url::parse("https://cdn.example.com/sub/list.pls").unwrap(),
                Some("audio/x-scpls"),
                vec![Bytes::from_static(
                    b"[playlist]\nFile1=bad\nFile2=list.m3u8\n",
                )],
            ),
            "/sub/bad" => response(
                url,
                Some("audio/mpeg"),
                vec![Bytes::from_static(b"not audio")],
            ),
            "/sub/list.m3u8" => response(
                url,
                Some("application/vnd.apple.mpegurl"),
                vec![Bytes::from_static(b"#EXTM3U\n#EXTINF:-1,Radio\n../live\n")],
            ),
            "/live" => response(url, None, vec![ADTS.repeat(3).into()]),
            _ => panic!("unexpected target: {url}"),
        };
        response
            .headers_mut()
            .insert("icy-br", "256".parse().unwrap());
        Ok(response)
    };
    let info = playlist::inspect(start.clone(), fetch).await.unwrap();
    assert_eq!(
        info,
        RadioInspection {
            kind: RadioRelayKind::Playlist,
            mime: "audio/aac",
            bitrate_kbps: None
        }
    );
    let (input, resolved) =
        playlist::open(start, audio::Format::from_mime(info.mime).unwrap(), fetch)
            .await
            .unwrap();
    assert_eq!(resolved.unwrap().path(), "/live");
    assert_eq!(
        input.try_collect::<Vec<_>>().await.unwrap().concat(),
        ADTS.repeat(3)
    );
}

#[tokio::test]
async fn inspection_validates_live_hls_and_rejects_unsafe_or_unsupported_playlists() {
    let start = checked_url(None, "https://radio.example.com/start").unwrap();
    let info = playlist::inspect(start.clone(), async |url: Url| {
        let body: &[u8] = match url.path() {
            "/start" => b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000\nvariant\n",
            "/variant" => b"#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\nsegment.ts\n",
            _ => panic!("inspection must not fetch segments"),
        };
        Ok(response(url, None, vec![Bytes::from_static(body)]))
    })
    .await
    .unwrap();
    assert_eq!(
        info,
        RadioInspection {
            kind: RadioRelayKind::Hls,
            mime: "audio/aac",
            bitrate_kbps: None
        }
    );
    for body in [
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\nsegment.ts\n#EXT-X-ENDLIST\n",
        "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXTINF:5,\n//127.0.0.1/segment.ts\n",
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100,CODECS=\"mp3\"\nvariant\n",
        "#EXTM3U\nvalid\n//192.168.1.1/live\n",
        "[playlist]\nFile1=file:///etc/passwd\n",
    ] {
        assert!(
            playlist::inspect(start.clone(), async |url| {
                assert_eq!(url, start);
                Ok(response(
                    url,
                    Some("text/plain"),
                    vec![Bytes::from_static(body.as_bytes())],
                ))
            })
            .await
            .is_err()
        );
    }
}
