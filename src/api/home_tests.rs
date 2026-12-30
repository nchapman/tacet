use super::*;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

fn home_state(qb: Option<Arc<QobuzClient>>) -> Arc<AppState> {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(cat.clone(), qb.clone(), 4320, StreamMode::Relay);
    let state = AppState::new(cat.clone(), qb.clone(), mgr, None, String::new());
    state.set_cache(Cache::open("", Default::default()).unwrap());
    state.set_recommend(RecommendService::new(
        cat,
        qb,
        Default::default(),
        state.shutdown.clone(),
    ));
    crate::home_warmup::register_home_shelves(&state);
    state
}

async fn read(app: &Router, path: &str) -> Value {
    let response = send(app, Method::GET, path, "").await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    json_body(response).await
}

#[tokio::test]
async fn jobs_are_host_only_and_do_not_disclose_input_scopes() {
    let st = home_state(None);
    let app = build_router(st);
    let path = "/api/v2/diagnostics/jobs";
    assert_eq!(
        send(&app, Method::GET, path, "").await.status(),
        StatusCode::FORBIDDEN
    );
    let forwarded = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("x-forwarded-for", "203.0.113.7")
                .extension(loopback_info())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forwarded.status(), StatusCode::FORBIDDEN);
    let local = send_loopback(&app, Method::GET, path, "").await;
    assert_eq!(local.status(), StatusCode::OK);
    assert_eq!(local.headers()[header::CACHE_CONTROL], "no-store");
    let result = json_body(local).await;
    let ids: Vec<_> = result["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| {
            assert!(job.get("scope").is_none());
            job["id"].as_str().unwrap()
        })
        .collect();
    assert_eq!(
        ids,
        [
            "home.daily-picks",
            "home.mixes",
            "home.new-releases",
            "home.popular"
        ]
    );
}

#[tokio::test]
async fn loading_allows_local_rediscovery_without_recording_a_selection() {
    let st = home_state(None);
    seed_test_catalog(&st.catalog);
    let app = build_router(st.clone());
    let provisional = read(&app, "/api/v2/daily-picks?limit=1").await;
    assert_eq!(provisional["items"].as_array().unwrap().len(), 1);
    assert!(st.catalog.recent_picked_album_ids(0).is_empty());
    st.recommend().unwrap().set_config(false, None);
    assert_eq!(read(&app, "/api/v2/daily-picks").await["items"], json!([]));
}

#[tokio::test]
async fn rejection_fences_visible_shelves_without_a_new_publication() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        app_id: "app".into(),
        auth_token: "token".into(),
        ..Default::default()
    });
    let provider = Router::new().fallback(|| async { StatusCode::UNAUTHORIZED });
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let state = home_state(Some(qb.clone()));
    let mut events = state.manager.subscribe();
    let app = build_router(state);
    let first = read(&app, "/api/v2/home").await;
    let generation = qb.auth_gen();
    assert!(
        crate::qobuz::client::prewarm(qb.discover_shelf("new-releases", &[], 100, 0))
            .await
            .is_err()
    );
    assert_eq!(generation, qb.auth_gen());
    assert!(!qb.is_connected());
    assert_eq!(events.try_recv().unwrap().event_type, "qobuz.status");
    let event = events.try_recv().unwrap();
    assert_eq!(event.event_type, "home.updated");
    let next = read(&app, "/api/v2/home").await;
    assert_ne!(first["homeScope"], next["homeScope"]);
    assert!(!next["sections"].to_string().contains("releases"));
    server.abort();
}

#[tokio::test]
async fn startup_publishes_both_release_editions_without_visits_or_refetches() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let provider = Router::new().fallback(move |uri: axum::http::Uri| async move {
        Json(match uri.path() {
            "/discover/newReleases" => {
                counter.fetch_add(1, Ordering::SeqCst);
                json!({"items":[], "has_more":false})
            }
            "/album/getFeatured" => {
                counter.fetch_add(1, Ordering::SeqCst);
                json!({"albums":{"items":[],"total":0}})
            }
            _ => json!({"albums":{"items":[]}}),
        })
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        app_id: "app".into(),
        auth_token: "token".into(),
        ..Default::default()
    });
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let st = home_state(Some(qb));
    let album = Album {
        id: "local:a".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        artist: "Artist A".into(),
        title: "Album A".into(),
        available: true,
        ..Default::default()
    };
    st.catalog
        .store()
        .upsert_album_with_tracks(&album, &[])
        .unwrap();
    let rec = st.recommend().unwrap();
    let _dir = rec.install_fixture_engine();
    assert!(rec.taste_profile().is_some());
    let mut events = st.manager.subscribe();
    let runner = crate::warmup::spawn(st.jobs.clone(), st.shutdown.clone());
    let mut pending = std::collections::HashSet::from(["new-releases", "popular"]);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !pending.is_empty() {
            let event = events.recv().await.unwrap();
            if event.event_type == "home.updated" {
                pending.remove(event.data["sections"][0].as_str().unwrap());
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing {pending:?}: {}", st.jobs.diagnostics()));
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let app = build_router(st.clone());
    let manifest = read(&app, "/api/v2/home").await;
    for path in [
        "daily-picks",
        "mixes",
        "releases/for-you",
        "releases/popular",
    ] {
        let row = read(&app, &format!("/api/v2/{path}")).await;
        for key in ["homeScope", "homeDate", "homeExpiresAt"] {
            assert_eq!(row[key], manifest[key]);
        }
        if path.starts_with("releases/") {
            assert!(!row["updatedAt"].as_str().unwrap().is_empty());
            let larger = read(&app, &format!("/api/v2/{path}?limit=50")).await;
            assert_eq!(larger["updatedAt"], row["updatedAt"]);
        }
    }
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    rec.set_config(false, None);
    let disabled = read(&app, "/api/v2/home").await;
    assert_ne!(manifest["homeScope"], disabled["homeScope"]);
    assert_eq!(disabled["sections"].as_array().unwrap().len(), 2);
    assert_eq!(
        read(&app, "/api/v2/releases/popular").await["updatedAt"],
        ""
    );
    st.shutdown.cancel();
    runner.await.unwrap();
    server.abort();
}
