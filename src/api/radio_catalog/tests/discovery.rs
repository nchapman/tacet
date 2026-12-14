use super::*;
use serde_json::{Value, json};

const UUID: &str = "12345678-1111-2222-3333-aabbccddeeff";

async fn app() -> Router {
    let mut fixture = base_fixture();
    let row = |id: &str, name: &str, country: &str, genre: &str| {
        json!({
            "id": id, "name": name, "country": country, "genres":[genre],
            "description":"Local sounds", "radiobrowser":[], "homepage":"javascript:invalid",
            "streams":[{"url":"https://radio.example.org/private-token","format":"audio","content_type":"audio/mpeg"}]
        })
    };
    let mut a = row("cafe", "Café Radio", "FR", "jazz");
    a["radiobrowser"] = json!([{"stationuuid":UUID, "geo_lat":48.86, "geo_long":2.35,"state":"Île-de-France", "language":"French,English", "url":"private-token"}]);
    a["network_id"] = json!("group");
    a["artwork_colors"] = json!([
        "#02909c",
        "url(https://invalid)",
        null,
        "#123",
        "#02909C",
        "#BEC24A",
        "#FAFAFA",
        "#111111"
    ]);
    let mut b = row("sister", "Jazz Sister", "FR", "jazz");
    b["network_id"] = json!("group");
    fixture["stations"] = json!([
        a,
        b,
        row("new", "New York", "US", "folk"),
        row("abc", "ABC", "CA", "soul")
    ]);
    fixture["station_count"] = json!(4);
    fixture["featured"] = json!(["new"]);
    let groups = json!({"schema_version":1, "collections":[{"id":"test","name":"Test","description":"Handpicked","station_ids":["sister","cafe"]}]});
    let upstream = Router::new()
        .route("/catalog.json", get(move || async { axum::Json(fixture) }))
        .route("/collections.json", get(move || async { axum::Json(groups) }))
        .route("/json/stations/search", get(|| async { axum::Json(json!([
            {"name":"River duplicate","stationuuid":UUID, "url":"https://radio.example.org/private-token", "tags":"swing"},
            {"name":"River FM","stationuuid":"12345678-1111-2222-3333-aabbccddeefa", "url":"https://radio.example.org/private-token", "tags":"folk"}
        ])) }));
    mock_app(upstream, listener().await, FETCH_TIMEOUT).await
}

async fn read(app: &Router, path: &str) -> Value {
    let response = media_request(app, Method::GET, &format!("/api/v1/radio/{path}")).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let data = to_bytes(response.into_body(), 8192).await.unwrap();
    let body = std::str::from_utf8(&data).unwrap();
    for private in [
        "private-token",
        "radiobrowser",
        "schema_version",
        "streams",
        "station_ids",
        "javascript:",
    ] {
        assert!(!body.contains(private), "{path} leaked {private}");
    }
    serde_json::from_slice(&data).unwrap()
}

