use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request};
use axum::response::Redirect;
use axum::routing::get;
use futures_util::{future::join_all, stream};
use tower::ServiceExt;

use super::*;
use crate::api::build_router;
use crate::library::Catalog;
use crate::queue::{Manager as QueueManager, StreamMode};

const FIXTURE: &str = r#"{
  "schema_version": 1,
  "generated_at": "2026-01-01T00:00:00+00:00",
  "sources": [{ "name": "Test source", "repo": "https://example.invalid/repo", "license": "CC0-1.0", "commit": "abc123" }],
  "station_count": 1,
  "stations": [{ "id": "test-fm", "name": "Test FM", "urls": ["UPSTREAM/stream"], "radiobrowser": null }],
  "extra": "preserved"
}"#;

async fn mock_app(
    upstream: Router,
    listener: tokio::net::TcpListener,
    timeout: Duration,
) -> Router {
    mock_app_with_state(upstream, listener, timeout).await.0
}

async fn mock_app_with_state(
    upstream: Router,
    listener: tokio::net::TcpListener,
    timeout: Duration,
) -> (Router, Arc<AppState>) {
    let url = format!("http://{}/catalog.json", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let catalog = Catalog::new_in_memory(vec![]);
    let manager = QueueManager::new(Arc::clone(&catalog), None, 4320, StreamMode::Relay);
    let mut state = AppState::new(catalog, None, manager, None, String::new());
    let mut radio_catalog = RadioCatalog::with_client(
        reqwest::Client::builder()
            .no_proxy()
            .timeout(timeout)
            .build()
            .unwrap(),
        url,
    );
    radio_catalog.test_hls_available = Some(true);
    Arc::get_mut(&mut state).unwrap().radio_catalog = radio_catalog;
    (build_router(Arc::clone(&state)), state)
}

async fn listener() -> tokio::net::TcpListener {
    tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap()
}

async fn request(app: &Router) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/radio/catalog")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn assert_error(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"]["code"], code);
    assert_eq!(json["error"]["retryable"], true);
}

