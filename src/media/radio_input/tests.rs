use super::*;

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
async fn playlist_resolves_nested_wrappers_and_uses_final_response_url() {
    use futures_util::TryStreamExt;

    let start = checked_url(None, "https://radio.example.com/listen.pls").unwrap();
    let expected = audio::Format::from_mime("audio/aac").unwrap();
    let input = playlist::open(start, expected, async |url: Url| {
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
            "https://cdn.example.com/live" => (url, Some("audio/x-aacp"), ADTS),
            _ => panic!("unexpected URL: {url}"),
        };
        Ok(response(base, mime, vec![Bytes::from_static(body)]))
    })
    .await
    .unwrap();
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
