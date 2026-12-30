use super::*;
use axum::{Json, Router, routing::get};
use std::sync::atomic::AtomicUsize;
use tokio::sync::Notify;

const PATH: &str = "/album/get";
async fn album(c: &Client) -> Result<usize> {
    c.get_cached_json(PATH, &[("album_id", "private")], ALBUM_CACHE_TTL)
        .await
}

#[tokio::test]
async fn cancelled_leader_warm_restart_and_stale_refresh() {
    let hits = Arc::new(AtomicUsize::new(0));
    let start = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new().route(
        PATH,
        get({
            let (hits, start, release) = (hits.clone(), start.clone(), release.clone());
            move || async move {
                let n = hits.fetch_add(1, Ordering::SeqCst) + 1;
                start.notify_one();
                if n == 1 || n == 2 {
                    release.notified().await;
                }
                Json(n)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(AtomicI64::new(1000));
    let open = || {
        let clock = clock.clone();
        let cache = Cache::open(
            dir.path().join("cache.db").to_str().unwrap(),
            CacheOptions {
                now_fn: Some(Arc::new(move || clock.load(Ordering::SeqCst))),
                ..Default::default()
            },
        )
        .unwrap();
        let c = Client::new(Config {
            base_url: base_url.clone(),
            app_id: "100".into(),
            auth_token: "token".into(),
            cache: Some(cache),
            ..Default::default()
        });
        let catalog =
            Catalog::open(dir.path().join("library.db").to_str().unwrap(), vec![]).unwrap();
        c.reconcile_library_session(&catalog, "token").unwrap();
        c
    };
    let c = open();
    let spawn = || {
        let c = c.clone();
        tokio::spawn(async move { album(&c).await.unwrap() })
    };
    let leader = spawn();
    start.notified().await;
    let others = [spawn(), spawn(), spawn()];
    tokio::task::yield_now().await;
    leader.abort();
    release.notify_one();
    for waiter in others {
        assert_eq!(waiter.await.unwrap(), 1);
    }
    drop(c);
    let c = open();
    assert_eq!(album(&c).await.unwrap(), 1);
    clock.fetch_add(ALBUM_CACHE_TTL.as_millis() as i64, Ordering::SeqCst);
    for _ in 0..4 {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), album(&c))
                .await
                .unwrap()
                .unwrap(),
            1
        );
    }
    start.notified().await;
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while album(&c).await.unwrap() != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    clock.fetch_add(30 * 86400000, Ordering::SeqCst);
    assert_eq!(album(&c).await.unwrap(), 3);
    srv.abort();
}

#[tokio::test]
async fn malformed_response_backs_off_only_its_key_and_never_extends_hard_expiry() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let app = Router::new().route(
        PATH,
        get(move || async move {
            match counted.fetch_add(1, Ordering::SeqCst) {
                0 | 3 => "7",
                _ => "not JSON",
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let clock = Arc::new(AtomicI64::new(1000));
    let now = clock.clone();
    let cache = Cache::open(
        ":memory:",
        CacheOptions {
            now_fn: Some(Arc::new(move || now.load(Ordering::Relaxed))),
            ..Default::default()
        },
    )
    .unwrap();
    let c = Client::new(Config {
        base_url,
        app_id: "100".into(),
        auth_token: "tok".into(),
        cache: Some(cache),
        ..Default::default()
    });
    assert_eq!(album(&c).await.unwrap(), 7);
    clock.fetch_add(ALBUM_CACHE_TTL.as_millis() as i64, Ordering::Relaxed);
    assert_eq!(album(&c).await.unwrap(), 7);
    tokio::time::timeout(Duration::from_secs(2), async {
        while hits.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let fresh = || {
        c.get_fresh_json_valid::<usize, _>(
            PATH,
            &[("album_id", "private")],
            ALBUM_CACHE_TTL,
            |_| true,
        )
    };
    assert!(fresh().await.is_err());
    assert!(fresh().await.is_err());
    // Browsing may serve a stale response; background builders must not
    // freeze that response into a new daily edition.
    assert!(metadata::prewarm(album(&c)).await.is_err());
    assert_eq!(album(&c).await.unwrap(), 7);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    clock.store(1000 + 30 * 86400000, Ordering::Relaxed);
    assert!(album(&c).await.is_err());
    assert!(album(&c).await.is_err());
    assert_eq!(
        c.get_cached_json::<usize>(PATH, &[("album_id", "other")], ALBUM_CACHE_TTL)
            .await
            .unwrap(),
        7
    );
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    let stats = c.metadata_cache_stats().to_string();
    assert!(!stats.contains("private") && !stats.contains("tok"));
    srv.abort();
}

#[tokio::test]
async fn rejection_of_an_authenticated_write_blocks_previously_cached_reads() {
    let app = Router::new().route(PATH, get(|| async { Json(1) })).route(
        "/favorite/create",
        axum::routing::post(|| async { axum::http::StatusCode::UNAUTHORIZED }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = Client::new(Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        app_id: "100".into(),
        auth_token: "token".into(),
        ..Default::default()
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert_eq!(album(&client).await.unwrap(), 1);
    assert!(matches!(
        client.add_favorite("album", "a").await,
        Err(QobuzError::Unauthenticated)
    ));
    assert!(matches!(
        album(&client).await,
        Err(QobuzError::Unauthenticated)
    ));
    server.abort();
}

#[tokio::test]
async fn denials_survive_restart_and_epoch_rotation_allows_reauthentication() {
    use axum::http::StatusCode;
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let app = Router::new().route(
        PATH,
        get(move || async move {
            let n = count.fetch_add(1, Ordering::SeqCst);
            let status = match n {
                1 => StatusCode::FORBIDDEN,
                3 => StatusCode::UNAUTHORIZED,
                _ => StatusCode::OK,
            };
            (status, Json(n))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(dir.path().join("library.db").to_str().unwrap(), vec![]).unwrap();
    let clock = Arc::new(AtomicI64::new(1000));
    let open = |token: &str| {
        let now = clock.clone();
        let cache = Cache::open(
            dir.path().join("cache.db").to_str().unwrap(),
            CacheOptions {
                now_fn: Some(Arc::new(move || now.load(Ordering::Relaxed))),
                ..Default::default()
            },
        )
        .unwrap();
        let c = Client::new(Config {
            base_url: base_url.clone(),
            auth_token: token.into(),
            app_id: "100".into(),
            cache: Some(cache),
            ..Default::default()
        });
        c.reconcile_library_session(&catalog, token).unwrap();
        c
    };
    for expected in [0, 2] {
        let c = open("first");
        assert_eq!(album(&c).await.unwrap(), expected);
        clock.fetch_add(ALBUM_CACHE_TTL.as_millis() as i64, Ordering::Relaxed);
        assert!(
            c.get_fresh_json_valid::<usize, _>(
                PATH,
                &[("album_id", "private")],
                ALBUM_CACHE_TTL,
                |_| true
            )
            .await
            .is_err()
        );
        assert!(!c.has_cached_json(PATH, &[("album_id", "private")]));
        if expected == 2 {
            assert!(!c.status().authenticated);
            assert!(!c.is_connected());
            assert!(c.require_auth().is_err());
            // Even evicting the entire value cache must not unblock this epoch.
            c.kv.as_ref().unwrap().clear().unwrap();
        }
    }
    assert!(matches!(
        album(&open("first")).await,
        Err(QobuzError::Unauthenticated)
    ));
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    assert_eq!(album(&open("other")).await.unwrap(), 4);
    srv.abort();
}

#[tokio::test]
async fn cooldown_rechecked_after_semaphore_wait_and_saturated_prewarm_is_dropped() {
    let c = Client::new(Config {
        base_url: "http://127.0.0.1:0".into(),
        app_id: "100".into(),
        auth_token: "token".into(),
        ..Default::default()
    });
    let slots = c
        .req_sem
        .acquire_many(MAX_CONCURRENT_REQUESTS as u32)
        .await
        .unwrap();
    assert!(matches!(
        metadata::prewarm(album(&c)).await,
        Err(QobuzError::RateLimited)
    ));
    let mut queued = Box::pin(c.dispatch_permit());
    assert!(futures_util::poll!(&mut queued).is_pending());
    c.note_rate_limit("601");
    drop(slots);
    assert!(matches!(queued.await, Err(QobuzError::RateLimited)));
    let stats = c.metadata_cache_stats();
    assert_eq!(stats["operations"]["album"]["prewarm"], 1);
    assert_eq!(stats["operations"]["album"]["upstreamAttempts"], 0);
}

#[tokio::test]
async fn incomplete_list_is_not_a_confirmed_empty_list() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route("/genre/list", get(|| async { Json(serde_json::json!({})) }));
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let c = Client::new(Config {
        base_url,
        auth_token: "token".into(),
        app_id: "100".into(),
        ..Default::default()
    });
    assert!(c.genres().await.is_err());
    assert!(!c.has_cached_json("/genre/list", &[]));
    srv.abort();
}

#[tokio::test]
async fn shutdown_releases_waiters_without_publishing() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let started = Arc::new(Notify::new());
    let start = started.clone();
    let app = Router::new().route(
        PATH,
        get(move || async move {
            start.notify_one();
            std::future::pending::<Json<usize>>().await
        }),
    );
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let c = Client::new(Config {
        base_url,
        auth_token: "token".into(),
        app_id: "100".into(),
        ..Default::default()
    });
    let read = album(&c);
    tokio::pin!(read);
    assert!(futures_util::poll!(&mut read).is_pending());
    started.notified().await;
    c.close();
    let result = tokio::time::timeout(Duration::from_secs(1), read)
        .await
        .unwrap();
    assert!(matches!(result, Err(QobuzError::Unauthenticated)));
    assert!(
        c.kv.as_ref()
            .unwrap()
            .keys("metadata:*")
            .unwrap()
            .is_empty()
    );
    srv.abort();
}