#[tokio::test]
async fn home_and_station_details_are_projections_not_the_raw_catalog() {
    let app = app().await;
    let home = read(&app, "home").await;
    assert_eq!(home["stationCount"], 4);
    assert_eq!(home["featured"][0]["id"], "new");
    assert_eq!(home["world"].as_array().unwrap().len(), 2);
    assert_eq!(home["collections"][0]["stationCount"], 2);
    assert_eq!(home["filters"]["countries"], json!(["CA", "FR", "US"]));
    assert_eq!(home["popularGenres"][0], "Jazz");
    let station = read(&app, "stations/cafe").await;
    assert_eq!(station["languages"], json!(["french", "english"]));
    assert_eq!(station["networkId"], "group");
    assert_eq!(
        station["artworkColors"],
        json!(["#02909C", "#BEC24A", "#FAFAFA"])
    );
    assert!(station.get("artworkUrl").is_none());
    assert!(home["featured"][0].get("artworkColors").is_none());
    assert_eq!(read(&app, &format!("stations/rb-{UUID}")).await, station);
    assert_eq!(station["aliases"], json!([format!("rb-{UUID}")]));
    assert_eq!(
        media_request(&app, Method::GET, "/api/v1/radio/catalog")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn filters_before_paging_and_preserves_collection_order_and_privacy() {
    let app = app().await;
    let page = read(
        &app,
        "stations?genre=Jazz&country=fr&sort=desc&limit=1&offset=1",
    )
    .await;
    assert_eq!(page["total"], 2);
    assert_eq!(page["stations"].as_array().unwrap().len(), 1);
    assert_eq!(page["stations"][0]["id"], "cafe");
    let page = read(&app, "stations?query=france+cafe&language=English").await;
    assert_eq!(page["total"], 1);
    assert_eq!(page["stations"][0]["id"], "cafe");
    let group = read(&app, "stations?collection=test").await;
    assert_eq!(group["stations"][0]["id"], "sister");
    assert_eq!(group["collection"]["name"], "Test");
    let local = read(
        &app,
        "stations?collection=test&query=River&includeDirectory=true",
    )
    .await;
    assert_eq!(local["total"], 0);
    let last = read(&app, "stations?offset=1000").await;
    assert_eq!(last["stations"], json!([]));
    assert_eq!(last["total"], 4);
}

#[tokio::test]
async fn directory_is_opt_in_and_merges_by_claim_before_paging() {
    let app = app().await;
    assert_eq!(read(&app, "stations?query=river").await["total"], 0);
    let page = read(&app, "stations?query=river&includeDirectory=true").await;
    assert_eq!(page["total"], 2);
    assert_eq!(page["stations"][0]["id"], "cafe");
    assert_eq!(page["stations"][1]["name"], "River FM");
    assert_eq!(page["directoryUnavailable"], false);
    assert!(
        page["filters"]["genres"]
            .as_array()
            .unwrap()
            .contains(&json!("Swing"))
    );
}

#[tokio::test]
async fn nearby_widens_only_when_needed_and_keeps_one_station_per_network() {
    let app = app().await;
    let near = read(&app, "nearby?lat=48.86&lon=2.35&country=US").await;
    assert_eq!(near["level"], "nearby");
    assert_eq!(near["maxDistanceKm"], 0.0);
    assert_eq!(near["stations"][0]["id"], "cafe");
    let region = read(&app, "nearby?lat=0&lon=0&country=FR&region=ile-de-france").await;
    assert_eq!(region["level"], "region");
    let country = read(&app, "nearby?country=FR&region=other").await;
    assert_eq!(country["level"], "country");
    assert_eq!(country["total"], 1);
    assert_eq!(read(&app, "nearby?country=JP").await["level"], "none");
}

async fn network_app(first: Value, second: Value) -> Router {
    let mut fixture = base_fixture();
    let mut a = fixture["stations"][0].clone();
    a["network_id"] = json!("common");
    let mut b = a.clone();
    b["id"] = json!("second");
    a["radiobrowser"] = first;
    b["radiobrowser"] = second;
    fixture["stations"] = json!([a, b]);
    fixture["station_count"] = json!(2);
    let upstream = Router::new().route("/catalog.json", get(move || async { axum::Json(fixture) }));
    mock_app(upstream, listener().await, FETCH_TIMEOUT).await
}

#[tokio::test]
async fn shared_claims_never_merge_stations_and_ambiguous_pins_do_not_match() {
    let app = network_app(
        json!([
            {"stationuuid":UUID, "geo_lat":48.86, "geo_long":2.35},
            {"stationuuid":"other", "geo_lat":20, "geo_long":40}
        ]),
        json!([{"stationuuid": UUID.to_ascii_uppercase()}]),
    )
    .await;
    for station in read(&app, "stations").await["stations"].as_array().unwrap() {
        assert_eq!(station["aliases"], json!([]));
    }
    let alias = format!("/api/v1/radio/stations/rb-{UUID}");
    assert_eq!(
        media_request(&app, Method::GET, &alias).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        read(&app, "nearby?lat=48.86&lon=2.35").await["level"],
        "none"
    );
}

#[tokio::test]
async fn failed_live_lookups_leave_local_matches_intact() {
    let upstream = Router::new().route("/catalog.json", get(|| async { FIXTURE }));
    let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
    let local = read(&app, "stations?query=Test&includeDirectory=true").await;
    assert_eq!(local["directoryUnavailable"], true);
    assert_eq!(local["total"], 1);
    for query in ["", "x", &"q".repeat(121)] {
        let page = read(
            &app,
            &format!("stations?query={query}&includeDirectory=true"),
        )
        .await;
        assert_eq!(page["directoryUnavailable"], false);
    }
}

#[tokio::test]
async fn nearby_prefers_catalog_pins_then_live_updates_then_saved_snapshots() {
    for has_pin in [false, true] {
        let mut fixture = base_fixture();
        fixture["stations"][0]["radiobrowser"] = if has_pin {
            json!([{"stationuuid":UUID, "geo_lat":5, "geo_long":10}])
        } else {
            json!([{"stationuuid":UUID}])
        };
        let upstream = Router::new()
            .route("/catalog.json", get(move || async { axum::Json(fixture) }))
            .route("/json/stations/search", get(|axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String,String>>| async move {
                let lat = if params.contains_key("geo_lat") {40} else {10};
                axum::Json(json!([{"name":"River", "stationuuid":UUID, "geo_lat":lat, "geo_long":10, "url":"https://radio.example.org/private-token"}]))
            }));
        let app = mock_app(upstream, listener().await, FETCH_TIMEOUT).await;
        read(&app, "stations?query=River&includeDirectory=true").await;
        let save = format!("/api/v1/radio/favorites/rb-{UUID}");
        assert_eq!(
            media_request(&app, Method::PUT, &save).await.status(),
            StatusCode::OK
        );
        let local = read(&app, "nearby?lat=10&lon=10").await;
        assert_eq!(local["total"], usize::from(!has_pin));
        let updated = read(&app, "nearby?lat=40&lon=10&includeDirectory=true").await;
        assert_eq!(updated["total"], usize::from(!has_pin));
    }
}

#[tokio::test]
async fn nearby_distance_excludes_network_duplicates() {
    let app = network_app(
        json!([{"stationuuid":UUID,"geo_lat":40.0,"geo_long":0.0}]),
        json!([{"stationuuid":"other","geo_lat":40.5,"geo_long":0.0}]),
    )
    .await;
    let page = read(&app, "nearby?lat=40&lon=0").await;
    assert_eq!(page["total"], 1);
    assert_eq!(page["stations"][0]["id"], "test-fm");
    assert_eq!(page["maxDistanceKm"], 0.0);
}

#[tokio::test]
async fn invalid_discovery_parameters_are_rejected() {
    let app = app().await;
    for path in [
        "stations?limit=0",
        "stations?limit=101",
        "stations?country=invalid",
        "stations?sort=random",
        "stations?unknown=1",
        "nearby?region=CA",
        "nearby?lat=0",
        "nearby?lat=NaN&lon=0",
        "nearby?lat=45&lon=200",
        "nearby?country=CA&limit=0",
    ] {
        let res = media_request(&app, Method::GET, &format!("/api/v1/radio/{path}")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path}");
    }
    for path in ["stations?collection=unknown", "stations/unknown"] {
        let res = media_request(&app, Method::GET, &format!("/api/v1/radio/{path}")).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
