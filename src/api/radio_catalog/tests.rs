use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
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
    Arc::get_mut(&mut state).unwrap().radio_catalog = RadioCatalog::with_client(
        reqwest::Client::builder()
            .no_proxy()
            .timeout(timeout)
            .build()
            .unwrap(),
        url,
    );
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
    use axum::http::Method;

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

#[tokio::test]
async fn v2_catalog_and_queue_use_compatible_stream_metadata() {
    use axum::http::Method;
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
    let fixture = fixture.to_string();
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
    set_codecs(&["audio/ogg; codecs=vorbis", "application/x-mpegurl"]);
    let response = super::super::tests::send_owner(
        &app,
        Method::PUT,
        &queue,
        r#"{"source":{"type":"radio","stationId":"test-fm"}}"#,
        &token,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = state.manager.zone_snapshot(&zone).unwrap();
    assert_eq!(
        snapshot.queue[0].track.radio_stream_url,
        "http://radio.example.com/alternate"
    );
    assert_eq!(snapshot.queue[0].track.mime, "audio/ogg");

    set_codecs(&["application/x-mpegurl"]);
    let items = format!("{queue}/items");
    let source = r#"{"source":{"type":"radio","stationId":"test-fm"},"autoplay":false}"#;
    let response =
        super::super::tests::send_owner(&app, Method::POST, &items, source, &token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = state.manager.zone_snapshot(&zone).unwrap();
    assert_eq!(
        snapshot.queue[1].track.radio_stream_url,
        "https://radio.example.com/hls"
    );
    assert_eq!(
        snapshot.queue[1].track.mime,
        "application/vnd.apple.mpegurl"
    );

    set_codecs(&["audio/mpeg"]);
    let response =
        super::super::tests::send_owner(&app, Method::POST, &items, source, &token).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let error: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(error["error"]["code"], "CAPABILITY_UNSUPPORTED");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no compatible stream")
    );
    assert_eq!(state.manager.zone_snapshot(&zone).unwrap().queue.len(), 2);
    ack.abort();
}
