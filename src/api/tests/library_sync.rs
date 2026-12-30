use super::*;
use axum::extract::Query;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::Notify;

const SYNC: &str = "/api/v2/library/sync?provider=qobuz&wait=true";
const ALL: &str = "/api/v2/library/sync?wait=true";

#[derive(Default)]
struct Provider {
    favorites: AtomicUsize,
    playlists: AtomicUsize,
    fail: AtomicBool,
    pause: AtomicBool,
    removed: AtomicBool,
    started: Notify,
    playlist_pass: Notify,
    resume: Notify,
}

async fn fixture() -> (
    Router,
    Arc<AppState>,
    Arc<Provider>,
    tokio::task::JoinHandle<()>,
) {
    let provider = Arc::new(Provider::default());
    let remove = provider.clone();
    let favorites = provider.clone();
    let playlists = provider.clone();
    let mock = Router::new()
        .route("/user/login", post(|| async { Json(json!({"user": {}})) }))
        .route(
            "/favorite/delete",
            post(move || async move {
                remove.removed.store(true, Ordering::SeqCst);
                Json(json!({}))
            }),
        )
        .route(
            "/favorite/getUserFavorites",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let p = favorites.clone();
                async move {
                    p.favorites.fetch_add(1, Ordering::SeqCst);
                    if p.fail.load(Ordering::SeqCst) {
                        return Json(json!({}));
                    }
                    if q["type"] == "albums" {
                        return Json(json!({"albums":{"total":0,"items":[]}}));
                    }
                    if p.removed.load(Ordering::SeqCst) {
                        return Json(json!({"tracks":{"total":0,"items":[]}}));
                    }
                    if p.pause.swap(false, Ordering::SeqCst) {
                        p.started.notify_one();
                        p.resume.notified().await;
                        if p.fail.load(Ordering::SeqCst) {
                            return Json(json!({}));
                        }
                    }
                    Json(json!({"tracks":{"total":1,"items":[{"id":900,"title":"Song"}]}}))
                }
            }),
        )
        .route(
            "/playlist/getUserPlaylists",
            get(move || async move {
                if playlists.playlists.fetch_add(1, Ordering::SeqCst) % 2 == 1 {
                    playlists.playlist_pass.notify_one();
                }
                Json(json!({"playlists":{"total":0,"items":[]}}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        app_id: "app".into(),
        app_secret: "secret".into(),
        auth_token: "first".into(),
        ..Default::default()
    });
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let cat = Catalog::new_in_memory(vec![]);
    cat.register_remote_source(qb.as_remote_source());
    let mgr = QueueManager::new(cat.clone(), Some(qb.clone()), 4320, StreamMode::Relay);
    let state = AppState::new(cat, Some(qb), mgr, None, String::new());
    (build_router(state.clone()), state, provider, server)
}

#[tokio::test]
async fn startup_restores_a_reset_mirror_without_a_client_request() {
    let (_, st, p, server) = fixture().await;
    let qb = st.qobuz.as_ref().unwrap();
    // The upgrade reconciles an unscoped account. A subsequent v0.20.0
    // restart already recognizes the session but still has no mirror.
    qb.reconcile_library_session(&st.catalog, "first").unwrap();
    let epoch = qb.cache_epoch();
    qb.reconcile_library_session(&st.catalog, "first").unwrap();
    assert_eq!(epoch, qb.cache_epoch());
    let runner = st.start_jobs();
    tokio::time::timeout(Duration::from_secs(3), p.playlist_pass.notified())
        .await
        .expect("startup did not fetch favorites and playlists");
    assert!(st.catalog.track("qobuz:900").unwrap().saved_individually);
    assert_eq!(p.favorites.load(Ordering::SeqCst), 2);
    st.shutdown.cancel();
    runner.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn startup_skips_a_successful_empty_library_and_a_disconnected_account() {
    let (app, st, p, server) = fixture().await;
    p.removed.store(true, Ordering::SeqCst);
    assert_eq!(
        send(&app, Method::POST, SYNC, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(st.catalog.status().remote_tracks, 0);
    handlers_library::register_qobuz_recovery(&st);
    assert!(st.jobs.task_names().is_empty());

    let qb = st.qobuz.as_ref().unwrap();
    qb.logout();
    qb.reconcile_library_session(&st.catalog, "first").unwrap();
    handlers_library::register_qobuz_recovery(&st);
    assert!(st.jobs.task_names().is_empty());
    server.abort();
}

#[tokio::test]
async fn startup_recovers_a_failed_sync_and_shares_the_retry_with_manual_sync() {
    let (app, st, p, server) = fixture().await;
    p.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        send(&app, Method::POST, SYNC, "").await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    p.fail.store(false, Ordering::SeqCst);
    p.pause.store(true, Ordering::SeqCst);
    let runner = st.start_jobs();
    tokio::time::timeout(Duration::from_secs(3), p.started.notified())
        .await
        .unwrap();
    let (response, ()) = tokio::join!(
        biased;
        send(&app, Method::POST, SYNC, ""),
        async { p.resume.notify_one(); },
    );
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(p.favorites.load(Ordering::SeqCst), 3);
    assert_eq!(p.playlists.load(Ordering::SeqCst), 2);
    st.shutdown.cancel();
    runner.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn concurrent_library_syncs_share_one_pass_but_a_later_sync_fetches_again() {
    let (app, state, provider, server) = fixture().await;
    let (a, b) = tokio::join!(
        send(&app, Method::POST, ALL, ""),
        send(&app, Method::POST, SYNC, "")
    );
    assert_eq!((a.status(), b.status()), (StatusCode::OK, StatusCode::OK));
    assert!(!state.catalog.status().scanning);
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 2); // albums + tracks
    assert_eq!(provider.playlists.load(Ordering::SeqCst), 2); // owned + all
    assert_eq!(
        send(&app, Method::POST, SYNC, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 4);
    assert_eq!(provider.playlists.load(Ordering::SeqCst), 4);
    server.abort();
}

#[tokio::test]
async fn cancelling_the_first_request_does_not_cancel_publication() {
    let (app, state, provider, server) = fixture().await;
    provider.pause.store(true, Ordering::SeqCst);
    let first_app = app.clone();
    let first = tokio::spawn(async move { send(&first_app, Method::POST, SYNC, "").await });
    tokio::time::timeout(Duration::from_secs(5), provider.started.notified())
        .await
        .unwrap();
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    // Poll the waiter before allowing the provider to complete.
    let (response, ()) = tokio::join!(
        biased;
        send(&app, Method::POST, SYNC, ""),
        async { provider.resume.notify_one(); },
    );
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state.catalog.track("qobuz:900").unwrap().saved_individually);
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 2);
    assert_eq!(provider.playlists.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn failed_sync_is_shared_but_not_cached() {
    let (app, _, provider, server) = fixture().await;
    provider.fail.store(true, Ordering::SeqCst);
    let (a, b) = tokio::join!(
        send(&app, Method::POST, SYNC, ""),
        send(&app, Method::POST, SYNC, "")
    );
    assert_eq!(a.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(b.status(), a.status());
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 1);
    assert_eq!(provider.playlists.load(Ordering::SeqCst), 0);
    provider.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        send(&app, Method::POST, SYNC, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 3);
    server.abort();
}

async fn finish_obsolete_sync(fail: bool) -> Response {
    let (app, state, provider, server) = fixture().await;
    assert_eq!(
        send(&app, Method::POST, SYNC, "").await.status(),
        StatusCode::OK
    );
    provider.pause.store(true, Ordering::SeqCst);
    let old_app = app.clone();
    let old = tokio::spawn(async move { send(&old_app, Method::POST, SYNC, "").await });
    tokio::time::timeout(Duration::from_secs(5), provider.started.notified())
        .await
        .unwrap();
    let deleted = send(
        &app,
        Method::DELETE,
        "/api/v2/library/remote/tracks/900",
        "",
    )
    .await;
    assert_eq!(deleted.status(), StatusCode::OK);
    let fresh = tokio::time::timeout(Duration::from_secs(5), send(&app, Method::POST, SYNC, ""))
        .await
        .unwrap();
    assert_eq!(fresh.status(), StatusCode::OK);
    provider.fail.store(fail, Ordering::SeqCst);
    provider.resume.notify_one();
    let old = old.await.unwrap();
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 6);
    assert!(state.catalog.status().providers[0].last_error.is_empty());
    server.abort();
    assert!(
        !state
            .catalog
            .track("qobuz:900")
            .is_some_and(|t| t.saved_individually)
    );
    old
}

#[tokio::test]
async fn obsolete_sync_reports_fetch_failure_without_overwriting_a_newer_success() {
    let old = finish_obsolete_sync(true).await;
    assert_eq!(old.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json_body(old).await["error"]["code"], "LIBRARY_ERROR");
}

#[tokio::test]
async fn post_write_sync_does_not_join_an_older_snapshot_or_resurrect_a_favorite() {
    let old = finish_obsolete_sync(false).await;
    assert_eq!(old.status(), StatusCode::CONFLICT);
    let error = json_body(old).await;
    assert_eq!(error["error"]["code"], "SYNC_SUPERSEDED");
    assert_eq!(error["error"]["retryable"], true);
}

#[tokio::test]
async fn manual_sync_joins_current_login_but_not_the_previous_account() {
    let (app, state, provider, server) = fixture().await;
    provider.pause.store(true, Ordering::SeqCst);
    let old_app = app.clone();
    let old = tokio::spawn(async move { send(&old_app, Method::POST, SYNC, "").await });
    tokio::time::timeout(Duration::from_secs(5), provider.started.notified())
        .await
        .unwrap();
    let login = send(
        &app,
        Method::POST,
        "/api/v2/qobuz/login",
        r#"{"authToken":"second"}"#,
    )
    .await;
    assert_eq!(login.status(), StatusCode::OK);
    let fresh = tokio::time::timeout(Duration::from_secs(5), send(&app, Method::POST, SYNC, ""))
        .await
        .unwrap();
    assert_eq!(fresh.status(), StatusCode::OK);
    provider.resume.notify_one();
    assert_eq!(old.await.unwrap().status(), StatusCode::UNAUTHORIZED);
    assert!(!state.catalog.status().scanning);
    assert_eq!(provider.favorites.load(Ordering::SeqCst), 4);
    assert_eq!(provider.playlists.load(Ordering::SeqCst), 2);
    server.abort();
}
