use super::*;
use crate::cache::{Cache, CacheOptions, Ttl};

const COLLECTIONS: &str = r#"{"schema_version":1,"collections":[{"id":"jazz","name":"Jazz","description":"Jazz picks","station_ids":["test-fm"]}]}"#;

#[test]
fn embedded_metadata_matches_the_published_20261216_0_assets() {
    use flate2::read::GzDecoder;
    use sha2::{Digest, Sha256};
    use std::io::Read;
    for (gzip, expected) in [
        (
            include_bytes!("../baked/catalog.json.gz").as_slice(),
            "322c93ae9ddcdeb2bd45163eda603fc6fa6ae5beb6671339bdedec5e4facdf6d",
        ),
        (
            include_bytes!("../baked/collections.json.gz").as_slice(),
            "c81d81ed157a2d36a7f714137616561df87f67b05c0c0ab20f9918460795b599",
        ),
    ] {
        let mut bytes = Vec::new();
        GzDecoder::new(gzip)
            .take(MAX_CATALOG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(hex::encode(Sha256::digest(bytes)), expected);
    }
}

async fn seeded(upstream: Router, store: &Arc<Cache>) -> Arc<AppState> {
    let (_, mut state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    Arc::get_mut(&mut state)
        .unwrap()
        .radio_catalog
        .test_skip_baked = false;
    state.set_cache(Arc::clone(store));
    state
}

async fn finish_refresh(radio: &RadioCatalog) {
    let _done = tokio::time::timeout(Duration::from_secs(5), radio.refreshing.lock())
        .await
        .expect("refresh stalled");
}

#[tokio::test]
async fn failed_refresh_keeps_the_last_good_index_and_checks_only_once_a_day() {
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
    let (_, state) = mock_app_with_state(upstream, listener().await, FETCH_TIMEOUT).await;
    let radio = &state.radio_catalog;
    let before = radio.load().await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(23 * 3600)).await;
    radio.load().await.unwrap();
    assert!(radio.refreshing.try_lock().is_ok());
    tokio::time::advance(Duration::from_secs(3601)).await;
    tokio::time::resume();
    for result in join_all((0..8).map(|_| radio.load())).await {
        assert!(Arc::ptr_eq(&before, &result.unwrap()));
    }
    finish_refresh(radio).await;
    assert!(Arc::ptr_eq(&before, &radio.load().await.unwrap()));
    finish_refresh(radio).await;
    assert_eq!(hits.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn first_launch_serves_baked_stations_and_collections_without_github() {
    let store = Cache::open(":memory:", CacheOptions::default()).unwrap();
    store
        .set(super::super::refresh::CACHE_KEY, b"broken", Ttl::Never)
        .unwrap();
    let state = seeded(Router::new(), &store).await;
    let radio = &state.radio_catalog;
    let index = radio.load().await.unwrap();
    assert_eq!(index.records.len(), 4058);
    assert_eq!(index.collections.len(), 22);
    let station = radio.resolve_station("cbc-music-atlantic").await.unwrap();
    assert!(station.track.artwork_url.is_empty());
    assert!(!station.candidates.is_empty());
    finish_refresh(radio).await;
    assert!(Arc::ptr_eq(&index, &radio.load().await.unwrap()));
}

#[tokio::test]
async fn update_runs_off_the_request_path_and_only_complete_editions_survive_restart() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = Router::new()
        .route(
            "/catalog.json",
            get({
                let gate = Arc::clone(&gate);
                let hits = Arc::clone(&hits);
                move || async move {
                    let attempt = hits.fetch_add(1, Ordering::Relaxed);
                    if attempt == 0 {
                        gate.notified().await;
                    }
                    FIXTURE
                        .replace("UPSTREAM", "https://radio.example.com")
                        .replace(
                            "Test FM",
                            if attempt == 0 {
                                "Updated FM"
                            } else {
                                "Partial FM"
                            },
                        )
                }
            }),
        )
        .route(
            "/collections.json",
            get({
                let valid = Arc::new(std::sync::atomic::AtomicBool::new(true));
                move || async move {
                    if valid.swap(false, Ordering::Relaxed) {
                        COLLECTIONS.to_owned()
                    } else {
                        COLLECTIONS.replace("test-fm", "unknown")
                    }
                }
            }),
        );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    let open = || Cache::open(path.to_str().unwrap(), CacheOptions::default()).unwrap();
    let store = open();
    let state = seeded(upstream, &store).await;
    let radio = &state.radio_catalog;
    let initial = radio.load().await.unwrap();
    assert!(initial.station("test-fm").is_none());
    assert!(radio.refreshing.try_lock().is_err());
    gate.notify_one();
    finish_refresh(radio).await;
    let updated = radio.load().await.unwrap();
    assert_eq!(updated.station("test-fm").unwrap().name, "Updated FM");
    assert_eq!(updated.collections[0].id, "jazz");

    radio.cache.lock().await.as_mut().unwrap().expires_at = Instant::now();
    radio.load().await.unwrap();
    finish_refresh(radio).await;
    assert_eq!(hits.load(Ordering::Relaxed), 2);
    assert!(Arc::ptr_eq(&updated, &radio.load().await.unwrap()));
    drop(state);
    store.close();

    let restarted = seeded(Router::new(), &open()).await;
    let restored = restarted.radio_catalog.load().await.unwrap();
    assert_eq!(restored.station("test-fm").unwrap().name, "Updated FM");
    assert_eq!(restored.collections[0].id, "jazz");
    assert!(restarted.radio_catalog.refreshing.try_lock().is_ok());
}

#[tokio::test]
async fn refresh_pins_both_assets_to_one_tag_even_when_latest_moves() {
    // Both editions use test-fm, so membership validation alone would accept
    // v1 stations combined with a v2 lineup from a second latest redirect.
    let catalog = FIXTURE.replace("UPSTREAM", "https://radio.example.com");
    let upstream = Router::new()
        .route(
            "/releases/latest",
            get(|| async { Redirect::temporary("/releases/tag/v1") }),
        )
        .route("/releases/tag/v1", get(|| async { StatusCode::OK }))
        .route(
            "/releases/download/v1/catalog.json",
            get(move || async { catalog }),
        )
        .route(
            "/releases/download/v1/collections.json",
            get(|| async { COLLECTIONS }),
        )
        .route(
            "/releases/latest/download/catalog.json",
            get(|| async { Redirect::temporary("/releases/download/v1/catalog.json") }),
        )
        .route(
            "/releases/latest/download/collections.json",
            get(|| async { COLLECTIONS.replace("jazz", "new-list") }),
        );
    let store = Cache::open(":memory:", CacheOptions::default()).unwrap();
    let mut state = seeded(upstream, &store).await;
    let radio = &mut Arc::get_mut(&mut state).unwrap().radio_catalog;
    radio.url = radio
        .url
        .replace("/catalog.json", "/releases/latest/download/catalog.json");
    radio.load().await.unwrap();
    finish_refresh(radio).await;
    assert_eq!(radio.load().await.unwrap().collections[0].id, "jazz");
    let restarted = seeded(Router::new(), &store).await;
    assert_eq!(
        restarted.radio_catalog.load().await.unwrap().collections[0].id,
        "jazz"
    );
}

#[tokio::test]
async fn missing_local_override_never_uses_baked_or_hosted_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let store = Cache::open(":memory:", CacheOptions::default()).unwrap();
    let mut state = seeded(Router::new(), &store).await;
    Arc::get_mut(&mut state).unwrap().radio_catalog.local = Some(dir.path().into());
    assert_eq!(
        state.radio_catalog.load().await.err(),
        Some(StatusCode::BAD_GATEWAY)
    );
}
