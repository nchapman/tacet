use super::*;

async fn library_json(app: &Router, method: Method, uri: &str) -> serde_json::Value {
    let response = media_request(app, method, uri).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap()
}

#[tokio::test]
async fn radio_library_validates_new_favorites_but_works_offline_and_rejects_csrf() {
    use serde_json::json;
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = Router::new().route(
        "/catalog.json",
        get({
            let hits = Arc::clone(&hits);
            move || async move {
                if hits.fetch_add(1, Ordering::Relaxed) == 0 {
                    Ok(FIXTURE)
                } else {
                    Err(StatusCode::SERVICE_UNAVAILABLE)
                }
            }
        }),
    );
    let (app, state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    let library = "/api/v2/radio/library";
    let favorite = "/api/v2/radio/favorites/test-fm";
    let empty = json!({"favorites":[],"recent":[]});
    let saved = json!({"favorites":["test-fm"],"recent":[]});
    assert_eq!(library_json(&app, Method::GET, library).await, empty);
    for method in [Method::PUT, Method::DELETE] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(favorite)
                    .header(header::ORIGIN, "https://other.example.com")
                    .header(header::HOST, "tacet.local")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(hits.load(Ordering::Relaxed), 0);
    assert_eq!(
        media_request(&app, Method::PUT, "/api/v2/radio/favorites/missing")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let mut events = state.manager.subscribe();
    let warmed = library_json(&app, Method::PUT, favorite).await;
    let event = events.try_recv().unwrap();
    assert_eq!(event.event_type, "radio.library.updated");
    assert_eq!(event.data, json!({}));
    assert_eq!(warmed["favorites"], saved["favorites"]);
    assert_eq!(warmed["stations"][0]["name"], "Test FM");
    assert_eq!(library_json(&app, Method::GET, library).await, warmed);
    assert_eq!(hits.load(Ordering::Relaxed), 1);
    *state.radio_catalog.cache.lock().await = None;
    assert_eq!(library_json(&app, Method::PUT, favorite).await, saved);
    assert_eq!(
        media_request(&app, Method::PUT, "/api/v2/radio/favorites/missing")
            .await
            .status(),
        StatusCode::BAD_GATEWAY
    );
    for _ in 0..2 {
        assert_eq!(library_json(&app, Method::DELETE, favorite).await, empty);
    }
    assert_eq!(hits.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn radio_library_ignores_media_fetches_and_probes() {
    let app = media_app(
        mixed_stream_fixture().to_string(),
        true,
        Box::new(|_, _, _| Box::pin(async { Ok(Body::from("AAC")) })),
    )
    .await;
    for method in [Method::HEAD, Method::GET] {
        let response = media_request(
            &app,
            method,
            "/media/radio/test-fm?mime=audio%2Faac&trace=a1234567-1234-1234-1234-123456789012",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(
        library_json(&app, Method::GET, "/api/v2/radio/library").await["recent"],
        serde_json::json!([])
    );
}

#[tokio::test]
async fn radio_library_follows_confirmed_player_and_catalog_rename() {
    use serde_json::json;
    let mut fixture = mixed_stream_fixture();
    fixture["stations"][0]["radiobrowser"] = json!([{"stationuuid":"stable"}]);
    let body = fixture.to_string();
    let upstream = Router::new().route("/catalog.json", get(move || async { body }));
    let (app, state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    let (zone, token, stream_id, ack) = crate::api::tests::register_ack_player_stream(
        &app,
        &state.players,
        "Radio",
        "radio-library",
    )
    .await;
    let response = crate::api::tests::send_owner(
        &app,
        Method::PUT,
        &format!("/api/v2/zones/{zone}/queue"),
        r#"{"source":{"type":"radio","stationId":"test-fm"}}"#,
        &token,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = state.manager.zone_snapshot(&zone).unwrap();
    let trace = snapshot.radio_stream_trace.unwrap();
    let mime = snapshot.current_track.unwrap().mime;
    state
        .players
        .get(&zone, &token)
        .unwrap()
        .report_state(crate::player::StateReport {
            stream_id,
            state: "PLAYING".into(),
            track_uri: format!("/media/radio/test-fm?mime={mime}&trace={trace}"),
            ..Default::default()
        });
    let library = "/api/v2/radio/library";
    tokio::time::timeout(Duration::from_secs(2), async {
        while library_json(&app, Method::GET, library).await["recent"] != json!(["test-fm"]) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let saved = library_json(&app, Method::PUT, "/api/v2/radio/favorites/test-fm").await;
    assert_eq!(saved["favorites"], json!(["test-fm"]));
    assert_eq!(saved["recent"], saved["favorites"]);
    assert_eq!(saved["stations"].as_array().unwrap().len(), 1);
    fixture["stations"][0]["radiobrowser"] =
        json!([{"stationuuid":"other"}, {"stationuuid":"stable"}]);
    fixture["stations"][0]["id"] = "new-id".into();
    fixture["stations"][0]["name"] = "New Name".into();
    *state.radio_catalog.cache.lock().await = Some(CachedCatalog {
        result: Ok(Arc::new(index::Index::build(fixture))),
        expires_at: Instant::now() + CATALOG_TTL,
    });
    let updated = library_json(&app, Method::GET, library).await;
    assert_eq!(updated["favorites"], json!(["new-id"]));
    assert_eq!(updated["recent"], updated["favorites"]);
    assert_eq!(updated["stations"][0]["name"], "New Name");
    ack.abort();
}
