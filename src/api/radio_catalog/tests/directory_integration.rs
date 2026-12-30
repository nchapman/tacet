use super::*;
use crate::api::tests::{register_ack_player_stream, send_owner};
use crate::media::RadioInspection;
use serde_json::{Value, json};

const UUID: &str = "12345678-1111-2222-3333-aabbccddeeff";
const ID: &str = "rb-12345678-1111-2222-3333-aabbccddeeff";
const SOURCE: &str = "https://radio.example.com/live?secret=123";

async fn directory_app() -> (Router, Arc<AppState>) {
    let upstream = Router::new().route("/json/stations/search", get(|| async {
        axum::Json(json!([{
            "stationuuid":UUID, "name":"River FM", "url":SOURCE,
            "url_resolved":"https://radio.example.com/expired", "codec":"MP3", "bitrate":320, "hls":1,
        }]))
    }));
    let (app, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    drop(app);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_inspect = Some(|url| {
        if url.ends_with("/expired") {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        assert_eq!(url, SOURCE);
        Ok(RadioInspection {
            kind: RadioRelayKind::Audio,
            mime: "audio/aac",
            bitrate_kbps: None,
        })
    });
    radio.test_relay = Some(Box::new(|url, kind, mime| {
        assert_eq!(
            (url, kind, mime),
            (SOURCE, RadioRelayKind::Audio, "audio/aac")
        );
        Box::pin(async { Ok(Body::from("live")) })
    }));
    radio.test_transcode_available = Some(true);
    radio.test_probe = Some(Box::new(|_, _| panic!("must use the existing inspection")));
    (build_router(Arc::clone(&state)), state)
}

async fn metadata(app: &Router, method: Method, target: &str) -> Value {
    let response = media_request(app, method, target).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(
        !std::str::from_utf8(&body)
            .unwrap()
            .contains("radio.example.com")
    );
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn directory_rejects_ambiguous_or_invalid_requests_and_unprepared_relays() {
    let (app, _) = directory_app().await;
    for query in [
        "",
        "query=River",
        "q=x",
        "q=fm&country=US",
        "q=fm&url=http://example.org",
        "lat=NaN&lon=1&radiusKm=10",
        "lat=0&lon=0&radiusKm=251",
        "region=BC",
    ] {
        let uri = format!("/api/v2/radio/directory?{query}");
        assert_eq!(
            media_request(&app, Method::GET, &uri).await.status(),
            StatusCode::BAD_REQUEST,
            "{query}"
        );
    }
    let rows = metadata(&app, Method::GET, "/api/v2/radio/directory?q=River").await;
    assert_eq!(rows["stations"][0]["id"], ID);
    let uri = format!("/media/radio/{ID}?mime=audio/aac");
    assert_eq!(
        media_request(&app, Method::GET, &uri).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn favorite_survives_a_cold_directory_and_listed_bitrate_never_authorizes_encoding() {
    let (app, state) = directory_app().await;
    let rows = metadata(
        &app,
        Method::GET,
        "/api/v2/radio/stations?q=River&includeDirectory=true",
    )
    .await;
    assert_eq!(rows["total"], 1);
    assert_eq!(rows["stations"][0]["id"], ID);
    let favorite = format!("/api/v2/radio/favorites/{ID}");
    let saved = metadata(&app, Method::PUT, &favorite).await;
    assert_eq!(
        saved,
        json!({"favorites":[ID],"recent":[],"stations":rows["stations"]})
    );
    // The test server has no byuuid route. A new catalog must use the saved record.
    let mut cold = RadioCatalog::new(Arc::clone(&state.catalog));
    cold.browser = browser::RadioBrowser::for_test(
        state
            .radio_catalog
            .url
            .trim_end_matches("/catalog.json")
            .into(),
    );
    cold.test_inspect = state.radio_catalog.test_inspect;
    cold.test_transcode_available = Some(true);
    let renderer = RendererInfo {
        sink_protocols: vec!["http-get:*:audio/aac:*".into()],
        ..Default::default()
    };
    let track = cold
        .queue_track(ID, &renderer, AudioQuality::Opus96)
        .await
        .unwrap();
    assert_eq!(track.mime, "audio/aac");
    assert_eq!(track.radio_bitrate_kbps, None);
    assert!(!serde_json::to_string(&track).unwrap().contains("secret"));
    assert_eq!(
        metadata(&app, Method::DELETE, &favorite).await,
        json!({"favorites":[],"recent":[]})
    );
}

#[tokio::test]
async fn original_directory_playback_keeps_inspected_bitrate_for_later_transfer() {
    let (app, mut state) = directory_app().await;
    metadata(&app, Method::GET, "/api/v2/radio/directory?q=River").await;
    drop(app);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.test_inspect = Some(|_| {
        Ok(RadioInspection {
            kind: RadioRelayKind::Audio,
            mime: "audio/mpeg",
            bitrate_kbps: Some(160),
        })
    });
    let track = radio
        .queue_track(ID, &RendererInfo::default(), AudioQuality::Original)
        .await
        .unwrap();
    assert_eq!(track.radio_bitrate_kbps, Some(160));
}

#[tokio::test]
async fn inspection_reports_capacity_timeout_and_exhausted_sources_separately() {
    use std::io::{ErrorKind, Result};
    type Inspect = fn(&str) -> Result<RadioInspection>;
    let (app, mut state) = directory_app().await;
    metadata(&app, Method::GET, "/api/v2/radio/directory?q=River").await;
    drop(app);
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    for (inspect, status, code) in [
        (
            (|_| Err(ErrorKind::WouldBlock.into())) as Inspect,
            StatusCode::SERVICE_UNAVAILABLE,
            "RADIO_RELAY_BUSY",
        ),
        (
            |_| Err(ErrorKind::TimedOut.into()),
            StatusCode::GATEWAY_TIMEOUT,
            "RADIO_STREAM_TIMEOUT",
        ),
        (
            |_| Err(ErrorKind::InvalidData.into()),
            StatusCode::BAD_GATEWAY,
            "RADIO_STREAM_UNAVAILABLE",
        ),
    ] {
        radio.test_inspect = Some(inspect);
        let error = radio
            .queue_track(ID, &RendererInfo::default(), AudioQuality::Original)
            .await
            .unwrap_err();
        assert_eq!(
            (error.status, error.code.as_str(), error.retryable),
            (status, code, true)
        );
    }
}

#[tokio::test]
async fn directory_queue_reuses_the_inspected_source_and_records_only_a_confirmed_start() {
    let (app, state) = directory_app().await;
    let rows = metadata(
        &app,
        Method::GET,
        "/api/v2/radio/stations?q=River&includeDirectory=true",
    )
    .await;
    let (zone, token, stream_id, ack) =
        register_ack_player_stream(&app, &state.players, "Radio", "directory").await;
    let response = send_owner(
        &app,
        Method::PUT,
        &format!("/api/v2/zones/{zone}/queue"),
        &json!({"source":{"type":"radio","stationId":ID}}).to_string(),
        &token,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = state.manager.zone_snapshot(&zone).unwrap();
    let track = snapshot.current_track.unwrap();
    assert_eq!(track.id, format!("radio:{ID}"));
    assert_eq!(track.mime, "audio/aac");
    let target = format!(
        "/media/radio/{ID}?mime=audio/aac&trace={}",
        snapshot.radio_stream_trace.unwrap()
    );
    let head = media_request(&app, Method::HEAD, &target).await;
    assert_live_headers(&head, "audio/aac");
    assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());
    let get = media_request(&app, Method::GET, &target).await;
    assert_live_headers(&get, "audio/aac");
    assert_eq!(to_bytes(get.into_body(), 16).await.unwrap(), "live");
    let library = "/api/v2/radio/library";
    assert_eq!(
        metadata(&app, Method::GET, library).await["recent"],
        json!([])
    );
    state
        .players
        .get(&zone, &token)
        .unwrap()
        .report_state(crate::player::StateReport {
            stream_id,
            state: "PLAYING".into(),
            track_uri: target,
            ..Default::default()
        });
    let updated = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let saved = metadata(&app, Method::GET, library).await;
            if saved["recent"] != json!([]) {
                break saved;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        updated,
        json!({"recent":[ID],"favorites":[],"stations":rows["stations"]})
    );
    ack.abort();
}