#[tokio::test]
async fn follows_release_redirect_and_coalesces_concurrent_requests() {
    let listener = listener().await;
    let fixture = FIXTURE.replace(
        "UPSTREAM",
        &format!("http://{}", listener.local_addr().unwrap()),
    );
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = Router::new()
        .route(
            "/catalog.json",
            get(|| async { Redirect::temporary("/release-asset") }),
        )
        .route(
            "/release-asset",
            get({
                let fixture = fixture.clone();
                move || async { fixture }
            }),
        )
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(axum::middleware::from_fn({
            let hits = Arc::clone(&hits);
            move |request, next: axum::middleware::Next| {
                hits.fetch_add(1, Ordering::Relaxed);
                async move { next.run(request).await }
            }
        }));
    let app = mock_app(upstream, listener, FETCH_TIMEOUT).await;
    let responses = join_all((0..8).map(|_| request(&app))).await;
    for response in responses.into_iter().chain([request(&app).await]) {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body = to_bytes(response.into_body(), MAX_CATALOG_BYTES)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), fixture.as_bytes());
    }
    // Exactly one release request and one redirect; no station URLs were fetched.
    assert_eq!(hits.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn rejects_malformed_json_and_incompatible_catalogs() {
    for body in [
        "{not json}".to_owned(),
        r#"[1, "2026-01-01T00:00:00Z", [], 0, []]"#.to_owned(),
        FIXTURE.replace("\"schema_version\": 1", "\"schema_version\": 3"),
        FIXTURE.replace("\"stations\": [", "\"not_stations\": ["),
        r#"{"schema_version":1,"generated_at":"2026-01-01T00:00:00Z","sources":[],"station_count":0,"stations":{}}"#.to_owned(),
    ] {
        let upstream = Router::new().route("/catalog.json", get(move || async { body }));
        let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
        assert_error(request(&app).await, StatusCode::BAD_GATEWAY, "RADIO_CATALOG_UNAVAILABLE").await;
    }
}

#[tokio::test]
async fn briefly_caches_upstream_status_failures() {
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = Router::new().route(
        "/catalog.json",
        get({
            let hits = Arc::clone(&hits);
            move || async move {
                hits.fetch_add(1, Ordering::Relaxed);
                StatusCode::NOT_FOUND
            }
        }),
    );
    let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
    for response in join_all((0..8).map(|_| request(&app))).await {
        assert_error(
            response,
            StatusCode::BAD_GATEWAY,
            "RADIO_CATALOG_UNAVAILABLE",
        )
        .await;
    }
    assert_eq!(hits.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn rejects_oversized_stream_without_a_content_length() {
    let upstream = Router::new().route(
        "/catalog.json",
        get(|| async {
            let chunk = Bytes::from(vec![b' '; 65536]);
            let chunks = std::iter::once(Bytes::from_static(FIXTURE.as_bytes()))
                .chain((0..=(MAX_CATALOG_BYTES / chunk.len())).map(move |_| chunk.clone()));
            Body::from_stream(stream::iter(chunks.map(Ok::<_, Infallible>)))
        }),
    );
    let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
    assert_error(
        request(&app).await,
        StatusCode::BAD_GATEWAY,
        "RADIO_CATALOG_UNAVAILABLE",
    )
    .await;
}

#[tokio::test]
async fn times_out_reading_the_upstream_body() {
    let upstream = Router::new().route(
        "/catalog.json",
        get(|| async { Body::from_stream(stream::pending::<Result<Bytes, Infallible>>()) }),
    );
    let app = mock_app(upstream, listener().await, Duration::from_millis(100)).await;
    assert_error(
        request(&app).await,
        StatusCode::GATEWAY_TIMEOUT,
        "RADIO_CATALOG_TIMEOUT",
    )
    .await;
}

#[tokio::test]
async fn queue_source_accepts_only_catalog_station_ids() {
    let hits = Arc::new(AtomicUsize::new(0));
    let fixture = FIXTURE.replace("UPSTREAM/stream", "https://radio.example.com/live.mp3");
    let upstream = Router::new().route(
        "/catalog.json",
        get({
            let hits = Arc::clone(&hits);
            move || async move {
                hits.fetch_add(1, Ordering::Relaxed);
                fixture
            }
        }),
    );
    let (app, state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    let (zone, token, ack) = super::super::tests::register_ack_player(
        &app,
        &state.players,
        "Station player",
        "station_test",
    )
    .await;
    let queue = format!("/api/v1/zones/{zone}/queue");
    for (source, status) in [
        (
            r#"{"type":"radio","stationId":"test-fm","url":"https://evil.example.com/stream"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"type":"radio","stationId":"https://evil.example.com/stream"}"#,
            StatusCode::NOT_FOUND,
        ),
        (
            r#"{"type":"radio","stationId":"missing"}"#,
            StatusCode::NOT_FOUND,
        ),
        (r#"{"type":"radio","stationId":"test-fm"}"#, StatusCode::OK),
    ] {
        let response = super::super::tests::send_owner(
            &app,
            Method::PUT,
            &queue,
            &format!(r#"{{"source":{source}}}"#),
            &token,
        )
        .await;
        assert_eq!(response.status(), status, "{source}");
    }
    let response = super::super::tests::send_owner(
        &app,
        Method::POST,
        &format!("{queue}/items"),
        r#"{"source":{"type":"radio","stationId":"test-fm"},"autoplay":false}"#,
        &token,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 8192).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["queue"].as_array().unwrap().len(), 2);
    assert_eq!(json["currentTrack"]["id"], "radio:test-fm");
    assert_eq!(json["durationSec"], 0);
    assert_eq!(json["renderer"]["supportsSeek"], false);
    assert!(!String::from_utf8_lossy(&body).contains("live.mp3"));
    assert_eq!(hits.load(Ordering::Relaxed), 1);
    ack.abort();
}

fn v2_fixture() -> serde_json::Value {
    use serde_json::{Value, json};

    let mut fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    fixture["schema_version"] = json!(2);
    fixture["stations"][0]["urls"] = json!(["https://radio.example.com/legacy.mp3"]);
    fixture["stations"][0]["streams"] = json!([
        {"url":"https://radio.example.com/hls", "format":"hls", "content_type":"audio/x-mpegurl"},
        {"url":"https://radio.example.com/playlist.ogg", "format":"playlist", "content_type":"audio/ogg"},
        {"url":"https://radio.example.com/unknown.ogg", "format":"unknown", "content_type":"audio/ogg"},
        {"url":"https://radio.example.com/wrapper.ogg", "format":"audio", "content_type":"audio/x-scpls"},
        {"url":"https://radio.example.com/primary.ogg", "format":"audio", "content_type":"audio/aacp"},
        {"url":"http://127.0.0.1/unsafe", "format":"audio", "content_type":"audio/ogg"},
        {"url":"http://radio.example.com/alternate", "format":"audio", "content_type":"Application/Ogg; charset=UTF-8"}
    ]);
    fixture
}

#[tokio::test]
async fn v2_queue_binds_the_zone_compatible_output_mime() {
    use serde_json::{Value, json};

    let fixture = v2_fixture().to_string();
    let upstream = Router::new().route(
        "/catalog.json",
        get({
            let fixture = fixture.clone();
            move || async { fixture }
        }),
    );
    let (app, state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    let response = request(&app).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), MAX_CATALOG_BYTES)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), fixture.as_bytes());

    let (zone, token, ack) = super::super::tests::register_ack_player(
        &app,
        &state.players,
        "Station player",
        "station_v2",
    )
    .await;
    let queue = format!("/api/v1/zones/{zone}/queue");
    let set_codecs = |codecs: &[&str]| {
        state
            .players
            .update(
                &zone,
                &token,
                serde_json::from_value(json!({"codecs": codecs})).unwrap(),
            )
            .unwrap();
    };
    let source = r#"{"source":{"type":"radio","stationId":"test-fm"}}"#;
    set_codecs(&["audio/mpeg", "application/x-mpegurl"]);
    let response = super::super::tests::send_owner(&app, Method::PUT, &queue, source, &token).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(error["error"]["code"], "CAPABILITY_UNSUPPORTED");
    assert!(state.manager.zone_snapshot(&zone).unwrap().queue.is_empty());

    for (codecs, selected) in [
        (["audio/aac", "audio/ogg"], "audio/aac"),
        (["application/ogg", "audio/mpeg"], "audio/ogg"),
    ] {
        set_codecs(&codecs);
        let response =
            super::super::tests::send_owner(&app, Method::PUT, &queue, source, &token).await;
        assert_eq!(response.status(), StatusCode::OK);
        let snapshot = state.manager.zone_snapshot(&zone).unwrap();
        let track = &snapshot.queue[0].track;
        assert_eq!(track.external_id, "test-fm");
        assert_eq!(track.mime, selected);
        assert_eq!(
            (track.sample_rate, track.bit_depth, track.channels),
            (0, 0, 0)
        );
    }
    ack.abort();
}

// Replace the relay boundary, not the router or catalog client.
async fn media_app(fixture: String, available: bool, relay: TestRelay) -> Router {
    let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
    let (original, mut state) =
        mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(original);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_hls_available = Some(available);
    radio.test_relay = Some(relay);
    build_router(state)
}

async fn media_request(app: &Router, method: Method, target: &str) -> Response {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(target)
                .header(header::RANGE, "bytes=100-")
                .header(header::IF_NONE_MATCH, "*")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

fn assert_live_headers(response: &Response, mime: &str) {
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers[header::CONTENT_TYPE], mime);
    assert_eq!(headers[header::ACCEPT_RANGES], "none");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(headers["transfermode.dlna.org"], "Streaming");
    assert_eq!(headers["contentfeatures.dlna.org"], DLNA_FEATURES_STREAMING);
    for absent in [
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ETAG,
        header::LAST_MODIFIED,
    ] {
        assert!(!headers.contains_key(absent));
    }
}

#[tokio::test]
async fn radio_head_validates_without_opening_station_and_get_falls_back_only_within_mime() {
    let mut fixture = v2_fixture();
    fixture["stations"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "wrapper-only",
        "radiobrowser": {"codec": "MP3"},
        "streams": [{"url": "https://radio.example.com/listen.pls", "format": "playlist", "content_type": "audio/x-scpls"}]
    }));
    let attempts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let app = media_app(
        fixture.to_string(),
        true,
        Box::new({
            let attempts = Arc::clone(&attempts);
            move |url, kind, mime| {
                attempts
                    .lock()
                    .unwrap()
                    .push((url.to_owned(), kind, mime.to_owned()));
                Box::pin(async move {
                    match kind {
                        RadioRelayKind::Hls => Ok(Body::from("AAC data")),
                        RadioRelayKind::Playlist => Ok(Body::from("MP3 data")),
                        RadioRelayKind::Audio => Err(std::io::Error::other("connection failed")),
                    }
                })
            }
        }),
    )
    .await;

    let target = "/media/radio/test-fm?mime=audio%2Faac&url=http://127.0.0.1/evil&q=wav&seek=30";
    let head = media_request(&app, Method::HEAD, target).await;
    assert_live_headers(&head, "audio/aac");
    assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());
    for id in ["missing", "https%3A%2F%2Fevil.example.com%2Fstream"] {
        let head = media_request(
            &app,
            Method::HEAD,
            &format!("/media/radio/{id}?mime=audio/aac"),
        )
        .await;
        assert_eq!(head.status(), StatusCode::NOT_FOUND);
        assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());
    }
    for (query, status) in [
        ("", StatusCode::BAD_REQUEST),
        ("?mime=audio/aacp", StatusCode::BAD_REQUEST),
        ("?mime=audio/aac&mime=audio/ogg", StatusCode::BAD_REQUEST),
        ("?mime=audio/mpeg", StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let res = media_request(&app, Method::GET, &format!("/media/radio/test-fm{query}")).await;
        assert_eq!(res.status(), status, "{query}");
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    }
    assert!(attempts.lock().unwrap().is_empty());

    let get = media_request(&app, Method::GET, target).await;
    assert_live_headers(&get, "audio/aac");
    assert_eq!(to_bytes(get.into_body(), 20).await.unwrap(), "AAC data");

    let get = media_request(
        &app,
        Method::GET,
        "/media/radio/wrapper-only?mime=audio/mpeg",
    )
    .await;
    assert_live_headers(&get, "audio/mpeg");
    assert_eq!(to_bytes(get.into_body(), 20).await.unwrap(), "MP3 data");

    assert_eq!(
        attempts
            .lock()
            .unwrap()
            .iter()
            .map(|(url, kind, mime)| (url.as_str(), *kind, mime.as_str()))
            .collect::<Vec<_>>(),
        [
            (
                "https://radio.example.com/primary.ogg",
                RadioRelayKind::Audio,
                "audio/aac"
            ),
            (
                "https://radio.example.com/hls",
                RadioRelayKind::Hls,
                "audio/aac"
            ),
            (
                "https://radio.example.com/listen.pls",
                RadioRelayKind::Playlist,
                "audio/mpeg"
            ),
        ],
    );
}

