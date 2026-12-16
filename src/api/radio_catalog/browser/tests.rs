use axum::Router;
use axum::http::{HeaderMap, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use super::*;

async fn stub(
    reply: impl Fn(&Uri) -> Response + Send + Sync + 'static,
) -> (String, mpsc::UnboundedReceiver<Uri>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", socket.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    let reply = Arc::new(reply);
    let router = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let tx = tx.clone();
        let reply = reply.clone();
        async move {
            assert!(
                headers[header::USER_AGENT]
                    .to_str()
                    .unwrap()
                    .starts_with("Tacet/")
            );
            assert!(uri.query().unwrap().contains("hidebroken=true"));
            tx.send(uri.clone()).unwrap();
            reply(&uri)
        }
    });
    tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    (origin, rx)
}

fn row(id: usize, name: &str) -> Value {
    json!({"stationuuid":format!("ABCDEF01-2345-6789-ABCD-{id:012}"), "name":name,
           "url":"https://radio.example/stream", "countrycode":"us"})
}

#[test]
fn station_records_are_sanitized_individually_without_stream_hints() {
    let mut station = row(1, "  KEXP\n ");
    station["url_resolved"] = json!("https://resolved.example/live#fragment");
    station["homepage"] = json!("http://user:secret@example.com");
    station["geo_lat"] = json!(91);
    station["geo_long"] = json!(120);
    station["tags"] = json!("rock, , pop ,bad\ntags");
    let mut broken = row(2, "Broken");
    broken["lastcheckok"] = json!(0);
    let mut unsafe_url = row(3, "Local");
    unsafe_url["url"] = json!("http://127.0.0.1/live");
    let data = json!([null, "invalid", {}, broken, unsafe_url, station]);
    let page = records::Page::parse(data.to_string().as_bytes(), 10).unwrap();
    assert_eq!(page.entries.len(), 1);
    let entry = &page.entries[0];
    assert_eq!(entry.uuid, "abcdef01-2345-6789-abcd-000000000001");
    assert_eq!(entry.name, "KEXP");
    assert_eq!(entry.tags, ["rock", "pop"]);
    assert_eq!(entry.country_code, "US");
    assert!(entry.homepage.is_none() && entry.lat.is_none() && entry.lon.is_none());
    assert_eq!(
        entry.urls,
        [
            "https://resolved.example/live",
            "https://radio.example/stream"
        ]
    );
}

#[tokio::test]
async fn parallel_search_merges_name_and_tags_coalesces_misses_and_caches() {
    let (base, mut calls) = stub(|uri| {
        let mut tag = row(3, "Music");
        tag["tags"] = json!("blue moon");
        tag["votes"] = json!(1000);
        let rows = if uri.query().unwrap().contains("tag=") {
            json!([tag])
        } else {
            json!([
                row(1, "Blue on the Moon"),
                row(2, "Blue Moon"),
                row(4, "Moon")
            ])
        };
        axum::Json(rows).into_response()
    })
    .await;
    let browser = RadioBrowser::for_test(base);
    let (first, second) = tokio::join!(browser.search("Blue   Moon"), browser.search("blue moon"));
    for result in [first, second, browser.search("BLUE MOON").await] {
        assert_eq!(
            result
                .unwrap()
                .into_iter()
                .map(|e| e.name)
                .collect::<Vec<_>>(),
            ["Blue Moon", "Blue on the Moon", "Music"]
        );
    }
    let mut queries = Vec::new();
    while let Ok(uri) = calls.try_recv() {
        assert_eq!(uri.path(), SEARCH_PATH);
        queries.push(uri.query().unwrap().to_lowercase());
    }
    assert!(queries.iter().any(|q| q.contains("name=blue+moon")));
    assert!(queries.iter().any(|q| q.contains("tag=blue+moon")));
    assert_eq!(queries.len(), 4);
}

