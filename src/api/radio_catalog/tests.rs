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
  "schema_version": 4,
  "generated_at": "2026-01-01T00:00:00+00:00",
  "featured": [],
  "station_count": 1,
  "stations": [{ "id": "test-fm", "name": "Test FM", "streams": [{ "url": "UPSTREAM/stream", "format": "audio", "content_type": "audio/mpeg", "codec": "mp3" }], "radiobrowser": [], "genres": ["jazz"] }],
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
        Arc::clone(&state.catalog),
        reqwest::Client::builder()
            .no_proxy()
            .timeout(timeout)
            .build()
            .unwrap(),
        url,
    );
    radio_catalog.browser = browser::RadioBrowser::for_test(
        radio_catalog
            .url
            .trim_end_matches("/catalog.json")
            .to_owned(),
    );
    // Exercise HTTP validation and cold-fetch errors without a bundled fallback.
    radio_catalog.test_skip_baked = true;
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
                .uri("/api/v1/radio/home")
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
        .route("/collections.json", get(|| async {
            r#"{"schema_version":1,"collections":[{"id":"jazz","name":"Jazz","description":"Jazz picks","station_ids":["test-fm"]}]}"#
        }))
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
        let catalog: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(catalog["collections"][0]["stationCount"], 1);
        assert_eq!(catalog["world"][0]["id"], "test-fm");
        assert!(catalog.get("extra").is_none());
    }
    // Two release assets and one redirect; no station URLs were fetched.
    assert_eq!(hits.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn rejects_all_catalog_versions_except_four() {
    for version in [1, 2, 3, 5] {
        let mut fixture = base_fixture();
        fixture["schema_version"] = version.into();
        if version == 3 {
            fixture["sources"] = serde_json::json!([]);
            fixture["stations"][0]["radiobrowser"] = serde_json::Value::Null;
        }
        let body = fixture.to_string();
        let upstream = Router::new().route("/catalog.json", get(move || async { body }));
        let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
        assert_error(
            request(&app).await,
            StatusCode::BAD_GATEWAY,
            "RADIO_CATALOG_UNAVAILABLE",
        )
        .await;
    }
}

#[tokio::test]
async fn rejects_malformed_json_and_incompatible_catalogs() {
    for body in [
        "{not json}".to_owned(),
        r#"[4, "2026-01-01T00:00:00Z", [], 0, []]"#.to_owned(),
        FIXTURE.replace("\"radiobrowser\": []", "\"radiobrowser\": {}"),
        FIXTURE.replace("\"genres\": [\"jazz\"]", "\"genre\": \"jazz\""),
        FIXTURE.replace("\"stations\": [", "\"not_stations\": ["),
        r#"{"schema_version":4,"generated_at":"2026-01-01T00:00:00Z","station_count":0,"stations":{}}"#.to_owned(),
    ] {
        let upstream = Router::new().route("/catalog.json", get(move || async { body }));
        let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
        assert_error(request(&app).await, StatusCode::BAD_GATEWAY, "RADIO_CATALOG_UNAVAILABLE").await;
    }
}

#[test]
fn hosted_catalog_drops_unavailable_art_and_mismatched_collections() {
    let mut fixture = base_fixture();
    fixture["stations"][0]["artwork"] = format!("artwork/{}.png", "a".repeat(64)).into();
    let lineup = serde_json::json!({"schema_version":1,"collections":[
        {"id":"new","name":"New","description":"New picks","station_ids":["unknown"]}
    ]});
    let catalog = release::hosted(
        fixture.to_string().as_bytes(),
        Ok(lineup.to_string().as_bytes()),
        false,
    )
    .unwrap();
    assert_eq!(catalog["collections"], serde_json::json!([]));
    assert_eq!(catalog["stations"][0]["id"], "test-fm");
    assert!(catalog["stations"][0]["artwork"].is_null());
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

fn base_fixture() -> serde_json::Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn mixed_stream_fixture() -> serde_json::Value {
    use serde_json::json;

    let mut fixture = base_fixture();
    fixture["stations"][0]["streams"] = json!([
        {"url":"https://radio.example.com/playlist.ogg", "format":"playlist", "content_type":"audio/ogg"},
        {"url":"https://radio.example.com/unknown.ogg", "format":"unknown", "content_type":"audio/ogg"},
        {"url":"https://radio.example.com/wrapper.ogg", "format":"audio", "content_type":"audio/x-scpls"},
        {"url":"https://radio.example.com/primary.ogg", "format":"audio", "content_type":"audio/aacp", "codec":"aac"},
        {"url":"https://radio.example.com/hls", "format":"hls", "content_type":"audio/x-mpegurl", "codec":"aac", "profile":"AAC-LC"},
        {"url":"http://127.0.0.1/unsafe", "format":"audio", "content_type":"audio/ogg"},
        {"url":"http://radio.example.com/alternate", "format":"audio", "content_type":"Application/Ogg; charset=UTF-8"}
    ]);
    fixture
}

#[tokio::test]
async fn queue_binds_the_zone_compatible_output_mime() {
    use serde_json::{Value, json};

    let fixture = mixed_stream_fixture().to_string();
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
    let home = serde_json::from_slice::<Value>(&body).unwrap();
    assert_eq!(home["world"][0]["id"], "test-fm");
    assert!(home["world"][0].get("streams").is_none());

    let (zone, token, ack) = super::super::tests::register_ack_player(
        &app,
        &state.players,
        "Station player",
        "station_mixed",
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
    let mut fixture = mixed_stream_fixture();
    fixture["station_count"] = 2.into();
    fixture["stations"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "wrapper-only", "name": "Wrapper", "genres": [], "radiobrowser": [],
        "streams": [{"url": "https://radio.example.com/listen.pls", "format": "playlist", "content_type": "audio/x-scpls",
            "target_format":"audio", "target_content_type":"audio/mpeg", "codec":"mp3"}]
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

    let target = "/media/radio/test-fm?mime=audio%2Faac&url=http://127.0.0.1/evil&seek=30";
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
        ("?mime=audio/aac&trace=not-a-uuid", StatusCode::BAD_REQUEST),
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
    use serde_json::json;

    let mut fixture = base_fixture();
    fixture["stations"][0]["streams"] = json!([
        {"url":"https://radio.example.com/one.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/two.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/three.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/four.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"}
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
    let mut fixture = base_fixture();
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
    let mut fixture = mixed_stream_fixture();
    fixture["station_count"] = 2.into();
    fixture["stations"].as_array_mut().unwrap().push(serde_json::json!({
        "id": "hls-only", "name":"HLS", "genres":[], "radiobrowser":[],
        "streams": [{"url": "https://radio.example.com/hls", "format": "hls", "codec":"aac", "profile":"AAC-LC", "content_type": "application/vnd.apple.mpegurl"}]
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

#[tokio::test]
async fn original_radio_transfer_probes_the_bound_format_only_for_a_transcode_only_target() {
    use crate::api::tests::{register_ack_player, send_loopback};
    if !radio_transcode_available("adts") {
        return;
    }
    let upstream = Router::new().route(
        "/catalog.json",
        get(|| async { FIXTURE.replace("UPSTREAM", "https://radio.example.com") }),
    );
    let (app, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(app);
    let probes = Arc::new(AtomicUsize::new(0));
    Arc::get_mut(&mut state).unwrap().radio_catalog.test_probe = Some(Box::new({
        let probes = Arc::clone(&probes);
        move |url, mime| {
            assert_eq!(
                (url, mime),
                ("https://radio.example.com/stream", "audio/mpeg")
            );
            Some(if probes.fetch_add(1, Ordering::SeqCst) == 0 {
                96
            } else {
                160
            })
        }
    }));
    let app = build_router(Arc::clone(&state));
    let (src, _, source_ack) = register_ack_player(&app, &state.players, "Phone", "src").await;
    let (dst, token, target_ack) = register_ack_player(&app, &state.players, "Desk", "dst").await;
    state
        .players
        .update(
            &dst,
            &token,
            crate::player::UpdateRequest {
                codecs: Some(vec!["audio/aac".into()]),
                ..Default::default()
            },
        )
        .unwrap();
    state
        .manager
        .set_audio_quality(&dst, AudioQuality::Opus96)
        .await
        .unwrap();
    let response = send_loopback(
        &app,
        Method::PUT,
        &format!("/api/v1/zones/{src}/queue"),
        r#"{"source":{"type":"radio","stationId":"test-fm"}}"#,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(probes.load(Ordering::SeqCst), 0);

    let source = state.manager.zone_snapshot(&src).unwrap();
    assert_eq!(source.active_quality, Some(AudioQuality::Original));
    assert_eq!(source.current_track.unwrap().radio_bitrate_kbps, None);
    let path = format!("/api/v1/zones/{src}/transfer");
    let body = format!(r#"{{"toZoneId":"{dst}"}}"#);
    // Evidence at the ceiling cannot authorize encoding or mutate either zone.
    let rejected = send_loopback(&app, Method::POST, &path, &body).await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(probes.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.manager.zone_snapshot(&src).unwrap().state,
        crate::queue::PlaybackState::Playing
    );
    assert!(state.manager.zone_snapshot(&dst).unwrap().queue.is_empty());
    let moved = send_loopback(&app, Method::POST, &path, &body).await;
    assert_eq!(moved.status(), StatusCode::OK);
    assert_eq!(probes.load(Ordering::SeqCst), 2);
    let snapshot = state.manager.zone_snapshot(&dst).unwrap();
    assert_eq!(snapshot.active_quality, Some(AudioQuality::Opus96));
    assert_eq!(
        snapshot.current_track.unwrap().radio_bitrate_kbps,
        Some(160)
    );
    source_ack.abort();
    target_ack.abort();
}

#[tokio::test]
async fn radio_resolution_probes_only_one_eligible_source_and_ignores_station_bitrate() {
    let mut fixture = base_fixture();
    fixture["stations"][0]["streams"] = serde_json::json!([
        {"url":"https://radio.example.com/high.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/unknown.aac", "format":"audio", "content_type":"audio/aac", "codec":"aac"},
        {"url":"https://radio.example.com/mirror.aac", "format":"audio", "content_type":"audio/aac", "codec":"aac"},
        {"url":"https://radio.example.com/live.wav", "format":"audio", "content_type":"audio/wav", "codec":"pcm_s16le"}
    ]);
    fixture["stations"][0]["radiobrowser"] =
        serde_json::json!([{"stationuuid":"test","codec":"MP3", "bitrate":320}]);
    let fixture = fixture.to_string();
    let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
    let (app, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(app);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_transcode_available = Some(true);
    let probes = Arc::new(std::sync::Mutex::new(Vec::new()));
    radio.test_probe = Some(Box::new({
        let probes = Arc::clone(&probes);
        move |url, mime| {
            probes.lock().unwrap().push(mime.to_owned());
            url.ends_with("/high.mp3").then_some(160)
        }
    }));
    let aac_only = RendererInfo {
        sink_protocols: vec!["http-get:*:audio/aac:*".into()],
        ..Default::default()
    };
    for quality in [
        AudioQuality::Original,
        AudioQuality::Wav,
        AudioQuality::Opus96,
    ] {
        let track = radio
            .queue_track("test-fm", &aac_only, quality)
            .await
            .unwrap();
        assert_eq!(track.mime, "audio/aac");
        assert_eq!(track.radio_bitrate_kbps, None);
    }
    // Preferred AAC has no evidence: don't try a mirror or switch to higher-rate MP3.
    assert_eq!(*probes.lock().unwrap(), ["audio/aac"]);

    let opus_only = RendererInfo {
        kind: "player".into(),
        sink_protocols: vec!["audio/webm; codecs=opus".into()],
        ..Default::default()
    };
    let track = radio
        .queue_track("test-fm", &opus_only, AudioQuality::Opus128)
        .await
        .unwrap();
    assert_eq!(track.mime, "audio/mpeg");
    assert_eq!(track.radio_bitrate_kbps, Some(160));
    assert_eq!(track.sample_rate, 0);
    assert_eq!(
        serde_json::to_value(&track).unwrap()["radioBitrateKbps"],
        160
    );
    let err = radio
        .queue_track("test-fm", &opus_only, AudioQuality::Opus160)
        .await
        .unwrap_err();
    assert_eq!(err.code, "CAPABILITY_UNSUPPORTED");

    let wav_and_opus = RendererInfo {
        sink_protocols: vec!["audio/wav".into(), "audio/webm; codecs=opus".into()],
        ..opus_only.clone()
    };
    let track = radio
        .queue_track("test-fm", &wav_and_opus, AudioQuality::Opus128)
        .await
        .unwrap();
    assert_eq!(track.mime, "audio/wav");
    assert_eq!(track.radio_bitrate_kbps, None);
    radio.test_transcode_available = Some(false);
    assert!(
        radio
            .queue_track("test-fm", &opus_only, AudioQuality::Opus96)
            .await
            .is_err()
    );
    assert_eq!(
        *probes.lock().unwrap(),
        ["audio/aac", "audio/mpeg", "audio/mpeg"]
    );
}

#[tokio::test]
async fn lossy_radio_head_is_noninvasive_and_get_never_falls_back_to_unencoded_audio() {
    let mut fixture = base_fixture();
    fixture["stations"][0]["streams"] = serde_json::json!([
        {"url":"https://radio.example.com/changed.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/fallback.mp3", "format":"audio", "content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/other.aac", "format":"audio", "content_type":"audio/aac", "codec":"aac"},
        {"url":"https://radio.example.com/listen.m3u", "format":"playlist", "content_type":"audio/x-mpegurl", "target_format":"audio", "target_content_type":"audio/mpeg", "codec":"mp3"},
        {"url":"https://radio.example.com/live.m3u8", "format":"hls", "content_type":"application/vnd.apple.mpegurl", "codec":"aac", "profile":"AAC-LC"}
    ]);
    fixture["stations"][0]["radiobrowser"] =
        serde_json::json!([{"stationuuid":"test","codec":"MP3", "bitrate":320}]);
    let fixture = fixture.to_string();
    let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
    let (app, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(app);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_transcode_available = Some(true);
    radio.test_probe = Some(Box::new(|_, _| {
        panic!("relay should verify on the actual GET")
    }));
    radio.test_relay = Some(Box::new(|_, _, _| {
        panic!("must not fall back to passthrough")
    }));
    let attempts = Arc::new(std::sync::Mutex::new(Vec::new()));
    radio.test_transcode = Some(Box::new({
        let attempts = Arc::clone(&attempts);
        move |url, mime, quality, container| {
            assert_eq!(mime, "audio/mpeg");
            assert_eq!(container, "adts");
            attempts
                .lock()
                .unwrap()
                .push(url.rsplit('/').next().unwrap().to_owned());
            if url.ends_with("/fallback.mp3") && quality == AudioQuality::Opus96 {
                Ok(Body::from("encoded AAC"))
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "bitrate no longer above target",
                ))
            }
        }
    }));
    let app = build_router(state);
    let target = "/media/radio/test-fm?mime=audio/mpeg&q=opus_96&c=adts&trace=55667788-1111-2222-3333-aabbccddeeff";
    let lookup = "/api/v1/radio/streams/55667788-1111-2222-3333-aabbccddeeff";
    let head = media_request(&app, Method::HEAD, target).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_TYPE], "audio/aac");
    assert_eq!(
        head.headers()["contentfeatures.dlna.org"],
        DLNA_FEATURES_TRANSCODED
    );
    assert!(attempts.lock().unwrap().is_empty());
    assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());

    for query in [
        "mime=audio/mpeg&q=opus_96",
        "mime=audio/mpeg&c=adts",
        "mime=audio/mpeg&q=wav&c=adts",
        "mime=audio/wav&q=opus_96&c=adts",
        "mime=audio/mpeg&q=opus_96&c=wav",
    ] {
        let invalid =
            media_request(&app, Method::GET, &format!("/media/radio/test-fm?{query}")).await;
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST, "{query}");
    }
    let response = media_request(&app, Method::GET, target).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/aac");
    assert_eq!(response.headers()[header::ACCEPT_RANGES], "none");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()["contentfeatures.dlna.org"],
        DLNA_FEATURES_TRANSCODED
    );
    let metadata = media_request(&app, Method::GET, lookup).await;
    let facts: serde_json::Value =
        serde_json::from_slice(&to_bytes(metadata.into_body(), 1024).await.unwrap()).unwrap();
    assert_eq!(
        facts,
        serde_json::json!({"delivery":"direct","codec":"mp3"})
    );
    assert_eq!(
        to_bytes(response.into_body(), 20).await.unwrap(),
        "encoded AAC"
    );
    let response = media_request(&app, Method::GET, &target.replace("opus_96", "opus_128")).await;
    assert_error(
        response,
        StatusCode::BAD_GATEWAY,
        "RADIO_STREAM_UNAVAILABLE",
    )
    .await;
    assert_eq!(
        media_request(&app, Method::GET, lookup).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        *attempts.lock().unwrap(),
        ["changed.mp3", "fallback.mp3", "changed.mp3", "fallback.mp3"]
    );
}

// FIP's 195 kbps HLS rendition and 192 kbps direct feed are a near tie.
// Lowering the direct rate makes it a fallback behind all the sampled children.
#[tokio::test]
async fn queue_and_media_share_the_first_supported_catalog_candidate() {
    use serde_json::json;

    for (hls_first, hls_available, expected) in [
        (false, true, "direct.aac"),
        (true, true, "master"),
        (true, false, "direct.aac"),
    ] {
        let mut fixture = base_fixture();
        let mut streams = json!([
            {"format":"audio", "url":"https://radio.example.com/wrong.aac", "content_type":"audio/aac", "codec":"mp3"},
            {"format":"hls", "url":"https://radio.example.com/master", "codec":"aac", "profile":"AAC-LC", "bitrate":195, "bitrate_source":"measured"},
            {"format":"audio", "url":"https://radio.example.com/direct.aac", "content_type":"audio/aac", "codec":"aac", "bitrate":64, "bitrate_source":"icy-br"},
            {"format":"audio", "url":"https://radio.example.com/low.mp3", "content_type":"audio/mpeg", "codec":"mp3"}
        ]);
        if !hls_first {
            streams.as_array_mut().unwrap().swap(1, 2);
        }
        fixture["stations"][0]["streams"] = streams;
        let fixture = fixture.to_string();
        let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
        let (app, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
        drop(app);
        let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
        radio.test_hls_available = Some(hls_available);
        radio.test_relay = Some(Box::new(move |url, kind, _| {
            assert_eq!(kind == RadioRelayKind::Audio, expected == "direct.aac");
            assert_eq!(url, format!("https://radio.example.com/{expected}"));
            Box::pin(async { Ok(Body::from("audio")) })
        }));
        let app = build_router(Arc::clone(&state));
        let (zone, token, ack) = super::super::tests::register_ack_player(
            &app,
            &state.players,
            "Station player",
            "station_v4",
        )
        .await;
        let response = super::super::tests::send_owner(
            &app,
            Method::PUT,
            &format!("/api/v1/zones/{zone}/queue"),
            r#"{"source":{"type":"radio","stationId":"test-fm"}}"#,
            &token,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let track = &state.manager.zone_snapshot(&zone).unwrap().queue[0].track;
        assert_eq!(track.mime, "audio/aac");
        assert_eq!(track.radio_bitrate_kbps, None);
        let target = "/media/radio/test-fm?mime=audio/aac";
        assert_live_headers(
            &media_request(&app, Method::HEAD, target).await,
            "audio/aac",
        );
        let get = media_request(&app, Method::GET, target).await;
        assert_live_headers(&get, "audio/aac");
        assert_eq!(to_bytes(get.into_body(), 16).await.unwrap(), "audio");
        ack.abort();
    }
}

#[tokio::test]
async fn catalog_measurement_does_not_authorize_encoding() {
    let mut fixture = base_fixture();
    fixture["stations"][0]["streams"] = serde_json::json!([{
        "format":"audio", "content_type":"audio/mpeg", "codec":"mp3",
        "url":"https://radio.example.com/high.mp3", "bitrate":320, "bitrate_source":"icy-br"
    }]);
    let fixture = fixture.to_string();
    let upstream = Router::new().route("/catalog.json", get(move || async { fixture }));
    let (app, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(app);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_transcode_available = Some(true);
    let opus_only = RendererInfo {
        kind: "player".into(),
        sink_protocols: vec!["audio/webm; codecs=opus".into()],
        ..Default::default()
    };
    for live_rate in [None, Some(96), Some(128), Some(160)] {
        radio.test_probe = Some(Box::new(move |_, _| live_rate));
        let track = radio
            .queue_track("test-fm", &opus_only, AudioQuality::Opus128)
            .await;
        if live_rate == Some(160) {
            assert_eq!(track.unwrap().radio_bitrate_kbps, live_rate);
        } else {
            assert_eq!(track.unwrap_err().code, "CAPABILITY_UNSUPPORTED");
        }
    }
}

mod opened;
mod refresh;

mod directory_integration;
mod discovery;
mod library;

#[tokio::test]
async fn staged_catalog_serves_verified_artwork_and_resolves_ordered_alternates() {
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("artwork")).unwrap();
    let png = b"\x89PNG\r\n\x1a\nfixture";
    let name = format!("{:x}.png", Sha256::digest(png));
    let art = format!("artwork/{name}");
    fs::write(root.join(&art), png).unwrap();
    let catalog = json!({"schema_version":4,"generated_at":"2026-12-13","station_count":1,
    "stations":[{"id":"tacet-fm","name":"FM","artwork":art,"artwork_colors":["#FFFF00","#882244"],"genres":["jazz","soul"],
    "radiobrowser":[{"stationuuid":"other"},{"stationuuid":"fm"}],"streams":[
        {"format":"playlist","url":"https://radio.example.org/list","target_format":"audio","target_content_type":"audio/aacp","codec":"aac"},
        {"format":"audio","url":"https://radio.example.org/direct","content_type":"audio/mpeg","codec":"mp3"},
        {"format":"hls","url":"https://radio.example.org/master","codec":"aac","profile":"AAC-LC","renditions":[{"codec":"aac","profile":"AAC-LC"}]},
        {"format":"audio","url":"http://localhost/live","content_type":"audio/mpeg"}
    ]}]});
    fs::write(root.join("catalog.json"), catalog.to_string()).unwrap();
    let mut groups = json!({"schema_version":1, "collections":[{"id":"test", "name":"Test", "description":"Jazz", "station_ids":["tacet-fm"]}]});
    fs::write(root.join("collections.json"), groups.to_string()).unwrap();
    let (router, mut state) =
        mock_app_with_state(Router::new(), listener().await, FETCH_TIMEOUT).await;
    drop(router);
    Arc::get_mut(&mut state).unwrap().radio_catalog.local = Some(root.into());
    let app = build_router(Arc::clone(&state));
    let bytes = to_bytes(request(&app).await.into_body(), MAX_CATALOG_BYTES)
        .await
        .unwrap();
    let home = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert_eq!(home["collections"][0]["id"], "test");
    assert_eq!(
        home["world"][0]["artworkUrl"],
        format!("/api/v1/radio/{art}")
    );
    let station = state
        .radio_catalog
        .resolve_station("tacet-fm")
        .await
        .unwrap();
    assert_eq!(station.track.radio_station_uuid.as_deref(), Some("fm"));
    assert_eq!(station.track.genre, "jazz");
    assert_eq!(
        station
            .candidates
            .iter()
            .map(|c| (c.url.path(), c.mime))
            .collect::<Vec<_>>(),
        [
            ("/list", "audio/aac"),
            ("/direct", "audio/mpeg"),
            ("/master", "audio/aac")
        ]
    );
    assert_eq!(
        home["world"][0]["artworkColors"],
        json!(["#FFFF00", "#882244"])
    );
    assert_eq!(
        json!(station.track)["artworkColors"],
        home["world"][0]["artworkColors"]
    );
    let url = &station.track.artwork_url;
    assert_eq!(url, &format!("/api/v1/radio/{art}"));
    let response = media_request(&app, Method::GET, url).await;
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        to_bytes(response.into_body(), 100).await.unwrap().as_ref(),
        png
    );
    fs::write(root.join(&art), b"damaged").unwrap();
    assert_eq!(
        media_request(&app, Method::GET, url).await.status(),
        StatusCode::NOT_FOUND
    );
    assert!(release::artwork_name("artwork/../catalog.json").is_none());
    groups["collections"][0]["station_ids"] = json!(["unknown"]);
    fs::write(root.join("collections.json"), groups.to_string()).unwrap();
    assert!(release::local(root).is_err());
    state
        .radio_catalog
        .cache
        .lock()
        .await
        .as_mut()
        .unwrap()
        .expires_at = Instant::now();
    let reloaded = state.radio_catalog.load().await.unwrap();
    assert_eq!(reloaded.collections[0].id, "test");
    assert_eq!(reloaded.station("tacet-fm").unwrap().name, "FM");
}