#[tokio::test]
async fn radio_route_uses_media_validation_for_a_catalog_candidate() {
    // This host passes the preliminary catalog filter but the media helper
    // rejects the special-use suffix before making any upstream request.
    let fixture = FIXTURE.replace("UPSTREAM/stream", "https://radio.invalid/live.mp3");
    let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
    let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
    let target = "/media/radio/test-fm?mime=audio/mpeg";
    assert_live_headers(
        &media_request(&app, Method::HEAD, target).await,
        "audio/mpeg",
    );
    assert_error(
        media_request(&app, Method::GET, target).await,
        StatusCode::BAD_GATEWAY,
        "RADIO_STREAM_UNAVAILABLE",
    )
    .await;
}

#[tokio::test]
async fn radio_get_caps_failed_attempts_and_does_not_expose_upstream_errors() {
    use serde_json::{Value, json};

    let mut fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    fixture["stations"][0]["urls"] = json!([
        "https://radio.example.com/one.mp3",
        "https://radio.example.com/two.mp3",
        "https://radio.example.com/three.mp3",
        "https://radio.example.com/four.mp3"
    ]);
    let hits = Arc::new(AtomicUsize::new(0));
    let app = media_app(
        fixture.to_string(),
        true,
        Box::new({
            let hits = Arc::clone(&hits);
            move |_, _, _| {
                hits.fetch_add(1, Ordering::Relaxed);
                Box::pin(async { Err(std::io::Error::other("upstream token=secret")) })
            }
        }),
    )
    .await;
    let response = media_request(&app, Method::GET, "/media/radio/test-fm?mime=audio/mpeg").await;
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_error(
        response,
        StatusCode::BAD_GATEWAY,
        "RADIO_STREAM_UNAVAILABLE",
    )
    .await;
    assert_eq!(hits.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn radio_get_times_out_a_stalled_candidate_and_tries_the_next() {
    let mut fixture = v2_fixture();
    fixture["stations"][0]["streams"] = serde_json::json!([
        {"url":"https://radio.example.com/slow", "format":"audio", "content_type":"audio/mpeg"},
        {"url":"https://radio.example.com/fallback", "format":"audio", "content_type":"audio/mp3"},
    ]);
    let app = media_app(
        fixture.to_string(),
        false,
        Box::new(|url, kind, mime| {
            assert_eq!(kind, RadioRelayKind::Audio);
            assert_eq!(mime, "audio/mpeg");
            if url.ends_with("/fallback") {
                Box::pin(async { Ok(Body::from("fallback")) })
            } else {
                Box::pin(std::future::pending())
            }
        }),
    )
    .await;
    let response = media_request(&app, Method::GET, "/media/radio/test-fm?mime=audio/mpeg").await;
    assert_live_headers(&response, "audio/mpeg");
    assert_eq!(
        to_bytes(response.into_body(), 20).await.unwrap(),
        "fallback"
    );
}

#[tokio::test]
async fn missing_ffmpeg_disables_only_hls_candidates() {
    let mut fixture = v2_fixture();
    fixture["stations"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "hls-only",
        "streams": [{"url": "https://radio.example.com/hls", "format": "hls", "content_type": "application/vnd.apple.mpegurl"}]
    }));
    let fixture = fixture.to_string();
    let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
    let (original, mut state) =
        mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(original);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_hls_available = Some(false);
    radio.test_relay = Some(Box::new(|_, kind, mime| {
        assert_eq!(kind, RadioRelayKind::Audio);
        assert_eq!(mime, "audio/aac");
        Box::pin(async { Ok(Body::from("direct AAC")) })
    }));
    let app = build_router(Arc::clone(&state));
    let (zone, token, ack) = super::super::tests::register_ack_player(
        &app,
        &state.players,
        "Station player",
        "station_no_ffmpeg",
    )
    .await;
    let queue = format!("/api/v1/zones/{zone}/queue");
    let direct = super::super::tests::send_owner(
        &app,
        Method::PUT,
        &queue,
        r#"{"source":{"type":"radio","stationId":"test-fm"}}"#,
        &token,
    )
    .await;
    assert_eq!(direct.status(), StatusCode::OK);
    let direct = media_request(&app, Method::GET, "/media/radio/test-fm?mime=audio/aac").await;
    assert_live_headers(&direct, "audio/aac");
    assert_eq!(
        to_bytes(direct.into_body(), 20).await.unwrap(),
        "direct AAC"
    );
    let queued = super::super::tests::send_owner(
        &app,
        Method::PUT,
        &queue,
        r#"{"source":{"type":"radio","stationId":"hls-only"}}"#,
        &token,
    )
    .await;
    let get = media_request(&app, Method::GET, "/media/radio/hls-only?mime=audio/aac").await;
    for response in [queued, get] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(error["error"]["code"], "RADIO_RELAY_UNAVAILABLE");
    }
    let head = media_request(&app, Method::HEAD, "/media/radio/hls-only?mime=audio/aac").await;
    assert_eq!(head.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());
    ack.abort();
}
