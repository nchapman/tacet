use super::*;
use axum::extract::Query;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

const RECENT: &str = "/api/v2/library/recently-played";
const HISTORY: &str = "/api/v2/library/history";

#[tokio::test]
async fn legacy_history_art_is_repaired_by_album_id_without_blocking_or_trusting_old_urls() {
    let calls = Arc::new(AtomicUsize::new(0));
    let resume = Arc::new(Notify::new());
    let counter = calls.clone();
    let gate = resume.clone();
    let provider = Router::new().route(
        "/album/get",
        get(move |Query(q): Query<HashMap<String, String>>| {
            counter.fetch_add(1, Ordering::SeqCst);
            let gate = gate.clone();
            async move {
                assert_eq!(q["album_id"], "abc123");
                gate.notified().await;
                Json(json!({"id":"abc123", "title":"Jazz Samba",
                "image":{"large":"https://static.qobuz.com/trusted.jpg"},
                "tracks":{"items":[{"id":5,"title":"Intro"}]}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        app_id: "app".into(),
        auth_token: "first".into(),
        ..Default::default()
    });
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(cat.clone(), Some(qb.clone()), 4320, StreamMode::Relay);
    let st = AppState::new(cat.clone(), Some(qb), mgr.clone(), None, String::new());
    let tmp = tempfile::tempdir().unwrap();
    st.media.set_art_cache_dir(tmp.path().join("art"));
    let app = build_router(st.clone());
    for id in [5, 6] {
        cat.record_play(&Track {
            id: format!("qobuz:{id}"),
            album_id: "qobuz:abc123".into(),
            provider: "qobuz".into(),
            artwork_url: "https://static.qobuz.com/forged.jpg".into(),
            ..Default::default()
        });
    }
    let mut events = mgr.subscribe();
    for path in [RECENT, HISTORY] {
        let body = tokio::time::timeout(Duration::from_secs(2), send(&app, Method::GET, path, ""))
            .await
            .unwrap();
        let rows = json_body(body).await;
        assert_eq!(rows["items"][0]["artworkUrl"], "");
    }
    resume.notify_one();
    let event = tokio::time::timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("missing history artwork repair")
        .unwrap();
    assert_eq!(event.event_type, "history.updated");
    let rows = cat.play_history(10, 0, None, None).unwrap().0;
    assert_eq!(rows.len(), 2);
    let stable = &rows[0].artwork_url;
    assert!(stable.starts_with("/media/art/qobuz/"));
    assert!(!stable.contains('?'));
    assert_eq!(rows[1].artwork_url, *stable);
    let trusted = st
        .media
        .register_qobuz_art("https://static.qobuz.com/trusted.jpg")
        .unwrap();
    assert_eq!(mgr.project_artwork(stable), trusted);
    for path in [RECENT, HISTORY] {
        let rows = json_body(send(&app, Method::GET, path, "").await).await;
        assert_eq!(rows["items"][0]["artworkUrl"], mgr.project_artwork(stable));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(cat.status().albums, 0);
    server.abort();
}