#[tokio::test]
async fn dense_nearby_refines_radius_and_ranks_before_truncating() {
    let (base, mut calls) = stub(|uri| {
        let outer = uri.query().unwrap().contains("geo_distance=100000");
        let mut rows = Vec::new();
        for i in 0..if outer { GEO_LIMIT } else { 1 } {
            let mut record = row(
                if outer { i } else { GEO_LIMIT },
                if outer { "Popular" } else { "Closest" },
            );
            record["geo_lat"] = json!(if outer { 0.6 } else { 0.0 });
            record["geo_long"] = json!(-179.99);
            record["votes"] = json!(i / 2);
            record["clickcount"] = json!(i);
            rows.push(record);
        }
        axum::Json(rows).into_response()
    })
    .await;
    let browser = RadioBrowser::for_test(base);
    let hits = browser.nearby(0.0, 179.99, 100).await.unwrap();
    assert_eq!(hits.len(), 500);
    assert_eq!(hits[0].name, "Closest");
    assert_eq!(hits[1].clicks, GEO_LIMIT as u64 - 1);
    for radius in [100000, 25000] {
        let uri = calls.try_recv().unwrap();
        let query = uri.query().unwrap();
        assert!(query.contains(&format!("geo_distance={radius}")));
        assert!(!query.contains("votes"));
    }
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn invalid_lookup_never_leaves_process_and_wrong_station_is_ignored() {
    let (base, mut calls) = stub(|_| axum::Json(vec![row(1, "Other")]).into_response()).await;
    let browser = RadioBrowser::for_test(base);
    for bad in [
        "",
        "https://example.com",
        "abcdef01-2345-6789-abcd-00000000000/",
        "abcdef01-2345-6789-abcd-000000000001?foo",
    ] {
        assert!(browser.lookup(bad).await.unwrap().is_none());
    }
    assert!(calls.try_recv().is_err());
    let uuid = "abcdef01-2345-6789-abcd-000000000002";
    assert!(browser.lookup(uuid).await.unwrap().is_none());
    assert_eq!(
        calls.try_recv().unwrap().path(),
        format!("/json/stations/byuuid/{uuid}")
    );
}

#[tokio::test]
async fn redirects_are_not_followed_and_bad_json_fails_over() {
    let (first, mut requests) = stub(|_| {
        (
            StatusCode::FOUND,
            [(header::LOCATION, "/other?hidebroken=true")],
        )
            .into_response()
    })
    .await;
    let (second, mut invalid) = stub(|_| "{}".into_response()).await;
    let (third, mut valid) = stub(|_| axum::Json(vec![row(2, "Regional")]).into_response()).await;
    let browser = RadioBrowser::with_mirrors(Mirrors::fixed(vec![first, second, third]));
    let rows = browser.region("us", Some("A&B")).await.unwrap();
    assert_eq!(rows[0].name, "Regional");
    for calls in [&mut requests, &mut invalid, &mut valid] {
        let uri = calls.try_recv().unwrap();
        assert!(uri.query().unwrap().contains("countrycode=US"));
        assert!(uri.query().unwrap().contains("state=A%26B"));
        assert!(calls.try_recv().is_err());
    }
    browser.region("US", None).await.unwrap();
    assert!(valid.try_recv().is_ok());
    assert!(requests.try_recv().is_err() && invalid.try_recv().is_err());
}

#[tokio::test]
async fn oversized_lookup_is_rejected_even_if_json_is_valid() {
    let (base, mut calls) = stub(|_| {
        let mut large = row(1, "Oversized");
        large["extra"] = json!("a".repeat(65536));
        axum::Json(vec![large]).into_response()
    })
    .await;
    let browser = RadioBrowser::for_test(base);
    let uuid = "abcdef01-2345-6789-abcd-000000000001";
    assert_eq!(
        browser.lookup(uuid).await.unwrap_err(),
        StatusCode::BAD_GATEWAY
    );
    calls.try_recv().unwrap();
}

#[tokio::test(start_paused = true)]
async fn idle_cache_releases_private_queries_including_abandoned_misses() {
    let browser = RadioBrowser::for_test(String::new());
    let nearby = Query::Nearby(12.34, -45.67, 50);
    browser.cached(nearby, async { Ok(vec![]) }).await.unwrap();
    let permits = browser.requests.acquire_many(4).await.unwrap();
    assert_eq!(
        browser
            .cached(Query::Search("private".into()), async { Ok(vec![]) })
            .await
            .unwrap_err(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    drop(permits);
    tokio::time::sleep(Duration::from_secs(70)).await;
    assert!(browser.cache.lock().await.is_empty());
}

#[tokio::test]
async fn errors_are_cached_briefly_not_treated_as_empty_results() {
    let (base, mut calls) = stub(|_| StatusCode::BAD_GATEWAY.into_response()).await;
    let browser = RadioBrowser::for_test(base);
    for _ in 0..2 {
        assert_eq!(
            browser.region("US", None).await.unwrap_err(),
            StatusCode::BAD_GATEWAY
        );
    }
    calls.try_recv().unwrap();
    assert!(calls.try_recv().is_err());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::time::resume();
    assert!(browser.region("US", None).await.is_err());
    calls.try_recv().unwrap();
}
