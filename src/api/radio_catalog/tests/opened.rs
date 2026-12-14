use super::*;

#[tokio::test]
async fn opened_facts_follow_successful_fallback_and_response_lifetime() {
    use futures_util::StreamExt;
    use serde_json::json;

    const MEDIA: &str =
        "/media/radio/test-fm?mime=audio/aac&trace=55667788-1111-2222-3333-aabbccddeeff";
    const FACTS: &str = "/api/v1/radio/streams/55667788-1111-2222-3333-aabbccddeeff";
    let mut fixture = base_fixture();
    fixture["stations"][0]["streams"] = json!([
        {"url":"https://radio.example.com/best","format":"audio","content_type":"audio/aac","codec":"aac","bitrate":256,"bitrate_source":"icy-br"},
        {"url":"https://radio.example.com/fallback?secret=token","format":"hls","codec":"aac","profile":"HE-AAC","bitrate":96,"bitrate_source":"measured","bandwidth_kbps":512,"sample_rate":44100,"channels":2}
    ]);
    let app = media_app(
        fixture.to_string(),
        true,
        Box::new(|_, kind, _| {
            Box::pin(async move {
                match kind {
                    RadioRelayKind::Hls => Ok(Body::from("audio")),
                    _ => Err(std::io::Error::other("offline")),
                }
            })
        }),
    )
    .await;
    let head = media_request(&app, Method::HEAD, MEDIA).await;
    assert_live_headers(&head, "audio/aac");
    let missing = media_request(&app, Method::GET, FACTS).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.headers()[header::CACHE_CONTROL], "no-store");

    let older = media_request(&app, Method::GET, MEDIA).await;
    let newer = media_request(&app, Method::GET, MEDIA).await;
    assert_live_headers(&newer, "audio/aac");
    drop(older);
    let facts = media_request(&app, Method::GET, FACTS).await;
    assert_eq!(facts.status(), StatusCode::OK);
    assert_eq!(facts.headers()[header::CACHE_CONTROL], "no-store");
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(facts.into_body(), 1024).await.unwrap()).unwrap();
    assert_eq!(
        json,
        json!({"delivery":"hls","codec":"aac","profile":"HE-AAC","bitrateKbps":96,"bitrateSource":"measured","sampleRate":44100,"channels":2})
    );
    let mut stream = newer.into_body().into_data_stream();
    assert_eq!(stream.next().await.unwrap().unwrap(), "audio");
    assert!(stream.next().await.is_none());
    assert_eq!(
        media_request(&app, Method::GET, FACTS).await.status(),
        StatusCode::NOT_FOUND
    );
    let disconnected = media_request(&app, Method::GET, MEDIA).await;
    drop(disconnected);
    assert_eq!(
        media_request(&app, Method::GET, FACTS).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn playlist_exposes_only_delivery_and_open_trace_count_is_bounded() {
    use serde_json::json;
    let mut fixture = base_fixture();
    fixture["stations"][0]["radiobrowser"] =
        json!([{"stationuuid":"test","codec":"MP3", "bitrate":320}]);
    fixture["stations"][0]["streams"] = json!([{"format":"playlist", "target_format":"audio","target_content_type":"audio/mpeg", "url":"https://radio.example.org/listen", "codec":"mp3", "bitrate":320,"bitrate_source":"measured", "channels":2}]);
    let app = media_app(
        fixture.to_string(),
        false,
        Box::new(|_, _, _| Box::pin(async { Ok(Body::from("audio")) })),
    )
    .await;
    let mut bodies = Vec::new();
    let mut paths = Vec::new();
    for n in 0..5 {
        let trace = format!("55667788-1111-2222-3333-{n:012x}");
        let media = format!("/media/radio/test-fm?mime=audio/mpeg&trace={trace}");
        let body = media_request(&app, Method::GET, &media).await;
        assert_live_headers(&body, "audio/mpeg");
        bodies.push(body);
        paths.push(format!("/api/v1/radio/streams/{trace}"));
    }
    assert_eq!(
        media_request(&app, Method::GET, &paths[0]).await.status(),
        StatusCode::NOT_FOUND
    );
    for path in &paths[1..] {
        let res = media_request(&app, Method::GET, path).await;
        let facts: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 1024).await.unwrap()).unwrap();
        assert_eq!(facts, json!({"delivery":"playlist"}));
    }
}
