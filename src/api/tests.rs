mod history_art;
mod library_sync;

use super::*;
use crate::library::{Album, SOURCE_LOCAL, SOURCE_TYPE_LOCAL, Track};
use crate::queue::AudioQuality;
use axum::body::to_bytes;
use axum::extract::ConnectInfo;
use tower::ServiceExt;

/// Peer address injected into oneshot requests, mirroring what
/// `into_make_service_with_connect_info` provides on the real server.
fn test_connect_info() -> ConnectInfo<std::net::SocketAddr> {
    ConnectInfo(std::net::SocketAddr::from(([203, 0, 113, 7], 51_000)))
}

async fn send(app: &Router, method: Method, uri: &str, body: &str) -> Response {
    send_from(app, method, uri, body, test_connect_info()).await
}

/// Send from an explicit peer address, to exercise the private-zone loopback gate.
async fn send_from(
    app: &Router,
    method: Method,
    uri: &str,
    body: &str,
    peer: ConnectInfo<std::net::SocketAddr>,
) -> Response {
    let mut req = Request::builder().method(method).uri(uri);
    if !body.is_empty() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    app.clone()
        .oneshot(
            req.extension(peer)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// A loopback peer (the server's own machine), where control of private zones is allowed.
fn loopback_info() -> ConnectInfo<std::net::SocketAddr> {
    ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 51_001)))
}

/// Send from loopback. The `private` flag is host-only, so tests that set it must
/// originate from the host peer just like the desktop webview does (`hidden` is
/// LAN-writable, but loopback keeps host-side assertions unambiguous).
pub(super) async fn send_loopback(app: &Router, method: Method, uri: &str, body: &str) -> Response {
    send_from(app, method, uri, body, loopback_info()).await
}

async fn json_body(resp: Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 65536).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Send from a non-loopback peer that presents a zone's player token, i.e. the
/// zone's OWNER. This mirrors what the web client does (`x-player-token`) and lets a
/// browser tab drive its own private zone from a remote address.
pub(super) async fn send_owner(
    app: &Router,
    method: Method,
    uri: &str,
    body: &str,
    token: &str,
) -> Response {
    let mut req = Request::builder().method(method).uri(uri);
    if !body.is_empty() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    app.clone()
        .oneshot(
            req.header("x-player-token", token)
                .extension(test_connect_info())
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// Register a browser-style player zone and return (zoneId, deviceIdentity, token).
async fn register_device(app: &Router, name: &str, player_id: &str) -> (String, String, String) {
    let resp = send(
        app,
        Method::POST,
        "/api/v2/players",
        &format!(r#"{{"name":"{name}","playerId":"{player_id}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let reg = json_body(resp).await;
    let zone_id = reg["zoneId"].as_str().unwrap().to_string();
    let token = reg["token"].as_str().unwrap().to_string();
    // deviceIdentity is a snapshot field; read it back from the zone.
    let snap =
        json_body(send(app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    let dev = snap["deviceIdentity"].as_str().unwrap().to_string();
    (zone_id, dev, token)
}

#[tokio::test]
async fn hidden_device_is_excluded_and_uncontrollable() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Hidden Dev", "hide_1").await;

    // Visible to start.
    let listed = json_body(send(&app, Method::GET, "/api/v2/zones", "").await).await;
    assert!(
        listed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z["zoneId"] == zone_id)
    );

    let hide = send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"hidden":true}"#,
    )
    .await;
    assert_eq!(hide.status(), StatusCode::OK);
    assert_eq!(json_body(hide).await["hidden"], true);

    // Dropped from the collection list.
    let listed = json_body(send(&app, Method::GET, "/api/v2/zones", "").await).await;
    assert!(
        !listed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z["zoneId"] == zone_id),
        "hidden zone must not appear in list_zones"
    );

    // And unreachable by direct id, both read and control.
    assert_eq!(
        send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "")
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "hidden zone read should 404"
    );
    assert_eq!(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/zones/{zone_id}/transport/play"),
            ""
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "hidden zone control should 404"
    );

    // Unhide restores visibility and control (play on an empty queue may 409, never 404).
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"hidden":false}"#,
    )
    .await;
    let listed = json_body(send(&app, Method::GET, "/api/v2/zones", "").await).await;
    assert!(
        listed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z["zoneId"] == zone_id)
    );
    assert_ne!(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/zones/{zone_id}/transport/play"),
            ""
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn private_zone_blocks_remote_control_but_allows_loopback_and_reads() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, token) = register_device(&app, "Private Dev", "priv_1").await;
    let play = format!("/api/v2/zones/{zone_id}/transport/play");

    // Opt in to private.
    let p = send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":true}"#,
    )
    .await;
    assert_eq!(p.status(), StatusCode::OK);
    assert_eq!(json_body(p).await["private"], true);

    // Still visible + readable to a remote peer (private blocks control only).
    assert_eq!(
        send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "")
            .await
            .status(),
        StatusCode::OK,
        "private zone must stay readable from remote"
    );

    // Remote control -> 403.
    assert_eq!(
        send(&app, Method::POST, &play, "").await.status(),
        StatusCode::FORBIDDEN,
        "remote control of a private zone must be 403"
    );

    // Loopback control -> allowed (not 403; may be 409 on empty queue, that's fine).
    assert_ne!(
        send_from(&app, Method::POST, &play, "", loopback_info())
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "loopback control of a private zone must not be blocked"
    );

    // The zone's OWNER can control it remotely by presenting its player token — this is
    // how a browser tab drives its own (private-by-default) output from any peer address.
    assert_ne!(
        send_owner(&app, Method::POST, &play, "", &token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "owner token must control a private zone from a remote peer"
    );

    // A *different* zone's token must not unlock this one (ownership is per zone).
    let (_, _, other_token) = register_device(&app, "Other Priv", "priv_other").await;
    assert_eq!(
        send_owner(&app, Method::POST, &play, "", &other_token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "a foreign token must not control someone else's private zone"
    );

    // Opt out -> remote control no longer 403.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":false}"#,
    )
    .await;
    assert_ne!(
        send(&app, Method::POST, &play, "").await.status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn browser_players_are_private_on_registration_without_opt_in() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    // A freshly registered browser player seeds a private row automatically: no explicit
    // opt-in. Remote (non-owner) control is 403, but the owner token still drives it.
    let (zone_id, _dev, token) = register_device(&app, "Auto Priv", "autopriv_1").await;
    let play = format!("/api/v2/zones/{zone_id}/transport/play");
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["private"], true,
        "a new browser player must be private by default"
    );
    assert_eq!(
        send(&app, Method::POST, &play, "").await.status(),
        StatusCode::FORBIDDEN,
        "remote peer must not control the default-private browser zone"
    );
    assert_ne!(
        send_owner(&app, Method::POST, &play, "", &token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "the owner token must control its own default-private zone"
    );

    // The default is idempotent and never clobbers an explicit opt-out across reloads.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{_dev}"),
        r#"{"private":false}"#,
    )
    .await;
    // A reload re-registers the SAME playerId presenting its persisted token; the seed
    // only runs when no settings row exists, so the opt-out must survive.
    let re = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v2/players")
                .header(header::CONTENT_TYPE, "application/json")
                .header("authorization", format!("Bearer {token}"))
                .extension(test_connect_info())
                .body(Body::from(
                    r#"{"name":"Auto Priv","playerId":"autopriv_1"}"#.to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        re.status(),
        StatusCode::OK,
        "reload re-registration must succeed"
    );
    let snap2 =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap2["private"], false,
        "an explicit opt-out must survive re-registration (seed only when unset)"
    );
}

#[tokio::test]
async fn naming_precedence_hostname_then_ua_then_override() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    // Desktop hostname beats the UA-supplied name (the chain is hostname > UA).
    let reg = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/players",
            r#"{"name":"Mac Chrome","playerId":"name_1","hostname":"studio-mac"}"#,
        )
        .await,
    )
    .await;
    let zone_id = reg["zoneId"].as_str().unwrap().to_string();
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["renderer"]["name"].as_str().unwrap(),
        "studio-mac",
        "hostname beats UA"
    );
    let dev = snap["deviceIdentity"].as_str().unwrap().to_string();

    // No hostname -> the UA-derived name is the fallback.
    let reg2 = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/players",
            r#"{"name":"Browser Person","playerId":"name_2"}"#,
        )
        .await,
    )
    .await;
    let z2 = reg2["zoneId"].as_str().unwrap().to_string();
    let snap2 = json_body(send(&app, Method::GET, &format!("/api/v2/zones/{z2}"), "").await).await;
    assert_eq!(
        snap2["renderer"]["name"].as_str().unwrap(),
        "Browser Person",
        "UA is fallback"
    );

    // An explicit override wins over the derived name.
    send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"name":"Living Room"}"#,
    )
    .await;
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["renderer"]["name"].as_str().unwrap(),
        "Living Room",
        "override wins"
    );
}

#[tokio::test]
async fn icon_default_and_override() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Icon Dev", "icon_1").await;

    // Default icon for a player zone, and it is always from the fixed set.
    let valid = [
        "speaker", "tv", "desktop", "laptop", "phone", "cast", "home", "wifi",
    ];
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["icon"].as_str().unwrap(),
        "laptop",
        "player default icon"
    );

    // Override with a valid icon.
    send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"icon":"phone"}"#,
    )
    .await;
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(snap["icon"].as_str().unwrap(), "phone");
    assert!(valid.contains(&snap["icon"].as_str().unwrap()));

    // An icon outside the fixed set is rejected.
    let bad = send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"icon":"totem"}"#,
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Explicit null clears the override back to the derived default; an omitted
    // field leaves it. Without the null_clears deserializer both behaved as
    // "leave" and a custom icon could never be reverted.
    send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"icon":null}"#,
    )
    .await;
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["icon"].as_str().unwrap(),
        "laptop",
        "null clears the icon override"
    );

    send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"icon":"phone"}"#,
    )
    .await;
    send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"name":"Renamed"}"#,
    )
    .await;
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(snap["icon"].as_str().unwrap(), "phone");
    assert_eq!(snap["renderer"]["name"].as_str().unwrap(), "Renamed");
}

/// Quality override: set, clear with null, and confirm omitted leaves it.
/// (PATCH responses carry the full DeviceSettings, so no GET is needed.)
#[tokio::test]
async fn audio_quality_override_clears_via_null() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (_zone_id, dev, _token) = register_device(&app, "Quality Dev", "quality_1").await;

    let set = json_body(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"audioQuality":"opus_256"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(set["audioQuality"].as_str().unwrap(), "opus_256");
    let cleared = json_body(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"audioQuality":null}"#,
        )
        .await,
    )
    .await;
    assert!(
        cleared["audioQuality"].is_null(),
        "null clears the quality override"
    );
    send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"audioQuality":"opus_256"}"#,
    )
    .await;
    let touched = json_body(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"name":"Renamed again"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(
        touched["audioQuality"].as_str().unwrap(),
        "opus_256",
        "omitted field leaves the quality override"
    );
}

#[tokio::test]
async fn private_zone_blocks_percent_encoded_control() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Enc Dev", "enc_1").await;
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":true}"#,
    )
    .await;

    // A percent-encoded zone segment must still be gated: the guard decodes it to the
    // same id the handler sees, so a non-loopback control request is 403, not a bypass.
    let enc = zone_id.replace(':', "%3A");
    assert_ne!(enc, zone_id, "test relies on an encodable separator");
    assert_eq!(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/zones/{enc}/transport/play"),
            ""
        )
        .await
        .status(),
        StatusCode::FORBIDDEN,
        "encoded private-zone control must be blocked"
    );
}

#[tokio::test]
async fn transfer_into_hidden_or_private_target_is_blocked() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (src_zone, _, src_token) = register_device(&app, "Source", "xfer_src").await;
    let (tgt_zone, tgt_dev, _tgt_token) = register_device(&app, "Target", "xfer_tgt").await;
    let transfer = format!("/api/v2/zones/{src_zone}/transfer");
    let body = format!(r#"{{"toZoneId":"{tgt_zone}"}}"#);

    // Private target: remote transfer is blocked, loopback is not.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{tgt_dev}"),
        r#"{"private":true}"#,
    )
    .await;
    assert_eq!(
        send_owner(&app, Method::POST, &transfer, &body, &src_token)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "remote transfer into a private target must be 403"
    );
    assert_ne!(
        send_from(&app, Method::POST, &transfer, &body, loopback_info())
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "loopback transfer into a private target must not be blocked"
    );

    // Hidden target: unreachable -> 404.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{tgt_dev}"),
        r#"{"private":false,"hidden":true}"#,
    )
    .await;
    assert_eq!(
        send_owner(&app, Method::POST, &transfer, &body, &src_token)
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "transfer into a hidden target must be 404"
    );
}

#[tokio::test]
async fn remote_cannot_bundle_hidden_with_other_fields() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Bundle Dev", "bundle_1").await;
    let dev_uri = format!("/api/v2/devices/{dev}");
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#).await;

    // Hiding must stay a pure visibility toggle for remote peers: bundling
    // `hidden` with a mutation would let a peer rename a device in the same
    // request that hides it, so the whole patch is rejected.
    assert_eq!(
        send(
            &app,
            Method::PATCH,
            &dev_uri,
            r#"{"hidden":true,"name":"Renamed"}"#
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "a remote bundle of hidden + another field must be rejected"
    );
    // Rejection is atomic: the device is neither hidden nor renamed.
    let listed = json_body(send(&app, Method::GET, "/api/v2/zones", "").await).await;
    assert!(
        listed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z["zoneId"] == zone_id),
        "a rejected bundle must not hide the device"
    );

    // A pure hide (sole field) is still allowed from the LAN...
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"hidden":true}"#)
            .await
            .status(),
        StatusCode::OK,
        "a remote sole-field hide must still work"
    );
    // ...and the host may bundle freely.
    assert_eq!(
        send_loopback(
            &app,
            Method::PATCH,
            &dev_uri,
            r#"{"hidden":false,"name":"Host Renamed"}"#
        )
        .await
        .status(),
        StatusCode::OK,
        "the host may bundle hidden with other fields"
    );
}

#[tokio::test]
async fn lan_peers_can_hide_and_unhide_ordinary_devices() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Flag Dev", "flag_1").await;
    let play = format!("/api/v2/zones/{zone_id}/transport/play");
    let dev_uri = format!("/api/v2/devices/{dev}");
    // Browsers are private by default; hide/unhide hygiene is exercised on the
    // ordinary (non-private) path — private devices get their own test below.
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#).await;

    // Hide/unhide is list hygiene, writable from the LAN: a peer on any device can
    // hide a speaker it doesn't want to see — and undo it.
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"hidden":true}"#)
            .await
            .status(),
        StatusCode::OK,
        "a LAN peer must be able to hide a device"
    );
    let listed = json_body(send(&app, Method::GET, "/api/v2/zones", "").await).await;
    assert!(
        !listed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z["zoneId"] == zone_id),
        "a remotely hidden zone must leave the list"
    );
    assert_eq!(
        send(&app, Method::POST, &play, "").await.status(),
        StatusCode::NOT_FOUND,
        "hidden zones reject control for everyone"
    );
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"hidden":false}"#)
            .await
            .status(),
        StatusCode::OK,
        "a LAN peer must be able to unhide a device"
    );
    let listed = json_body(send(&app, Method::GET, "/api/v2/zones", "").await).await;
    assert!(
        listed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|z| z["zoneId"] == zone_id),
        "unhiding must restore the zone"
    );
}

#[tokio::test]
async fn private_device_rules_stay_host_only() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Private Dev", "priv_1").await;
    let play = format!("/api/v2/zones/{zone_id}/transport/play");
    let dev_uri = format!("/api/v2/devices/{dev}");

    // `private` is the one real access-control boundary, so it stays host-only:
    // a remote peer can neither opt a device into it nor defeat it by opting out.
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"private":true}"#)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "remote must not set the private flag"
    );
    assert_eq!(
        send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":true}"#)
            .await
            .status(),
        StatusCode::OK,
    );
    assert_eq!(
        send(&app, Method::POST, &play, "").await.status(),
        StatusCode::FORBIDDEN,
    );
    // A private device is host-managed end to end: a remote peer cannot hide it
    // either — hiding would deny control even to the host until someone unhides.
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"hidden":true}"#)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "remote must not hide a private device"
    );
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "remote must not clear the private flag"
    );
    // Bundling private with a LAN-writable field must not smuggle it through.
    assert_eq!(
        send(
            &app,
            Method::PATCH,
            &dev_uri,
            r#"{"hidden":false,"private":false}"#
        )
        .await
        .status(),
        StatusCode::FORBIDDEN,
        "a patch touching private is rejected whole for remote peers"
    );
    assert_eq!(
        send(&app, Method::POST, &play, "").await.status(),
        StatusCode::FORBIDDEN,
        "private must survive a remote opt-out attempt"
    );

    // Host hides its private device; only the host can bring it back.
    assert_eq!(
        send_loopback(&app, Method::PATCH, &dev_uri, r#"{"hidden":true}"#)
            .await
            .status(),
        StatusCode::OK,
        "host may hide its own private device"
    );
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"hidden":false}"#)
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "remote must not unhide a private device"
    );
    assert_eq!(
        send_loopback(&app, Method::PATCH, &dev_uri, r#"{"hidden":false}"#)
            .await
            .status(),
        StatusCode::OK,
        "host unhides its own private device"
    );

    // Name/icon/quality carry no security meaning and stay LAN-writable.
    assert_eq!(
        send(
            &app,
            Method::PATCH,
            &dev_uri,
            r#"{"name":"Renamed","icon":"tv"}"#,
        )
        .await
        .status(),
        StatusCode::OK,
    );
}

/// Lost-update regression: device-settings writes are read-modify-write
/// full-row upserts, so a LAN peer's name/quality PATCH interleaving with the
/// host's `private:true` PATCH could silently revert the private flag (the
/// stale full row overwrites it) and reopen a locked-down device. The
/// settings write lock must serialize every writer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_settings_writes_do_not_clobber_flags() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        cat,
        None,
        Arc::clone(&mgr),
        None,
        String::new(),
    ));
    let (zone_id, dev, _token) = register_device(&app, "Race Dev", "race_1").await;
    let dev_uri = format!("/api/v2/devices/{dev}");
    let quality_uri = format!("/api/v2/zones/{zone_id}/quality");
    // Public device: LAN peers may write name/quality on it concurrently.
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#).await;

    let rounds = 60;
    for round in 0..rounds {
        // Start each round public so the LAN writers pass the zone guard and
        // exercise the settings read-modify-write concurrently with the host.
        send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#).await;
        let (app_host, uri_host) = (app.clone(), dev_uri.clone());
        let host = tokio::spawn(async move {
            send_loopback(&app_host, Method::PATCH, &uri_host, r#"{"private":true}"#).await
        });
        let (app_name, uri_name) = (app.clone(), dev_uri.clone());
        let name = tokio::spawn(async move {
            send(
                &app_name,
                Method::PATCH,
                &uri_name,
                &format!(r#"{{"name":"Race {round}"}}"#),
            )
            .await
        });
        let (app_q, uri_q) = (app.clone(), quality_uri.clone());
        let quality =
            tokio::spawn(
                async move { send(&app_q, Method::PUT, &uri_q, r#"{"quality":"wav"}"#).await },
            );
        assert_eq!(host.await.unwrap().status(), StatusCode::OK);
        assert_eq!(name.await.unwrap().status(), StatusCode::OK);
        // The quality PUT races the host's private write: if the guard sees the
        // device already private, 403 is correct — either way the write must not
        // revert the host's flags.
        let q_status = quality.await.unwrap().status();
        assert!(
            matches!(q_status, StatusCode::OK | StatusCode::FORBIDDEN),
            "round {round}: quality write rejected unexpectedly ({q_status})"
        );
        let s = mgr.get_device_settings(&dev).unwrap();
        assert!(
            s.private,
            "round {round}: host-set private must survive concurrent LAN writes"
        );
    }
    let s = mgr.get_device_settings(&dev).unwrap();
    let expected_name = format!("Race {}", rounds - 1);
    assert_eq!(
        s.name.as_deref(),
        Some(expected_name.as_str()),
        "the last remote rename must land"
    );
}

/// Wiring guard for the settings write lock: BOTH settings writers (the device
/// PATCH and the quality PUT) must take `settings_write_lock` around their
/// read-modify-write, so neither can upsert a stale row while another write is
/// in flight. If a writer stops taking the lock, its write completes while the
/// lock is held and this test fails.
///
/// Needs ≥3 workers: the two spawned writes each block a worker on the std
/// mutex while the lock is held, and the test body needs a free worker to
/// resume after its sleep (fewer workers deadlock the runtime).
// Holding the guard across the sleep is the point of the test: it proves the
// spawned writers block on the lock instead of completing underneath it.
#[allow(clippy::await_holding_lock)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn device_settings_writes_serialize_under_the_lock() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        cat,
        None,
        Arc::clone(&mgr),
        None,
        String::new(),
    ));
    let (zone_id, dev, _token) = register_device(&app, "Lock Dev", "lock_1").await;
    let dev_uri = format!("/api/v2/devices/{dev}");
    let quality_uri = format!("/api/v2/zones/{zone_id}/quality");
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#).await;

    // Hold the lock (as an in-flight write would) …
    let guard = mgr.settings_write_lock();
    let (app_patch, uri_patch) = (app.clone(), dev_uri.clone());
    let patch = tokio::spawn(async move {
        send(
            &app_patch,
            Method::PATCH,
            &uri_patch,
            r#"{"name":"Blocked"}"#,
        )
        .await
    });
    let (app_q, uri_q) = (app.clone(), quality_uri.clone());
    let quality =
        tokio::spawn(
            async move { send(&app_q, Method::PUT, &uri_q, r#"{"quality":"wav"}"#).await },
        );
    tokio::time::sleep(std::time::Duration::from_millis(75)).await;
    assert!(
        !patch.is_finished(),
        "device PATCH must block while the settings lock is held"
    );
    assert!(
        !quality.is_finished(),
        "quality PUT must block while the settings lock is held"
    );

    // … release, and both writes complete and persist.
    drop(guard);
    assert_eq!(patch.await.unwrap().status(), StatusCode::OK);
    assert_eq!(quality.await.unwrap().status(), StatusCode::OK);
    let s = mgr.get_device_settings(&dev).unwrap();
    assert_eq!(s.name.as_deref(), Some("Blocked"));
    assert_eq!(s.audio_quality.as_deref(), Some("wav"));
}

/// `POST /zones/connect` sits outside the zone guard (the device id only exists
/// after the connection attempt), so its handler applies the hidden rule itself,
/// keyed by stable device identity: a remote peer connecting a hidden device gets
/// 404 — no snapshot leak of name, queue, or flags — BEFORE any registration or
/// manual-renderer persistence side effect. Identity keying also catches devices
/// hidden before a restart (settings row persisted, zone not yet re-registered).
/// The host may connect hidden devices (it manages them end to end).
#[tokio::test]
async fn connecting_a_hidden_device_from_a_remote_peer_is_404() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);

    // A hidden device row, as persisted across a restart before its zone is
    // re-registered.
    let mut hidden = crate::library::DeviceSettings::new("gh_1".to_string());
    hidden.hidden = true;
    mgr.upsert_device_settings(&hidden).unwrap();

    // Remote peer: the connection must not hand back the hidden device's snapshot.
    let err = handlers_zones::connect_hidden_gate(&mgr, "gh_1", false).unwrap_err();
    assert_eq!(err.status, StatusCode::NOT_FOUND);
    assert_eq!(err.code, "DEVICE_NOT_FOUND");

    // The host may still connect (and later unhide) hidden devices.
    assert!(handlers_zones::connect_hidden_gate(&mgr, "gh_1", true).is_ok());

    // Visible and unknown devices connect from anywhere, as before.
    mgr.upsert_device_settings(&crate::library::DeviceSettings::new("vis_1".to_string()))
        .unwrap();
    assert!(handlers_zones::connect_hidden_gate(&mgr, "vis_1", false).is_ok());
    assert!(handlers_zones::connect_hidden_gate(&mgr, "unknown_dev", false).is_ok());
}

#[tokio::test]
async fn loopback_behind_forwarding_proxy_counts_as_remote() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Proxy Dev", "proxy_1").await;

    // A same-host reverse proxy (tailscale serve / nginx) reaches the backend from
    // 127.0.0.1, so loopback alone would wrongly treat its clients as local. The
    // presence of a forwarding header marks the peer as remote -> control is 403.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v2/zones/{zone_id}/transport/play"))
                .header("x-forwarded-for", "100.64.0.1")
                .extension(loopback_info())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "proxied (X-Forwarded-For) loopback control of a private zone must be blocked"
    );

    // The same rule applies to flags: the proxied peer counts as remote, so
    // `hidden` stays writable (list hygiene) while `private` does not. Run this
    // on the ordinary (non-private) path — browsers are private by default, and
    // hiding a private device is host-only by design.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":false}"#,
    )
    .await;
    let proxied_patch = |body: String| {
        let app = app.clone();
        let uri = format!("/api/v2/devices/{dev}");
        async move {
            app.oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri(uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header("x-forwarded-for", "100.64.0.1")
                    .extension(loopback_info())
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(
        proxied_patch(r#"{"hidden":true}"#.to_string()).await,
        StatusCode::OK,
        "a proxied peer is remote: hiding is still LAN-writable"
    );
    assert_eq!(
        proxied_patch(r#"{"private":false}"#.to_string()).await,
        StatusCode::FORBIDDEN,
        "a proxied peer is remote: private stays host-only"
    );

    // With the device private again, the proxied (remote) peer also loses the
    // visibility toggle: private devices are host-managed end to end.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":true}"#,
    )
    .await;
    assert_eq!(
        proxied_patch(r#"{"hidden":true}"#.to_string()).await,
        StatusCode::FORBIDDEN,
        "a proxied peer is remote: hiding a private device is host-only"
    );
}

#[tokio::test]
async fn panel_quality_change_applies_to_live_zone() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, token) = register_device(&app, "Quality Dev", "qlive_1").await;

    // Setting a preferred quality through the management endpoint must take effect on
    // the live zone immediately (not only on next registration), matching the picker.
    // Presenting the browser's player token marks the caller as the zone owner, so the
    // private-by-default zone accepts the live update (a token-less remote peer would not).
    assert_eq!(
        send_owner(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"audioQuality":"wav"}"#,
            &token,
        )
        .await
        .status(),
        StatusCode::OK,
    );
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["audioQuality"].as_str(),
        Some("wav"),
        "panel quality must apply live"
    );
}

#[tokio::test]
async fn hidden_devices_are_listable_and_unhidable_from_any_lan_peer() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (_, dev, _) = register_device(&app, "Ghost", "ghost_1").await;
    let dev_uri = format!("/api/v2/devices/{dev}");
    // Browsers are private by default; recovery-list unhiding is exercised on the
    // ordinary (non-private) path.
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"private":false}"#).await;
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"hidden":true}"#).await;

    // Hiding is LAN-manageable, so the recovery list is LAN-readable too: any
    // viewer can see hidden devices and unhide them from the settings panel.
    let hidden = json_body(send(&app, Method::GET, "/api/v2/devices/hidden", "").await).await;
    let ids: Vec<&str> = hidden
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&dev.as_str()),
        "every peer must see the hidden-device recovery list"
    );
    assert_eq!(hidden[0]["displayName"], "Ghost");

    // A remote peer can unhide — this is what the recovery list's Unhide action does.
    assert_eq!(
        send(&app, Method::PATCH, &dev_uri, r#"{"hidden":false}"#)
            .await
            .status(),
        StatusCode::OK,
        "a LAN peer must be able to unhide from the recovery list"
    );
    let hidden = json_body(send(&app, Method::GET, "/api/v2/devices/hidden", "").await).await;
    assert!(
        hidden.as_array().unwrap().iter().all(|d| d["id"] != dev),
        "unhidden device must leave the list"
    );

    // The host sees the same list, so host-side recovery still works too.
    let hidden =
        json_body(send_loopback(&app, Method::GET, "/api/v2/devices/hidden", "").await).await;
    assert!(hidden.as_array().unwrap().is_empty());
}

async fn hidden_list(app: &Router) -> serde_json::Value {
    let resp = send_loopback(app, Method::GET, "/api/v2/devices/hidden", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    json_body(resp).await
}

#[tokio::test]
async fn hidden_display_name_survives_disconnect_without_pinning_override() {
    let cat = Catalog::new_in_memory(vec![]);
    let app = || {
        let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
        mgr.load_device_settings();
        build_router(AppState::new(
            Arc::clone(&cat),
            None,
            mgr,
            None,
            String::new(),
        ))
    };
    let online = app();
    let (_, dev, _) = register_device(&online, "Studio", "studio_1").await;
    let uri = format!("/api/v2/devices/{dev}");
    send_loopback(&online, Method::PATCH, &uri, r#"{"name":"Office"}"#).await;
    let saved = send_loopback(
        &online,
        Method::PATCH,
        &uri,
        r#"{"hidden":true,"icon":"tv"}"#,
    )
    .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let mut expected = json_body(saved).await;
    assert_eq!(expected["name"], "Office");
    expected["displayName"] = "Office".into();
    assert_eq!(hidden_list(&online).await[0], expected);

    // Reload settings from SQLite into a manager with no live renderers.
    let restored = app();
    assert_eq!(hidden_list(&restored).await[0], expected);
    send_loopback(&restored, Method::PATCH, &uri, r#"{"name":null}"#).await;
    let hidden = hidden_list(&restored).await;
    assert!(hidden[0]["name"].is_null());
    assert_eq!(hidden[0]["displayName"], "Studio");

    // A returning (still hidden) renderer's current name beats the stored one.
    let resp = send(
        &restored,
        Method::POST,
        "/api/v2/players",
        r#"{"name":"New Studio","playerId":"studio_1"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(hidden_list(&restored).await[0]["displayName"], "New Studio");
}

#[tokio::test]
async fn hidden_device_without_known_name_falls_back_to_id() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    send_loopback(
        &app,
        Method::PATCH,
        "/api/v2/devices/missing",
        r#"{"hidden":true}"#,
    )
    .await;
    assert_eq!(hidden_list(&app).await[0]["displayName"], "missing");
}

#[tokio::test]
async fn remote_quality_change_does_not_reach_private_zone_live() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "PrivQ", "privq_1").await;
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":true}"#,
    )
    .await;

    // A remote peer may persist a quality preference (LAN-writable) but must NOT be
    // able to drive the live state of a private zone through it.
    let r = send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"audioQuality":"wav"}"#,
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    // Persisted preference says wav, but the live zone (readable) is untouched.
    assert_eq!(json_body(r).await["audioQuality"].as_str(), Some("wav"));
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["audioQuality"].as_str(),
        Some("original"),
        "remote must not apply live quality to a private zone"
    );
}

#[tokio::test]
async fn patch_name_and_quality_apply_together_on_public_zone() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Bundle", "bundle_1").await;
    // Browsers are private by default; this test exercises the public path, so opt out.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":false}"#,
    )
    .await;

    // A public zone accepts both a rename and a live quality change in one PATCH.
    let r = send(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"name":"Den","audioQuality":"wav"}"#,
    )
    .await;
    assert_eq!(r.status(), StatusCode::OK);
    let snap =
        json_body(send(&app, Method::GET, &format!("/api/v2/zones/{zone_id}"), "").await).await;
    assert_eq!(
        snap["renderer"]["name"].as_str(),
        Some("Den"),
        "name override"
    );
    assert_eq!(
        snap["audioQuality"].as_str(),
        Some("wav"),
        "quality applies live on a public zone"
    );
}

#[tokio::test]
async fn hidden_private_devices_stay_off_the_lan_recovery_list() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    // Browsers are private by default: this is the host's own locked-down player.
    let (_, dev, _) = register_device(&app, "Private Ghost", "pghost_1").await;
    let dev_uri = format!("/api/v2/devices/{dev}");
    send_loopback(&app, Method::PATCH, &dev_uri, r#"{"hidden":true}"#).await;

    // Remote peers get nothing: a hidden private device must not resurface
    // (identity, name, flags) on a LAN-readable list, matching the zone guard.
    let hidden = json_body(send(&app, Method::GET, "/api/v2/devices/hidden", "").await).await;
    assert!(
        hidden.as_array().unwrap().iter().all(|d| d["id"] != dev),
        "hidden private devices must stay off the remote recovery list"
    );

    // The host still sees it, and can bring it back.
    let host_view =
        json_body(send_loopback(&app, Method::GET, "/api/v2/devices/hidden", "").await).await;
    assert!(
        host_view.as_array().unwrap().iter().any(|d| d["id"] == dev),
        "host must see hidden private devices"
    );
    assert_eq!(
        send_loopback(&app, Method::PATCH, &dev_uri, r#"{"hidden":false}"#)
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn hidden_device_unreachable_via_patch_for_remote() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (_, dev, _) = register_device(&app, "Sneaky", "sneaky_1").await;
    // Browsers are private by default; a hidden PRIVATE device is host-managed end
    // to end (403, not the settings mirror), so exercise the ordinary path here.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":false}"#,
    )
    .await;
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"hidden":true}"#,
    )
    .await;

    // A remote peer cannot mutate (or thereby probe) a hidden device beyond the
    // hide toggle itself: same 404 the zone guard gives for a hidden zone's routes.
    assert_eq!(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"name":"Hijack"}"#
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "remote PATCH of a hidden device must 404"
    );
    assert_eq!(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"hidden":false,"name":"Sneaky"}"#
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "bundling another field with the hide toggle must 404 for remote peers"
    );

    // The one write a remote peer MAY make to a hidden device is the hide toggle
    // itself (the recovery list's Unhide action).
    assert_eq!(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"hidden":false}"#
        )
        .await
        .status(),
        StatusCode::OK,
        "remote peers must be able to unhide"
    );

    // The host can still reach it too, which is how it unhides from the host side.
    send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"hidden":true}"#,
    )
    .await;
    let un = send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"hidden":false}"#,
    )
    .await;
    assert_eq!(un.status(), StatusCode::OK, "host must be able to un-hide");
}

fn seed_test_album(cat: &Catalog) {
    let album = Album {
        id: "local:alb1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        title: "Kind of Blue".into(),
        artist: "Miles Davis".into(),
        genre: "Jazz".into(),
        year: 1959,
        available: true,
        in_library: true,
        ..Default::default()
    };
    let track = Track {
        id: "local:tr1".into(),
        album_id: album.id.clone(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        title: "So What".into(),
        artist: "Miles Davis".into(),
        album: "Kind of Blue".into(),
        album_artist: "Miles Davis".into(),
        genre: "Jazz".into(),
        track_number: 1,
        disc_number: 1,
        duration_sec: 562,
        available: true,
        in_library: true,
        ..Default::default()
    };
    cat.store()
        .upsert_album_with_tracks(&album, std::slice::from_ref(&track))
        .unwrap();
}

fn seed_two_track_album(cat: &Catalog) {
    let alb = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        title: "Test Album".into(),
        artist: "Test Artist".into(),
        available: true,
        in_library: true,
        ..Default::default()
    };
    let tracks = vec![
        Track {
            id: "local:t1".into(),
            album_id: alb.id.clone(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            title: "One".into(),
            artist: "Test Artist".into(),
            album: "Test Album".into(),
            track_number: 1,
            duration_sec: 120,
            available: true,
            in_library: true,
            ..Default::default()
        },
        Track {
            id: "local:t2".into(),
            album_id: alb.id.clone(),
            source: SOURCE_LOCAL.into(),
            source_type: SOURCE_TYPE_LOCAL.into(),
            title: "Two".into(),
            artist: "Test Artist".into(),
            album: "Test Album".into(),
            track_number: 2,
            duration_sec: 140,
            available: true,
            in_library: true,
            ..Default::default()
        },
    ];
    cat.store().upsert_album_with_tracks(&alb, &tracks).unwrap();
}

pub(super) async fn register_ack_player(
    app: &Router,
    players: &Arc<PlayerRegistry>,
    name: &str,
    player_id: &str,
) -> (String, String, tokio::task::JoinHandle<()>) {
    let (zone, token, _, ack) = register_ack_player_stream(app, players, name, player_id).await;
    (zone, token, ack)
}

pub(super) async fn register_ack_player_stream(
    app: &Router,
    players: &Arc<PlayerRegistry>,
    name: &str,
    player_id: &str,
) -> (String, String, u64, tokio::task::JoinHandle<()>) {
    let reg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v2/players")
                .header(header::CONTENT_TYPE, "application/json")
                .extension(test_connect_info())
                .body(Body::from(format!(
                    r#"{{"name":"{name}","playerId":"{player_id}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reg_resp.status(), StatusCode::OK);
    let reg = json_body(reg_resp).await;
    let zone_id = reg["zoneId"].as_str().unwrap().to_string();
    let token = reg["token"].as_str().unwrap().to_string();
    let rp = players.get(&zone_id, &token).unwrap();
    let mut pstream = rp.attach_stream();
    let rp_ack = Arc::clone(&rp);
    let ack_handle = tokio::spawn(async move {
        while let Some(cmd) = pstream.commands.recv().await {
            rp_ack.report_state(crate::player::StateReport {
                stream_id: pstream.id,
                cmd_id: cmd.id,
                ok: Some(true),
                state: "PLAYING".into(),
                ..Default::default()
            });
        }
    });
    (zone_id, token, pstream.id, ack_handle)
}

#[tokio::test]
async fn player_state_requires_the_active_command_stream() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(Arc::clone(&state));
    let (zone, _, token) = register_device(&app, "Browser", "fence").await;
    let rp = state.players.get(&zone, &token).unwrap();
    let uri = format!("/api/v2/players/{zone}/state");
    let old = rp.attach_stream();
    let current = rp.attach_stream();
    let report = |id| serde_json::json!({"streamId": id, "state": "PLAYING"}).to_string();
    let stale = send_owner(&app, Method::POST, &uri, &report(old.id), &token).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(stale).await["error"]["code"],
        "STALE_PLAYER_STREAM"
    );
    let missing = send_owner(&app, Method::POST, &uri, "{}", &token).await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let valid = send_owner(&app, Method::POST, &uri, &report(current.id), &token).await;
    assert_eq!(valid.status(), StatusCode::NO_CONTENT);
    state.players.detach_stream(&rp, current.id);
    let detached = send_owner(&app, Method::POST, &uri, &report(current.id), &token).await;
    assert_eq!(detached.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn player_registration_records_peer_ip_as_host() {
    // The player's host is always derived from the registration socket (the field is
    // server-only), so Settings can show the real address instead of the old "remote".
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    let resp = send(
        &app,
        Method::POST,
        "/api/v2/players",
        r#"{"name":"Phone Browser","playerId":"ip_1"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let reg = json_body(resp).await;
    assert_eq!(reg["renderer"]["host"], "203.0.113.7");
    assert_ne!(reg["renderer"]["host"], "remote");
}

#[tokio::test]
async fn player_registration_works_over_real_socket_connect_info() {
    // Pins the production wiring that oneshot tests bypass: the router must be served
    // with into_make_service_with_connect_info, or the ConnectInfo extractor rejects
    // every POST /api/v2/players with a 500 while the rest of the suite stays green.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let resp = reqwest::Client::new()
        .post(format!("http://{addr}/api/v2/players"))
        .json(&serde_json::json!({ "name": "Socket Player", "playerId": "sock_1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let reg: serde_json::Value = resp.json().await.unwrap();
    // Loopback peer address, recorded straight from the accepted socket.
    assert_eq!(reg["renderer"]["host"], "127.0.0.1");

    srv.abort();
}

#[tokio::test]
async fn health_info_and_csrf_guard() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Cross-origin POST should be rejected with 403 CSRF_REJECTED
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v2/library/rescan")
                .header(header::HOST, "localhost:4320")
                .header(header::ORIGIN, "https://evil.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Tauri desktop origin should be allowed
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/api/v2/zones")
                .header(header::HOST, "localhost:4320")
                .header(header::ORIGIN, "tauri://localhost")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        resp.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "tauri://localhost"
    );
}

#[tokio::test]
async fn album_art_is_registered_once_and_never_discloses_or_accepts_cdn_urls() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let provider = Router::new().route("/album/get", get(move || {
        counter.fetch_add(1, Ordering::Relaxed);
        async {
        Json(serde_json::json!({"id":"a", "title":"Cover",
            "image":{"large":"https://static.qobuz.com/cover-600.jpg", "extralarge":"https://static.qobuz.com/cover-1200.jpg"},
            "tracks":{"items":[{"id":7,"title":"Intro"}]}})) }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url,
        app_id: "app".into(),
        auth_token: "token".into(),
        ..Default::default()
    });
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(cat.clone(), Some(qb.clone()), 4320, StreamMode::Relay);
    let state = AppState::new(
        cat.clone(),
        Some(qb.clone()),
        mgr.clone(),
        None,
        String::new(),
    );
    let tmp = tempfile::tempdir().unwrap();
    state.media.set_art_cache_dir(tmp.path().join("art"));
    let app = build_router(state.clone());
    let requests = (0..4).map(|_| send(&app, Method::GET, "/api/v2/qobuz/albums/a", ""));
    let mut expected = None;
    for response in futures_util::future::join_all(requests).await {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-cache"
        );
        let body = json_body(response).await;
        let url = body["artworkUrl"].as_str().unwrap();
        assert!(url.starts_with("/media/art/qobuz/"));
        assert_eq!(body["tracks"][0]["artworkUrl"], url);
        assert_eq!(expected.get_or_insert_with(|| url.to_owned()), url);
        assert!(!body.to_string().contains("static.qobuz.com"));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let stats =
        json_body(send_loopback(&app, Method::GET, "/api/v2/diagnostics/cache", "").await).await;
    assert_eq!(stats["qobuz"]["operations"]["album"]["upstreamAttempts"], 1);
    assert_eq!(stats["artwork"]["downloads"], 0);
    let url = expected.unwrap();
    state.media.set_art_cache_dir(tmp.path().join("rebuilt"));
    assert_eq!(mgr.project_artwork(&url), url);
    assert_eq!(
        mgr.project_artwork("https://static.qobuz.com/forged.jpg"),
        ""
    );
    let unknown = format!("/media/art/qobuz/{}", "0".repeat(64));
    assert_eq!(
        send(&app, Method::GET, &unknown, "").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &app,
            Method::GET,
            "/media/art/remote?url=https://static.qobuz.com/forged.jpg",
            ""
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(state.media.artwork_cache_stats()["downloads"], 0);
    assert_eq!(
        state.server_id,
        AppState::new(cat, Some(qb), mgr, None, String::new()).server_id
    );
    server.abort();
}

#[tokio::test]
async fn cache_diagnostics_are_loopback_only_and_not_cached() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(cat.clone(), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    let path = "/api/v2/diagnostics/cache";
    let remote = send(&app, Method::GET, path, "").await;
    assert_eq!(remote.status(), StatusCode::FORBIDDEN);
    let forwarded = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(path)
                .header("forwarded", "for=203.0.113.7")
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
    let stats = json_body(local).await;
    assert!(stats["artwork"].is_object());
    assert!(stats["qobuz"].is_null());
    assert!(stats["kv"].is_null());
}

#[test]
fn opus_quality_wire_names() {
    assert_eq!(
        serde_json::to_string(&AudioQuality::Opus96).unwrap(),
        "\"opus_96\""
    );
    assert_eq!(
        serde_json::to_string(&AudioQuality::Opus256).unwrap(),
        "\"opus_256\""
    );
}

#[tokio::test]
async fn api_wire_contract_regression() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    let resp = send_loopback(&app, Method::GET, "/api/v2/info", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let info_json = json_body(resp).await;
    assert_eq!(info_json["apiVersion"], 2);
    assert_eq!(info_json["contractRevision"], 2);
    let old = send_loopback(&app, Method::GET, "/api/v1/info", "").await;
    assert_eq!(old.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(old).await["error"]["code"], "NOT_FOUND");
    for feature in [
        "recentlyPlayed",
        "home",
        "unifiedSearch",
        "trackSuggestions",
        "mixQueueSource",
        "radioCatalog",
        "groups",
    ] {
        assert_eq!(info_json["capabilities"][feature], true, "{feature}");
    }

    let reg_resp = send_loopback(
        &app,
        Method::POST,
        "/api/v2/players",
        r#"{"name":"Test Browser","playerId":"test_1"}"#,
    )
    .await;
    assert_eq!(reg_resp.status(), StatusCode::OK);
    let set_cookies: Vec<String> = reg_resp
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    assert!(
        set_cookies
            .iter()
            .any(|c| c.contains("Path=/api/v2/players;") && c.contains("Max-Age=0")),
        "expected legacy /api/v2/players cookie to be cleared: {set_cookies:?}"
    );
    assert!(
        set_cookies
            .iter()
            .any(|c| c.starts_with("tacet_player_session=")
                && c.contains("Path=/api/v2/players/player%3Atest_1;")),
        "expected per-zone scoped cookie: {set_cookies:?}"
    );
    let reg_json = json_body(reg_resp).await;
    let zone_id = reg_json["zoneId"].as_str().unwrap().to_string();
    let token = reg_json["token"].as_str().unwrap().to_string();

    for (uri, body) in [
        (
            format!("/api/v2/zones/{zone_id}/shuffle"),
            r#"{"enabled":true}"#,
        ),
        (
            format!("/api/v2/zones/{zone_id}/repeat"),
            r#"{"mode":"all"}"#,
        ),
    ] {
        assert_eq!(
            send_loopback(&app, Method::PUT, &uri, body).await.status(),
            StatusCode::OK
        );
    }

    let cross_sse = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v2/players/{zone_id}/commands"))
                .header(header::COOKIE, format!("tacet_player_session={token}"))
                .header("sec-fetch-site", "cross-site")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_sse.status(), StatusCode::FORBIDDEN);

    let del = app
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/v2/players/{zone_id}"))
                .header(header::COOKIE, format!("tacet_player_session={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    let del_json = json_body(del).await;
    assert_eq!(del_json["unregistered"], true);
    assert_eq!(del_json["zoneId"], zone_id);
}

#[tokio::test]
async fn library_settings_and_qobuz_oauth_handlers() {
    let dir = tempfile::tempdir().unwrap();
    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    seed_test_album(&cat);

    let qb = crate::qobuz::Client::new(crate::qobuz::Config::default());
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(cat, Some(qb), mgr, None, String::new());
    let app = build_router(state);

    for uri in [
        "/api/v2/openapi.yaml",
        "/api/v2/library/status",
        "/api/v2/library/albums",
        "/api/v2/library/albums/local:alb1",
        "/api/v2/library/tracks",
        "/api/v2/library/artists",
        "/api/v2/library/genres",
        "/api/v2/library/heavy-rotation",
        "/api/v2/daily-picks",
        "/api/v2/library/search?q=Miles",
        "/api/v2/qobuz/status",
    ] {
        assert_eq!(
            send(&app, Method::GET, uri, "").await.status(),
            StatusCode::OK,
            "GET {uri}"
        );
    }

    assert_eq!(
        send(
            &app,
            Method::GET,
            "/api/v2/library/albums/local:missing",
            ""
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(&app, Method::POST, "/api/v2/library/rescan?wait=true", "")
            .await
            .status(),
        StatusCode::OK
    );

    let patch_ok = send(
        &app,
        Method::PATCH,
        "/api/v2/settings",
        r#"{"streamMode":"direct"}"#,
    )
    .await;
    assert_eq!(patch_ok.status(), StatusCode::OK);
    assert_eq!(json_body(patch_ok).await["streamMode"], "direct");

    assert_eq!(
        send(
            &app,
            Method::PATCH,
            "/api/v2/settings",
            r#"{"unknownField":123}"#
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let bad_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v2/qobuz/oauth/start")
                .header(header::HOST, "evil.com/foo@bar")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        send(&app, Method::DELETE, "/api/v2/qobuz/session", "")
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn qobuz_oauth_host_and_state_guards() {
    let dir = tempfile::tempdir().unwrap();
    let cat = Catalog::new_in_memory(vec![dir.path().to_path_buf()]);
    let qb = crate::qobuz::Client::new(crate::qobuz::Config::default());
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(cat, Some(qb), mgr, None, String::new());
    let app = build_router(state);
    let remote_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v2/qobuz/oauth/start")
                .header(header::HOST, "evil.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(remote_host.status(), StatusCode::BAD_REQUEST);

    let bad_cb = send(
        &app,
        Method::GET,
        "/api/v2/qobuz/oauth/callback?state=invalid&code=abc",
        "",
    )
    .await;
    assert_eq!(bad_cb.status(), StatusCode::FORBIDDEN);
    let bad_cb_json = json_body(bad_cb).await;
    assert_eq!(bad_cb_json["error"]["code"], "OAUTH_STATE_INVALID");
}

#[tokio::test]
async fn zone_queue_by_id_transport_and_sse_shutdown() {
    let cat = Catalog::new_in_memory(vec![]);
    seed_two_track_album(&cat);

    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let shutdown = state.shutdown.clone();
    let players = Arc::clone(&state.players);
    let app = build_router(state);

    let (zone_id, _token, ack_handle) = register_ack_player(&app, &players, "Desk", "desk_1").await;

    let rep = send_loopback(
        &app,
        Method::POST,
        &format!("/api/v2/zones/{zone_id}/queue/items"),
        r#"{"source":{"type":"tracks","trackIds":["local:t1","local:t2"]},"position":"end"}"#,
    )
    .await;
    assert_eq!(rep.status(), StatusCode::OK);
    let z_json = json_body(rep).await;
    let items = z_json["queue"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let item0 = items[0]["itemId"].as_str().unwrap().to_string();
    let item1 = items[1]["itemId"].as_str().unwrap().to_string();

    let z_url = format!("/api/v2/zones/{zone_id}");
    assert_eq!(
        send_loopback(
            &app,
            Method::POST,
            &format!("{z_url}/queue/items/{item1}/move"),
            r#"{"toIndex":0}"#
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        send_loopback(
            &app,
            Method::DELETE,
            &format!("{z_url}/queue/items/{item0}"),
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );
    let rm_missing = send_loopback(
        &app,
        Method::DELETE,
        &format!("{z_url}/queue/items/no_such_item"),
        "",
    )
    .await;
    assert_eq!(rm_missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        json_body(rm_missing).await["error"]["code"],
        "QUEUE_ITEM_NOT_FOUND"
    );
    // Remote player zones cannot be deleted via DELETE /api/v2/zones/{id}.
    let del_player = send_loopback(&app, Method::DELETE, &z_url, "").await;
    assert_eq!(del_player.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(del_player).await["error"]["code"],
        "PLAYER_MANAGED_ZONE"
    );
    assert_eq!(
        send_loopback(&app, Method::GET, "/api/v2/zones/zone:nonexistent", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    for (method, path, body) in [
        (Method::PUT, "/quality", r#"{"quality":"opus_160"}"#),
        (Method::POST, "/transport/pause", ""),
        (Method::POST, "/transport/play", ""),
        (Method::POST, "/transport/seek", r#"{"positionSec":15}"#),
        (Method::PUT, "/volume", r#"{"volume":65}"#),
        (Method::PUT, "/mute", r#"{"muted":true}"#),
        (Method::POST, "/transport/stop", ""),
        (Method::DELETE, "/queue", ""),
    ] {
        let uri = format!("{z_url}{path}");
        assert_eq!(
            send_loopback(&app, method, &uri, body).await.status(),
            StatusCode::OK,
            "{uri}"
        );
    }

    let sse_resp = send_loopback(
        &app,
        Method::GET,
        &format!("/api/v2/events?zone={zone_id}"),
        "",
    )
    .await;
    assert_eq!(sse_resp.status(), StatusCode::OK);
    shutdown.cancel();
    let sse_bytes = to_bytes(sse_resp.into_body(), 256 * 1024).await.unwrap();
    let sse_text = String::from_utf8_lossy(&sse_bytes);
    assert!(sse_text.contains("event: snapshot"));
    assert!(sse_text.contains(&zone_id));
    ack_handle.abort();
}

#[tokio::test]
async fn transfer_zone_endpoint_moves_playback_between_zones() {
    let cat = Catalog::new_in_memory(vec![]);
    seed_two_track_album(&cat);

    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let players = Arc::clone(&state.players);
    let app = build_router(state);

    let (phone_id, _t1, ack_a) = register_ack_player(&app, &players, "Phone", "xfer_1").await;
    let (kitchen_id, _t2, ack_b) = register_ack_player(&app, &players, "Kitchen", "xfer_2").await;

    let rep = send_loopback(
        &app,
        Method::PUT,
        &format!("/api/v2/zones/{phone_id}/queue"),
        r#"{"source":{"type":"tracks","trackIds":["local:t1","local:t2"]},"startIndex":1}"#,
    )
    .await;
    assert_eq!(rep.status(), StatusCode::OK);
    send_loopback(
        &app,
        Method::POST,
        &format!("/api/v2/zones/{phone_id}/transport/seek"),
        r#"{"positionSec":25}"#,
    )
    .await;

    let resp = send_loopback(
        &app,
        Method::POST,
        &format!("/api/v2/zones/{phone_id}/transfer"),
        &format!(r#"{{"toZoneId":"{kitchen_id}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let j = json_body(resp).await;
    assert_eq!(j["fromZoneId"], phone_id);
    assert_eq!(j["toZoneId"], kitchen_id);
    assert_eq!(j["zone"]["zoneId"], kitchen_id);
    assert_eq!(j["zone"]["queue"].as_array().unwrap().len(), 2);
    assert_eq!(j["zone"]["currentIndex"], 1);
    assert_eq!(j["zone"]["state"], "playing");
    let pos = j["zone"]["positionSec"].as_i64().unwrap();
    assert!((25..27).contains(&pos), "position carried over: {pos}");
    assert_eq!(j["sourceStopped"], true);
    assert_eq!(j["sourceMovedOn"], false);

    // Source is stopped with its queue intact.
    let src =
        json_body(send_loopback(&app, Method::GET, &format!("/api/v2/zones/{phone_id}"), "").await)
            .await;
    assert_eq!(src["state"], "stopped");
    assert_eq!(src["queue"].as_array().unwrap().len(), 2);

    // Validation and unknown-zone mapping.
    let bad = send_loopback(
        &app,
        Method::POST,
        &format!("/api/v2/zones/{phone_id}/transfer"),
        r#"{"toZoneId":""}"#,
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let missing = send_loopback(
        &app,
        Method::POST,
        &format!("/api/v2/zones/{phone_id}/transfer"),
        r#"{"toZoneId":"upnp:nope"}"#,
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    ack_a.abort();
    ack_b.abort();
}

#[tokio::test]
async fn similar_endpoints_degrade_gracefully_without_qobuz() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));

    let alb = send(&app, Method::GET, "/api/v2/albums/local:1/similar", "").await;
    assert_eq!(alb.status(), StatusCode::OK);
    assert_eq!(json_body(alb).await["items"], serde_json::json!([]));

    let art = send(&app, Method::GET, "/api/v2/artists/123/similar", "").await;
    assert_eq!(art.status(), StatusCode::OK);
    assert_eq!(json_body(art).await["items"], serde_json::json!([]));

    let bad = send(&app, Method::GET, "/api/v2/artists/notanumber/similar", "").await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let disc = send(&app, Method::GET, "/api/v2/discover", "").await;
    assert_eq!(disc.status(), StatusCode::OK);
    let disc_j = json_body(disc).await;
    assert_eq!(disc_j["connected"], false);
    assert_eq!(disc_j["shelves"], serde_json::json!([]));

    let shelf = send(
        &app,
        Method::GET,
        "/api/v2/discover/shelves/new-releases",
        "",
    )
    .await;
    assert_eq!(shelf.status(), StatusCode::OK);
    assert_eq!(json_body(shelf).await["items"], serde_json::json!([]));
}

#[tokio::test]
async fn enrichment_endpoints_report_status_and_trigger_worker() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(Arc::clone(&state));

    // Without worker attached, status reports disabled and run returns 503.
    let st_resp = send(&app, Method::GET, "/api/v2/library/enrichment", "").await;
    assert_eq!(st_resp.status(), StatusCode::OK);
    let st_j = json_body(st_resp).await;
    assert_eq!(st_j["enabled"], false);
    assert_eq!(st_j["totalAlbums"], 0);

    let run_resp = send(&app, Method::POST, "/api/v2/library/enrichment/run", "").await;
    assert_eq!(run_resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Attach an enabled worker; status reports enabled and run returns 202.
    let worker = crate::resolver::EnrichmentWorker::new(
        Arc::clone(&cat),
        crate::resolver::ResolverConfig::default(),
        state.shutdown.clone(),
    );
    state.set_enrichment(worker);

    let st_resp2 = send(&app, Method::GET, "/api/v2/library/enrichment", "").await;
    assert_eq!(st_resp2.status(), StatusCode::OK);
    assert_eq!(json_body(st_resp2).await["enabled"], true);

    let run_resp2 = send(
        &app,
        Method::POST,
        "/api/v2/library/enrichment/run?retryFailed=true",
        "",
    )
    .await;
    assert_eq!(run_resp2.status(), StatusCode::ACCEPTED);
}

fn seed_test_catalog(cat: &Catalog) {
    use crate::library::{Album, SOURCE_LOCAL, SOURCE_TYPE_LOCAL, Track};

    let alb = Album {
        id: "local:a1".into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: "Test Album".into(),
        artist: "Test Artist".into(),
        available: true,
        ..Default::default()
    };
    let mk_track = |id: &str, album_id: &str, artist: &str, title: &str| Track {
        id: id.into(),
        album_id: album_id.into(),
        source: SOURCE_LOCAL.into(),
        source_type: SOURCE_TYPE_LOCAL.into(),
        provider: SOURCE_LOCAL.into(),
        title: title.into(),
        artist: artist.into(),
        album: "Test Album".into(),
        file_path: format!("/music/{id}.flac"),
        available: true,
        ..Default::default()
    };
    let tracks = [
        mk_track("local:t1", "local:a1", "Test Artist", "Track One"),
        mk_track("local:t2", "local:a1", "Test Artist", "Track Two"),
    ];
    cat.store().upsert_album_with_tracks(&alb, &tracks).unwrap();
    let alb2 = Album {
        id: "local:a2".into(),
        title: "Other Album".into(),
        artist: "Other Artist".into(),
        ..alb.clone()
    };
    let t3 = mk_track("local:t3", "local:a2", "Other Artist", "Track Three");
    cat.store().upsert_album_with_tracks(&alb2, &[t3]).unwrap();
}

#[tokio::test]
async fn offline_responses_match_openapi_fixtures() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/responses.json")).unwrap();
    for (name, path) in [
        ("home", "/api/v2/home"),
        ("info", "/api/v2/info"),
        ("emptySearch", "/api/v2/library/search"),
        ("emptySearch", "/api/v2/library/search?q=%20"),
        ("genres", "/api/v2/library/genres?limit=2&offset=3"),
        ("search", "/api/v2/search?q=Miles"),
        ("suggestions", "/api/v2/tracks/missing/suggestions"),
    ] {
        let response = send(&app, Method::GET, path, "").await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let mut body = json_body(response).await;
        if name == "home" {
            for key in ["homeScope", "homeDate", "homeExpiresAt"] {
                assert!(body[key].is_string());
                body[key] = fixtures[name][key].clone();
            }
        }
        if name == "info" {
            for key in ["version", "hostname", "serverId"] {
                assert!(body[key].is_string());
                body[key] = "test".into();
            }
        }
        assert_eq!(body, fixtures[name], "{path}");
    }
}

#[tokio::test]
async fn event_and_error_responses_match_openapi_fixtures() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let shutdown = state.shutdown.clone();
    let app = build_router(state);
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/responses.json")).unwrap();
    let resp = send(&app, Method::GET, "/api/v2/events", "").await;
    shutdown.cancel();
    let bytes = to_bytes(resp.into_body(), 256 * 1024).await.unwrap();
    let data = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("data: "))
        .unwrap();
    let mut snapshot: serde_json::Value = serde_json::from_str(data).unwrap();
    assert!(snapshot["serverTime"].is_string());
    snapshot["serverTime"] = "2026-01-01T00:00:00Z".into();
    assert!(snapshot["library"]["etag"].is_string());
    snapshot["library"]["etag"] = "test".into();
    assert!(snapshot["settings"]["transcodeAvailable"].is_boolean());
    snapshot["settings"]["transcodeAvailable"] = true.into();
    assert_eq!(snapshot, fixtures["snapshot"]);

    let resp = send(&app, Method::GET, "/api/v2/search?tier=bogus&q=artist", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(resp).await, fixtures["invalidSearch"]);
}

#[path = "home_tests.rs"]
mod home;

#[tokio::test]
async fn home_reports_library_counts_not_recent_activity_or_provider_readiness() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        Arc::clone(&cat),
        None,
        mgr,
        None,
        String::new(),
    ));
    seed_test_catalog(&cat);
    let home = json_body(
        send(
            &app,
            Method::GET,
            "/api/v2/home?include=heavy-rotation,discover",
            "",
        )
        .await,
    )
    .await;
    assert_eq!(home["libraryEmpty"], false);
    let sections = home["sections"].as_array().unwrap();
    assert_eq!(
        sections
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["recently-played", "recently-added", "heavy-rotation"]
    );
    for section in sections {
        let row =
            json_body(send(&app, Method::GET, section["path"].as_str().unwrap(), "").await).await;
        let items = row["items"].as_array().unwrap();
        assert_eq!(!items.is_empty(), section["id"] == "recently-added");
    }
}

#[tokio::test]
async fn recording_a_play_notifies_clients_to_refresh_history() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let mut events = state.manager.subscribe();
    seed_test_catalog(&cat);
    let now = chrono::Utc::now();
    cat.record_play_event(&crate::library::PlayEventRecord {
        track: crate::library::Track {
            id: "local:t1".into(),
            album: "Stale album title".into(),
            ..Default::default()
        },
        zone_id: "studio".into(),
        source_context: crate::library::PlayContext::Manual,
        started_at: now - chrono::Duration::seconds(15),
        played_at: now,
        listened_sec: 15,
        duration_sec: 120,
        outcome: crate::library::PlayOutcome::Partial,
    });
    let event = events
        .try_recv()
        .expect("committed play should notify clients");
    assert_eq!(event.event_type, "history.updated");
    // Mobile decodes every event as an object before checking its name.
    assert_eq!(event.data, serde_json::json!({}));

    let app = build_router(state);
    let shelf =
        json_body(send(&app, Method::GET, "/api/v2/library/recently-played", "").await).await;
    assert_eq!(shelf["items"][0]["id"], "local:a1");
    assert_eq!(shelf["items"][0]["title"], "Test Album");
    assert_eq!(shelf["items"][0]["inLibrary"], true);
}

#[tokio::test]
async fn recently_played_limits_distinct_albums_not_track_events() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(state);
    let uri = "/api/v2/library/recently-played";
    let empty = send(&app, Method::GET, uri, "").await;
    assert_eq!(empty.status(), StatusCode::OK);
    assert_eq!(json_body(empty).await["items"], serde_json::json!([]));

    let now = chrono::Utc::now();
    let play = |id: &str, title: &str, at| {
        cat.record_play_event(&crate::library::PlayEventRecord {
            track: crate::library::Track {
                id: format!("{id}:track"),
                album_id: id.into(),
                album: title.into(),
                album_artist: "Album Artist".into(),
                artwork_url: "https://example.org/cover.jpg".into(),
                ..Default::default()
            },
            zone_id: "studio".into(),
            source_context: crate::library::PlayContext::Manual,
            started_at: at,
            played_at: at,
            listened_sec: 120,
            duration_sec: 120,
            outcome: crate::library::PlayOutcome::Completed,
        });
    };
    let old = now - chrono::Duration::days(400);
    for i in 0..25 {
        play(&format!("local:{i}"), "Old", old);
    }
    for _ in 0..100 {
        play("qobuz:repeat", "Earlier title", now);
    }
    play("local:23", "Replayed", now);
    play("qobuz:repeat", "Latest title", now);
    play("  ", "No album", now);
    play(
        "local:backdated",
        "Inserted last, played first",
        old - chrono::Duration::days(1),
    );

    let shelf = json_body(send(&app, Method::GET, uri, "").await).await;
    let items = shelf["items"].as_array().unwrap();
    assert_eq!(items.len(), 24);
    assert_eq!(items[0]["id"], "qobuz:repeat");
    assert_eq!(items[0]["sourceType"], "remote");
    assert_eq!(items[0]["title"], "Latest title");
    assert_eq!(items[0]["artist"], "Album Artist");
    assert_eq!(
        items[0]["artworkUrl"], "",
        "a legacy URL is not provider provenance"
    );
    assert_eq!(items[1]["id"], "local:23");
    assert_eq!(items[2]["id"], "local:24");
    assert_eq!(items[3]["id"], "local:22");
    assert_eq!(items[23]["id"], "local:2");

    let limited = json_body(send(&app, Method::GET, &format!("{uri}?limit=2"), "").await).await;
    assert_eq!(limited["items"].as_array().unwrap(), &items[..2]);
}

#[tokio::test]
async fn manual_play_only_notifies_for_an_inserted_event() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let mut events = state.manager.subscribe();
    cat.record_play(&crate::library::Track::default());
    assert!(events.is_empty());
    cat.record_play(&crate::library::Track {
        id: "local:t1".into(),
        ..Default::default()
    });
    let event = events.try_recv().unwrap();
    assert_eq!(event.event_type, "history.updated");
    assert_eq!(event.data, serde_json::json!({}));
    assert!(events.is_empty());
}

#[tokio::test]
async fn invalid_filters_never_return_unfiltered_pages() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    for path in [
        "library/albums?query=artist",
        "library/albums?groupVersions=1",
        "library/albums?sort=quality",
        "library/tracks?dir=up",
        "library/genres?includeUnavailable=yes",
        "library/artists?source=streaming",
        "library/history?zone_id=studio",
        "library/stats?days=-1",
        "library/heavy-rotation?days=abc",
        "discover?genre_ids=3",
        "discover/shelves/new?genreIds=3,abc",
        "search?query=artist",
        "qobuz/search?query=artist",
        "library/search?query=artist",
    ] {
        let uri = format!("/api/v2/{path}");
        let resp = send(&app, Method::GET, &uri, "").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(json_body(resp).await["error"]["code"], "INVALID_REQUEST");
    }
}

#[tokio::test]
async fn invalid_paging_returns_json_before_provider_or_resource_lookup() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    for (path, max) in [
        ("library/albums", 500),
        ("library/tracks", 1000),
        ("library/artists", 1000),
        ("library/genres", 500),
        ("library/heavy-rotation", 100),
        ("library/recently-played", 100),
        ("library/history", 200),
        ("library/stats", 100),
        ("library/search", 50),
        ("search", 50),
        ("daily-picks", 24),
        ("releases/for-you", 50),
        ("releases/popular", 50),
        ("qobuz/search", 100),
        ("qobuz/artist", 200),
        ("discover/shelves/new", 100),
        ("albums/1/similar", 50),
        ("artists/1/similar", 50),
        ("artists/similar?name=test", 50),
        ("tracks/1/similar", 50),
        ("tracks/1/suggestions", 50),
        ("playlists/1/suggestions", 30),
        ("radio/stations", 100),
        ("radio/nearby?country=CA", 100),
    ] {
        let separator = if path.contains('?') { '&' } else { '?' };
        for query in [
            "limit=",
            "limit=0",
            "limit=-1",
            "limit=x",
            &format!("limit={}", max + 1),
            "offset=-1",
            "offset=x",
            "offset=18446744073709551616",
        ] {
            let uri = format!("/api/v2/{path}{separator}{query}");
            let response = send(&app, Method::GET, &uri, "").await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                json_body(response).await["error"]["code"],
                "INVALID_REQUEST",
                "{uri}"
            );
        }
    }
    for limit in ["0", "51", "-1", "null", r#""x""#] {
        let body = format!(r#"{{"kind":"track","id":"1","limit":{limit}}}"#);
        let response = send(&app, Method::POST, "/api/v2/radio/preview", &body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            json_body(response).await["error"]["code"],
            "INVALID_REQUEST"
        );
    }
}

#[tokio::test]
async fn recently_played_defaults_and_inclusive_limit_bounds() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(state);
    for i in 0..101 {
        cat.record_play(&crate::library::Track {
            id: format!("local:t{i}"),
            album_id: format!("local:a{i}"),
            ..Default::default()
        });
    }
    for (query, expected) in [("", 24), ("?limit=1", 1), ("?limit=100", 100)] {
        let uri = format!("/api/v2/library/recently-played{query}");
        let shelf = json_body(send(&app, Method::GET, &uri, "").await).await;
        assert_eq!(shelf["items"].as_array().unwrap().len(), expected, "{uri}");
    }
}

#[tokio::test]
async fn history_and_stats_endpoints_filter_and_validate() {
    let cat = Catalog::open(":memory:", vec![]).unwrap();
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let now = chrono::Utc::now();
    let tr = crate::library::Track {
        id: "qobuz:777".into(),
        album_id: "qobuz:alb777".into(),
        source: "qobuz".into(),
        provider: "qobuz".into(),
        title: "Midnight City".into(),
        artist: "M83".into(),
        album: "Hurry Up, We're Dreaming".into(),
        duration_sec: 243,
        ..Default::default()
    };
    state
        .catalog
        .record_play_event(&crate::library::PlayEventRecord {
            track: tr.clone(),
            zone_id: "studio".into(),
            source_context: crate::library::PlayContext::Manual,
            started_at: now - chrono::Duration::seconds(243),
            played_at: now,
            listened_sec: 240,
            duration_sec: 243,
            outcome: crate::library::PlayOutcome::Completed,
        });
    state
        .catalog
        .record_play_event(&crate::library::PlayEventRecord {
            track: tr,
            zone_id: "studio".into(),
            source_context: crate::library::PlayContext::Radio,
            started_at: now - chrono::Duration::seconds(10),
            played_at: now,
            listened_sec: 10,
            duration_sec: 243,
            outcome: crate::library::PlayOutcome::Skipped,
        });

    let app = build_router(state);

    let all = json_body(send(&app, Method::GET, "/api/v2/library/history", "").await).await;
    assert_eq!(all["total"], 2);
    assert_eq!(all["items"].as_array().unwrap().len(), 2);

    let skipped = json_body(
        send(
            &app,
            Method::GET,
            "/api/v2/library/history?outcome=skipped&zoneId=studio",
            "",
        )
        .await,
    )
    .await;
    assert_eq!(skipped["total"], 1);
    assert_eq!(skipped["items"][0]["outcome"], "skipped");
    assert_eq!(skipped["items"][0]["sourceContext"], "radio");

    let bad = send(
        &app,
        Method::GET,
        "/api/v2/library/history?outcome=bogus",
        "",
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let stats = json_body(send(&app, Method::GET, "/api/v2/library/stats?days=30", "").await).await;
    assert_eq!(stats["totalPlays"], 1);
    assert_eq!(stats["totalSkips"], 1);
    assert_eq!(stats["totalListenedSec"], 250);
    assert_eq!(stats["topArtists"][0]["artist"], "M83");
}

fn seed_radio_test_catalog(cat: &Arc<Catalog>) {
    let tracks_data = [
        (
            "local:a1",
            "local:t1",
            "Miles Davis",
            "Kind of Blue",
            "So What",
            "Jazz",
        ),
        (
            "local:a2",
            "local:t2",
            "Bill Evans",
            "Sunday",
            "Gloria's Step",
            "Jazz",
        ),
        (
            "local:a3",
            "local:t3",
            "John Coltrane",
            "Blue Train",
            "Blue Train",
            "Jazz",
        ),
    ];
    for (aid, tid, artist, album_title, title, genre) in tracks_data {
        let alb = crate::library::Album {
            id: aid.into(),
            source: crate::library::SOURCE_LOCAL.into(),
            source_type: crate::library::SOURCE_TYPE_LOCAL.into(),
            provider: crate::library::SOURCE_LOCAL.into(),
            external_id: aid.into(),
            title: album_title.into(),
            artist: artist.into(),
            genre: genre.into(),
            available: true,
            ..Default::default()
        };
        let tr = crate::library::Track {
            id: tid.into(),
            album_id: aid.into(),
            source: crate::library::SOURCE_LOCAL.into(),
            source_type: crate::library::SOURCE_TYPE_LOCAL.into(),
            provider: crate::library::SOURCE_LOCAL.into(),
            external_id: tid.into(),
            title: title.into(),
            artist: artist.into(),
            album_artist: artist.into(),
            album: album_title.into(),
            genre: genre.into(),
            duration_sec: 240,
            available: true,
            ..Default::default()
        };
        cat.store()
            .upsert_album_with_tracks(&alb, std::slice::from_ref(&tr))
            .unwrap();
    }
}

#[tokio::test]
async fn mix_queue_source_resolves_preview_in_order_and_preserves_context() {
    let cat = Catalog::new_in_memory(vec![]);
    seed_radio_test_catalog(&cat);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(Arc::clone(&state));
    let (zone_id, _, ack) = register_ack_player(&app, &state.players, "Mix Test", "mix_1").await;
    let queue = format!("/api/v2/zones/{zone_id}/queue");
    let source = r#"{"source":{"type":"mix","mixId":" miles-davis:1 "},"startIndex":1}"#;
    let unavailable = send_loopback(&app, Method::PUT, &queue, source).await;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        json_body(unavailable).await["error"]["code"],
        "MIX_UNAVAILABLE"
    );

    let tmp = tempfile::tempdir().unwrap();
    state.set_recommend(crate::recommend::RecommendService::new(
        cat,
        None,
        tmp.path().join("rec"),
        state.shutdown.clone(),
    ));
    // A bare id remains playable after its daily shelf rotates out.
    let preview = json_body(send(&app, Method::GET, "/api/v2/mixes/miles-davis:1", "").await).await;
    let tracks = preview["tracks"].as_array().unwrap();
    assert!(tracks.len() > 1);
    let replaced = json_body(send_loopback(&app, Method::PUT, &queue, source).await).await;
    assert_eq!(replaced["currentIndex"], 1);
    assert_eq!(replaced["queue"].as_array().unwrap().len(), tracks.len());
    for (item, track) in replaced["queue"].as_array().unwrap().iter().zip(tracks) {
        assert_eq!(item["track"]["id"], track["id"]);
        assert_eq!(item["sourceContext"], "radio");
    }
    for (id, status) in [
        (" ", StatusCode::BAD_REQUEST),
        ("expired", StatusCode::NOT_FOUND),
        ("gone-artist:1", StatusCode::NOT_FOUND),
    ] {
        let res = send_loopback(
            &app,
            Method::PUT,
            &queue,
            &source.replace("miles-davis:1", id),
        )
        .await;
        assert_eq!(res.status(), status);
        if status == StatusCode::NOT_FOUND {
            assert_eq!(json_body(res).await["error"]["code"], "MIX_NOT_FOUND");
        }
    }
    for (position, start) in [("next", 2), ("end", tracks.len() * 2)] {
        let req = serde_json::json!({"source":{"type":"mix","mixId":"miles-davis:1"},"position":position,"autoplay":false});
        let added = json_body(
            send_loopback(
                &app,
                Method::POST,
                &format!("{queue}/items"),
                &req.to_string(),
            )
            .await,
        )
        .await;
        assert_eq!(added["currentItemId"], replaced["currentItemId"]);
        for (i, track) in tracks.iter().enumerate() {
            assert_eq!(added["queue"][start + i]["track"]["id"], track["id"]);
            assert_eq!(added["queue"][start + i]["sourceContext"], "radio");
        }
    }
    ack.abort();
}

#[tokio::test]
async fn radio_preview_rejects_account_switch() {
    assert_radio_account_change(false).await;
}

#[tokio::test]
async fn radio_start_rejects_invalidated_session_without_generation_change() {
    assert_radio_account_change(true).await;
}

async fn assert_radio_account_change(reject: bool) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        app_id: "test_app".into(),
        auth_token: "first".into(),
        ..Default::default()
    });
    let generation = qb.auth_gen();
    let cat = Catalog::new_in_memory(vec![]);
    seed_radio_test_catalog(&cat);
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(cat, Some(Arc::clone(&qb)), mgr, None, String::new());
    let app = build_router(Arc::clone(&state));
    let (zone_id, _, ack) =
        register_ack_player(&app, &state.players, "Radio Test", "radio_account").await;

    // The first account supplies the seed label. Only local tracks survive the
    // second lookup, so checking the final track sources alone isn't enough.
    let provider_state = Arc::clone(&state);
    let provider = Router::new()
        .route(
            "/track/get",
            get(|| async {
                Json(serde_json::json!({"id": 42, "title": "First account seed", "duration": 180}))
            }),
        )
        .route(
            "/album/get",
            get(move || {
                let state = Arc::clone(&provider_state);
                async move {
                    if reject {
                        StatusCode::UNAUTHORIZED
                    } else {
                        let _guard = state.qobuz_playlist_lock.try_lock().unwrap();
                        state
                            .qobuz
                            .as_ref()
                            .unwrap()
                            .set_credentials("", "", "second");
                        StatusCode::NOT_FOUND
                    }
                }
            }),
        );
    let srv = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let zone = format!("/api/v2/zones/{zone_id}");
    let path = if reject {
        format!("{zone}/radio")
    } else {
        "/api/v2/radio/preview".into()
    };
    let response = send_loopback(
        &app,
        Method::POST,
        &path,
        r#"{"kind":"track","id":"qobuz:42","candidateAlbumIds":["local:a2","qobuz:remote"]}"#,
    )
    .await;
    assert_eq!(qb.auth_gen() == generation, reject);
    assert_eq!(qb.is_connected(), !reject);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let snapshot = json_body(send_loopback(&app, Method::GET, &zone, "").await).await;
    assert_eq!(snapshot["queue"], serde_json::json!([]));

    // A new offline request (or explicit local scope while connected) needs
    // neither authentication nor the publication lock.
    let _guard = state.qobuz_playlist_lock.lock().await;
    let body = if reject {
        r#"{"kind":"track","id":"local:t1"}"#
    } else {
        r#"{"kind":"track","id":"local:t1","scope":"local"}"#
    };
    let local = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        send_loopback(&app, Method::POST, "/api/v2/radio/preview", body),
    )
    .await
    .unwrap();
    assert_eq!(local.status(), StatusCode::OK);
    if !reject {
        // A read-only preview must not queue behind an unrelated playlist sync.
        let preview = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            send_loopback(
                &app,
                Method::POST,
                "/api/v2/radio/preview",
                r#"{"kind":"track","id":"local:t1","candidateAlbumIds":["local:a2"]}"#,
            ),
        )
        .await
        .expect("preview waited for the playlist lock");
        assert_eq!(preview.status(), StatusCode::OK);
    }
    ack.abort();
    srv.abort();
}

#[tokio::test]
async fn radio_preview_and_zone_radio_endpoints_work_and_validate() {
    let cat = Catalog::open(":memory:", vec![]).unwrap();
    seed_radio_test_catalog(&cat);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());

    let app = build_router(Arc::clone(&state));

    // Register an auto-acking browser player zone
    let (zone_id, _token, ack_handle) =
        register_ack_player(&app, &state.players, "Radio Test", "radio_1").await;

    // 1. Validation errors
    let bad_kind = send_loopback(
        &app,
        Method::POST,
        "/api/v2/radio/preview",
        r#"{"kind":"playlist","id":"local:t1"}"#,
    )
    .await;
    assert_eq!(bad_kind.status(), StatusCode::BAD_REQUEST);

    let missing = send_loopback(
        &app,
        Method::POST,
        "/api/v2/radio/preview",
        r#"{"kind":"track","id":"local:missing"}"#,
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // 2. Preview Track Radio
    let preview = json_body(
        send_loopback(
            &app,
            Method::POST,
            "/api/v2/radio/preview",
            r#"{"kind":"track","id":"local:t1","limit":3,"scope":"local"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(preview["seedKind"], "track");
    assert_eq!(preview["seedTrackId"], "local:t1");
    assert_eq!(preview["tracks"][0]["id"], "local:t1");
    assert_eq!(preview["tracks"].as_array().unwrap().len(), 3);

    // 3. Start Zone Track Radio -> seed at index 0, queue populated
    let started = json_body(
        send_loopback(
            &app,
            Method::POST,
            &format!("/api/v2/zones/{zone_id}/radio"),
            r#"{"kind":"track","id":"local:t1","limit":3,"scope":"local"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(started["station"]["seedKind"], "track");
    assert_eq!(started["station"]["trackCount"], 3);
    assert_eq!(started["zone"]["currentIndex"], 0);
    assert_eq!(started["zone"]["queue"][0]["track"]["id"], "local:t1");

    // 4. Starting Track Radio again on the already-active seed keeps the same itemId playing seamlessly
    let first_item_id = started["zone"]["queue"][0]["itemId"]
        .as_str()
        .unwrap()
        .to_string();
    let seamless = json_body(
        send_loopback(
            &app,
            Method::POST,
            &format!("/api/v2/zones/{zone_id}/radio"),
            r#"{"kind":"track","id":"local:t1","limit":3,"scope":"local"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(seamless["zone"]["queue"][0]["itemId"], first_item_id);
    assert_eq!(seamless["zone"]["queue"].as_array().unwrap().len(), 3);

    ack_handle.abort();
}

#[tokio::test]
async fn unified_recommendations_endpoints_work_offline_and_validate_config() {
    use crate::recommend::RecommendService;

    let cat = Catalog::new_in_memory(vec![]);
    seed_test_catalog(&cat);

    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let tmp = tempfile::tempdir().unwrap();
    let rec = RecommendService::new(
        Arc::clone(&cat),
        None,
        tmp.path().join("rec"),
        state.shutdown.clone(),
    );
    state.set_recommend(rec);
    let app = build_router(state);

    // Status defaults to the enabled mini bundle (on by default; no bundle present yet)
    let st = json_body(send(&app, Method::GET, "/api/v2/recommendations/status", "").await).await;
    assert_eq!(st["enabled"], true);
    assert_eq!(st["variant"], "mini");
    assert_eq!(st["bundleReady"], false);

    // Invalid variant is rejected with 400
    let bad = send(
        &app,
        Method::PUT,
        "/api/v2/recommendations/config",
        r#"{"enabled":false,"variant":"huge"}"#,
    )
    .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Switching variant while disabled persists cleanly without network download
    let cfg = json_body(
        send(
            &app,
            Method::PUT,
            "/api/v2/recommendations/config",
            r#"{"enabled":false,"variant":"lite"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(cfg["enabled"], false);
    assert_eq!(cfg["variant"], "lite");

    // With no tacet-rec bundle loaded and no Qobuz connection, the unified shelves have no
    // candidate source and return empty cleanly (sonic acoustic generation was removed).
    let alb_sim = json_body(
        send(
            &app,
            Method::GET,
            "/api/v2/albums/local:a1/similar?limit=5",
            "",
        )
        .await,
    )
    .await;
    assert_eq!(alb_sim["items"].as_array().unwrap().len(), 0);
    assert_eq!(alb_sim["availableModes"], serde_json::json!(["smart"]));

    let art_sim = json_body(
        send(
            &app,
            Method::GET,
            "/api/v2/artists/similar?name=Test+Artist&limit=5",
            "",
        )
        .await,
    )
    .await;
    assert_eq!(art_sim["items"].as_array().unwrap().len(), 0);

    let tr_sim = json_body(
        send(
            &app,
            Method::GET,
            "/api/v2/tracks/local:t1/similar?limit=5",
            "",
        )
        .await,
    )
    .await;
    assert_eq!(tr_sim["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn playlists_crud_and_reorder() {
    let cat = Catalog::new_in_memory(vec![]);
    seed_test_catalog(&cat);

    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(state);

    let list0 = json_body(send(&app, Method::GET, "/api/v2/playlists", "").await).await;
    assert_eq!(list0["total"], 0);

    let create_res = send(
        &app,
        Method::POST,
        "/api/v2/playlists",
        r#"{
            "name": "Late Night Mix",
            "description": "Warm jazz & downtempo",
            "tracks": [
                {"trackId": "local:t1"},
                {"trackId": "local:missing", "title": "Lost Tape", "artist": "Ghost", "durationSec": 180},
                {"trackId": "qobuz:999", "title": "Cloud Track", "artist": "Qobuz Artist", "durationSec": 210, "artworkUrl": "https://example.test/art1.jpg"}
            ]
        }"#,
    )
    .await;
    assert_eq!(create_res.status(), StatusCode::CREATED);
    let created = json_body(create_res).await;
    let pl_id = created["id"].as_str().unwrap().to_string();
    assert!(pl_id.starts_with("local:"));
    assert_eq!(created["trackCount"], 3);
    assert_eq!(created["items"][0]["available"], true);
    assert_eq!(created["items"][1]["available"], false);
    assert_eq!(created["items"][2]["available"], false);
    assert_eq!(created["items"][2]["track"]["source"], "qobuz");

    let both_err = send(
        &app,
        Method::POST,
        &format!("/api/v2/playlists/{pl_id}/tracks"),
        r#"{"trackIds":["local:t2"],"tracks":[{"trackId":"local:t3"}]}"#,
    )
    .await;
    assert_eq!(both_err.status(), StatusCode::BAD_REQUEST);

    let patched = json_body(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/playlists/{pl_id}"),
            r#"{"name": "After Hours"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(patched["name"], "After Hours");
    assert_eq!(patched["description"], "Warm jazz & downtempo");

    let add1 = json_body(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/playlists/{pl_id}/tracks"),
            r#"{"trackIds": ["local:t1", "local:t2"]}"#,
        )
        .await,
    )
    .await;
    assert_eq!(add1["added"], 1);
    assert_eq!(add1["skipped"], 1);

    let last_item_id = add1["playlist"]["items"][3]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let moved = json_body(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/playlists/{pl_id}/tracks/{last_item_id}/move"),
            r#"{"toPosition": 0}"#,
        )
        .await,
    )
    .await;
    assert_eq!(moved["items"][0]["trackId"], "local:t2");
    assert_eq!(moved["items"][1]["trackId"], "local:t1");

    let removed_item = json_body(
        send(
            &app,
            Method::DELETE,
            &format!("/api/v2/playlists/{pl_id}/tracks/{last_item_id}"),
            "",
        )
        .await,
    )
    .await;
    assert_eq!(removed_item["trackCount"], 3);

    let del = send(
        &app,
        Method::DELETE,
        &format!("/api/v2/playlists/{pl_id}"),
        "",
    )
    .await;
    assert_eq!(del.status(), StatusCode::OK);
    let gone = send(&app, Method::GET, &format!("/api/v2/playlists/{pl_id}"), "").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn playlists_playback_skips_unavailable_and_updates_last_played() {
    let cat = Catalog::new_in_memory(vec![]);
    seed_test_catalog(&cat);

    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(Arc::clone(&state));

    let created = json_body(
        send_loopback(
            &app,
            Method::POST,
            "/api/v2/playlists",
            r#"{"name":"Mix","tracks":[{"trackId":"local:t2"},{"trackId":"local:missing","title":"Gone"},{"trackId":"local:t1"}]}"#,
        )
        .await,
    )
    .await;
    let pl_id = created["id"].as_str().unwrap().to_string();

    let (zone_id, _token, ack_handle) =
        register_ack_player(&app, &state.players, "Test Player", "pl-test-1").await;

    let play_snap = json_body(
        send_loopback(
            &app,
            Method::PUT,
            &format!("/api/v2/zones/{zone_id}/queue"),
            &serde_json::json!({
                "source": { "type": "playlist", "playlistId": pl_id },
                "startIndex": 2
            })
            .to_string(),
        )
        .await,
    )
    .await;
    assert_eq!(play_snap["queue"].as_array().unwrap().len(), 2);
    assert_eq!(play_snap["currentIndex"], 1);
    assert_eq!(play_snap["currentTrack"]["id"], "local:t1");

    let fetched = json_body(
        send_loopback(&app, Method::GET, &format!("/api/v2/playlists/{pl_id}"), "").await,
    )
    .await;
    assert!(fetched["lastPlayedAt"].is_string());

    ack_handle.abort();
}

#[expect(clippy::too_many_lines)]
async fn start_mock_qobuz_playlists_server() -> (
    String,
    Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::extract::Query;
    use std::sync::Mutex;

    let calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let tracks_state: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(vec![
        serde_json::json!({
            "playlist_track_id": 501,
            "id": 1001,
            "title": "Blue in Green",
            "duration": 337,
            "performer": { "id": 10, "name": "Miles Davis" },
            "album": { "id": "alb1", "title": "Kind of Blue", "artist": { "id": 10, "name": "Miles Davis" } }
        }),
    ]));

    let (c1, c2, c3, c4, c5) = (
        Arc::clone(&calls),
        Arc::clone(&calls),
        Arc::clone(&calls),
        Arc::clone(&calls),
        Arc::clone(&calls),
    );
    let (t_get, t_add) = (Arc::clone(&tracks_state), Arc::clone(&tracks_state));

    let mock_qobuz = Router::new()
        .route(
            "/playlist/getUserPlaylists",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let filter = q.get("filter").cloned().unwrap_or_default();
                async move {
                    let items = if filter == "owner" {
                        vec![serde_json::json!({ "id": 100, "name": "Qobuz Mix", "description": "Owned", "created_at": 1_700_000_000, "updated_at": 1_700_000_001 })]
                    } else {
                        vec![serde_json::json!({ "id": 200, "name": "Editorial Jazz", "description": "Curated", "created_at": 1_700_000_000, "updated_at": 1_700_000_001 })]
                    };
                    Json(serde_json::json!({ "playlists": { "total": items.len(), "items": items } }))
                }
            }),
        )
        .route(
            "/playlist/get",
            get(move || {
                let t = Arc::clone(&t_get);
                async move {
                    let items = t.lock().unwrap().clone();
                    Json(serde_json::json!({ "tracks": { "total": items.len(), "items": items } }))
                }
            }),
        )
        .route(
            "/playlist/update",
            post(move || {
                c1.lock().unwrap().push("update".into());
                async { Json(serde_json::json!({ "status": "success" })) }
            }),
        )
        .route(
            "/playlist/addTracks",
            post(move || {
                c2.lock().unwrap().push("addTracks".into());
                t_add.lock().unwrap().push(serde_json::json!({
                    "playlist_track_id": 502,
                    "id": 1002,
                    "title": "So What",
                    "duration": 562,
                    "performer": { "id": 10, "name": "Miles Davis" },
                    "album": { "id": "alb1", "title": "Kind of Blue", "artist": { "id": 10, "name": "Miles Davis" } }
                }));
                async { Json(serde_json::json!({ "status": "success" })) }
            }),
        )
        .route(
            "/playlist/updateTracksPosition",
            post(move |body: String| {
                c3.lock().unwrap().push(format!("move:{body}"));
                async { Json(serde_json::json!({ "status": "success" })) }
            }),
        )
        .route(
            "/playlist/deleteTracks",
            post(move || {
                c4.lock().unwrap().push("deleteTracks".into());
                async { Json(serde_json::json!({ "status": "success" })) }
            }),
        )
        .route(
            "/playlist/create",
            post(move || async { Json(serde_json::json!({ "id": 300 })) }),
        )
        .route(
            "/catalog/search",
            get(move || async {
                Json(serde_json::json!({
                    "albums": { "items": [] },
                    "tracks": { "items": [] },
                    "artists": { "items": [] }
                }))
            }),
        )
        .route(
            "/playlist/delete",
            post(move || {
                c5.lock().unwrap().push("delete".into());
                async { Json(serde_json::json!({ "status": "success" })) }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        axum::serve(listener, mock_qobuz).await.unwrap();
    });
    (format!("http://{addr}"), calls, srv)
}

#[tokio::test]
#[expect(clippy::too_many_lines)]
async fn qobuz_playlists_two_way_sync_and_copy_to_local() {
    let (base_url, calls, srv) = start_mock_qobuz_playlists_server().await;
    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url,
        app_id: "test_app".into(),
        app_secret: "test_secret".into(),
        auth_token: "test_token".into(),
        ..Default::default()
    });
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(Arc::clone(&cat), Some(qb), mgr, None, String::new());
    let app = build_router(state);

    let synced = json_body(send(&app, Method::POST, "/api/v2/playlists/sync", "").await).await;
    assert_eq!(synced["synced"], 2);
    assert_eq!(synced["total"], 2);

    let ro_err = send(
        &app,
        Method::PATCH,
        "/api/v2/playlists/qobuz:200",
        r#"{"name":"Nope"}"#,
    )
    .await;
    assert_eq!(ro_err.status(), StatusCode::BAD_REQUEST);

    let copy = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/playlists/qobuz:200/copy",
            r#"{"name":"My Jazz"}"#,
        )
        .await,
    )
    .await;
    assert!(copy["id"].as_str().unwrap().starts_with("local:"));
    assert_eq!(copy["isReadOnly"], false);
    assert_eq!(copy["trackCount"], 1);

    // Empty name must fail validation BEFORE calling Qobuz
    let bad_rename = send(
        &app,
        Method::PATCH,
        "/api/v2/playlists/qobuz:100",
        r#"{"name":"   "}"#,
    )
    .await;
    assert_eq!(bad_rename.status(), StatusCode::BAD_REQUEST);
    assert!(calls.lock().unwrap().is_empty());

    let _ = json_body(
        send(
            &app,
            Method::PATCH,
            "/api/v2/playlists/qobuz:100",
            r#"{"name":"Qobuz Renamed"}"#,
        )
        .await,
    )
    .await;
    let added = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/playlists/qobuz:100/tracks",
            r#"{"trackIds":["qobuz:1002"]}"#,
        )
        .await,
    )
    .await;
    assert_eq!(added["added"], 1);
    let second_item_id = added["playlist"]["items"][1]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Move UP: 1 -> 0 expects insert_before=0
    let moved_up = json_body(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/playlists/qobuz:100/tracks/{second_item_id}/move"),
            r#"{"toPosition":0}"#,
        )
        .await,
    )
    .await;
    assert_eq!(moved_up["items"][0]["trackId"], "qobuz:1002");

    // Move DOWN: 0 -> 1 expects insert_before=2 (pre-removal index!)
    let moved_down = json_body(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/playlists/qobuz:100/tracks/{second_item_id}/move"),
            r#"{"toPosition":1}"#,
        )
        .await,
    )
    .await;
    assert_eq!(moved_down["items"][1]["trackId"], "qobuz:1002");

    let _ = json_body(
        send(
            &app,
            Method::DELETE,
            &format!("/api/v2/playlists/qobuz:100/tracks/{second_item_id}"),
            "",
        )
        .await,
    )
    .await;
    let del = send(&app, Method::DELETE, "/api/v2/playlists/qobuz:100", "").await;
    assert_eq!(del.status(), StatusCode::OK);

    // 4. Create hybrid playlist with syncToQobuz=true: local-only track stays with notSynced=true!
    let hybrid = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/playlists",
            r#"{"name":"Hybrid Mix","syncToQobuz":true,"tracks":[{"trackId":"qobuz:1001","title":"Blue in Green","artist":"Miles Davis"},{"trackId":"local:vinyl-rip","title":"Private Bootleg","artist":"Unknown"}]}"#,
        )
        .await,
    )
    .await;
    assert_eq!(hybrid["source"], "qobuz");
    assert_eq!(hybrid["isReadOnly"], false);
    assert_eq!(hybrid["items"].as_array().unwrap().len(), 2);
    assert!(hybrid["items"][0].get("notSynced").is_none());
    assert_eq!(hybrid["items"][1]["notSynced"], true);

    // Toggle syncToQobuz=false: deletes from Qobuz and keeps both tracks locally
    let hybrid_id = hybrid["id"].as_str().unwrap().to_string();
    let unlinked = json_body(
        send(
            &app,
            Method::PATCH,
            &format!("/api/v2/playlists/{hybrid_id}"),
            r#"{"syncToQobuz":false}"#,
        )
        .await,
    )
    .await;
    assert_eq!(unlinked["source"], "local");
    assert_eq!(unlinked["items"].as_array().unwrap().len(), 2);
    assert!(unlinked["items"][1].get("notSynced").is_none());

    // Duplicate read-only Qobuz playlist with syncToQobuz=true -> editable Qobuz copy!
    let dup_qb = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/playlists/qobuz:200/copy",
            r#"{"name":"My Qobuz Jazz","syncToQobuz":true}"#,
        )
        .await,
    )
    .await;
    assert_eq!(dup_qb["source"], "qobuz");
    assert_eq!(dup_qb["isReadOnly"], false);

    let recorded = calls.lock().unwrap().clone();
    assert!(recorded.len() >= 6);
    assert_eq!(recorded[0], "update");
    assert_eq!(recorded[1], "addTracks");
    assert!(
        recorded[2].contains("insert_before=0"),
        "got {}",
        recorded[2]
    );
    assert!(
        recorded[3].contains("insert_before=2"),
        "got {}",
        recorded[3]
    );
    assert_eq!(recorded[4], "deleteTracks");
    assert_eq!(recorded[5], "delete");
    srv.abort();
}

#[tokio::test]
#[expect(clippy::too_many_lines)]
async fn qobuz_hybrid_sync_preserves_local_items_and_counts() {
    use axum::{Router, routing::get};
    use std::collections::HashMap;
    use std::sync::Mutex;

    // Mock Qobuz server supporting playlist create, addTracks, get (including ptid=0 case),
    // and simulating remote deletion.
    #[derive(Clone)]
    struct MockState {
        remote_tracks: Arc<Mutex<Vec<serde_json::Value>>>,
        include_playlist: Arc<Mutex<bool>>,
    }
    let ms = MockState {
        remote_tracks: Arc::new(Mutex::new(vec![])),
        include_playlist: Arc::new(Mutex::new(true)),
    };

    let ms_user = ms.clone();
    let ms_get = ms.clone();
    let ms_add = ms.clone();

    let mock_router = Router::new()
        .route(
            "/playlist/getUserPlaylists",
            get(move || {
                let inc = *ms_user.include_playlist.lock().unwrap();
                let items = if inc {
                    vec![serde_json::json!({
                        "id": 500,
                        "name": "Hybrid Set",
                        "description": "",
                        "owner": { "id": 77 },
                        "tracks_count": ms_user.remote_tracks.lock().unwrap().len(),
                        "created_at": 1_700_000_000,
                        "updated_at": 1_700_000_000
                    })]
                } else {
                    vec![]
                };
                async move {
                    Json(serde_json::json!({
                        "playlists": { "total": items.len(), "items": items }
                    }))
                }
            }),
        )
        .route(
            "/playlist/get",
            get(move || {
                let items = ms_get.remote_tracks.lock().unwrap().clone();
                async move {
                    Json(serde_json::json!({
                        "id": 500,
                        "name": "Hybrid Set",
                        "tracks": { "total": items.len(), "items": items }
                    }))
                }
            }),
        )
        .route(
            "/playlist/create",
            axum::routing::post(|| async {
                Json(serde_json::json!({ "id": 500, "name": "Hybrid Set" }))
            }),
        )
        .route(
            "/playlist/addTracks",
            axum::routing::post(
                move |axum::Form(q): axum::Form<HashMap<String, String>>| {
                    let tids = q.get("track_ids").cloned().unwrap_or_default();
                    let no_dup = q.get("no_duplicate").map(String::as_str) == Some("true");
                    let mut tracks = ms_add.remote_tracks.lock().unwrap();
                    for part in tids.split(',').filter(|s| !s.is_empty()) {
                        let tid: i64 = part.parse().unwrap_or(0);
                        if no_dup && tracks.iter().any(|t| t["id"].as_i64() == Some(tid)) {
                            continue;
                        }
                        let ptid = 9000 + tracks.len() as i64 + 1;
                        tracks.push(serde_json::json!({
                            "id": tid,
                            "playlist_track_id": ptid,
                            "title": format!("QTrack {tid}"),
                            "duration": 200,
                            "streamable": true,
                            "performer": { "id": 1, "name": "Artist" },
                            "album": { "id": "a1", "title": "Album", "artist": { "id": 1, "name": "Artist" } }
                        }));
                    }
                    async { Json(serde_json::json!({ "id": 500 })) }
                },
            ),
        )
        .route(
            "/track/search",
            get(|| async { Json(serde_json::json!({ "tracks": { "items": [] } })) }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url: format!("http://{addr}"),
        app_id: "test_app".into(),
        app_secret: "test_secret".into(),
        auth_token: "test_token".into(),
        ..Default::default()
    });
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(Arc::clone(&cat), Some(qb), mgr, None, String::new());
    let throttle_holder = Arc::clone(&state);
    let app = build_router(state);

    // 1. Create hybrid playlist [qobuz:101, local:bootleg, qobuz:102] with syncToQobuz=true.
    let created = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/playlists",
            r#"{"name":"Hybrid Set","syncToQobuz":true,"tracks":[
                {"trackId":"qobuz:101","title":"First","artist":"Artist"},
                {"trackId":"local:bootleg","title":"Bootleg","artist":"Unknown"},
                {"trackId":"qobuz:102","title":"Second","artist":"Artist"}
            ]}"#,
        )
        .await,
    )
    .await;
    let pl_id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["source"], "qobuz");
    assert_eq!(created["items"][1]["trackId"], "local:bootleg");
    assert_eq!(created["items"][1]["notSynced"], true);

    // 2. Add duplicate (qobuz:101) + new (qobuz:103): verify exact added=1, skipped=1!
    let add_res = json_body(
        send(
            &app,
            Method::POST,
            &format!("/api/v2/playlists/{pl_id}/tracks"),
            r#"{"trackIds":["qobuz:101","qobuz:103"]}"#,
        )
        .await,
    )
    .await;
    assert_eq!(add_res["added"], 1);
    assert_eq!(add_res["skipped"], 1);

    // 3. Interleaved local-only track stays anchored right after qobuz:101 across sync!
    let _ = json_body(send(&app, Method::POST, "/api/v2/playlists/sync", "").await).await;
    let after_sync =
        json_body(send(&app, Method::GET, &format!("/api/v2/playlists/{pl_id}"), "").await).await;
    let tids: Vec<&str> = after_sync["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["trackId"].as_str().unwrap())
        .collect();
    assert_eq!(
        tids,
        vec!["qobuz:101", "local:bootleg", "qobuz:102", "qobuz:103"]
    );

    // 4. Upfront validation rejects empty trackId without mutating Qobuz.
    let bad_add = send(
        &app,
        Method::POST,
        &format!("/api/v2/playlists/{pl_id}/tracks"),
        r#"{"trackIds":["qobuz:999",""]}"#,
    )
    .await;
    assert_eq!(bad_add.status(), StatusCode::BAD_REQUEST);

    // 5. Remote track with playlist_track_id == 0 does NOT duplicate on repeated syncs!
    {
        let mut rt = ms.remote_tracks.lock().unwrap();
        rt.push(serde_json::json!({
            "id": 204,
            "playlist_track_id": 0,
            "title": "Zero Ptid",
            "duration": 180,
            "streamable": true,
            "performer": { "id": 1, "name": "Artist" },
            "album": { "id": "a1", "title": "Album", "artist": { "id": 1, "name": "Artist" } }
        }));
    }
    // This test intentionally syncs twice back-to-back to prove idempotency;
    // clear the on-demand throttle before each request so both actually fetch.
    *throttle_holder.last_playlist_sync.lock().unwrap() = None;
    let _ = json_body(send(&app, Method::POST, "/api/v2/playlists/sync", "").await).await;
    *throttle_holder.last_playlist_sync.lock().unwrap() = None;
    let _ = json_body(send(&app, Method::POST, "/api/v2/playlists/sync", "").await).await;
    let after_zero =
        json_body(send(&app, Method::GET, &format!("/api/v2/playlists/{pl_id}"), "").await).await;
    assert_eq!(after_zero["items"].as_array().unwrap().len(), 5);

    // 6. Logout demotes hybrid playlist to local & preserves local:bootleg!
    let logout_res = send(&app, Method::DELETE, "/api/v2/qobuz/session", "").await;
    assert_eq!(logout_res.status(), StatusCode::OK);
    let after_logout =
        json_body(send(&app, Method::GET, &format!("/api/v2/playlists/{pl_id}"), "").await).await;
    assert_eq!(after_logout["source"], "local");
    assert_eq!(after_logout["items"].as_array().unwrap().len(), 1);
    assert_eq!(after_logout["items"][0]["trackId"], "local:bootleg");

    srv.abort();
}

#[tokio::test]
async fn playlists_suggestions_exclude_existing_and_validate_scope() {
    let cat = Catalog::new_in_memory(vec![]);
    seed_test_catalog(&cat);

    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(Arc::clone(&cat), None, mgr, None, String::new());
    let app = build_router(Arc::clone(&state));

    // Create a playlist containing only local:t1.
    let created = json_body(
        send(
            &app,
            Method::POST,
            "/api/v2/playlists",
            r#"{"name":"Seed","trackIds":["local:t1"]}"#,
        )
        .await,
    )
    .await;
    let pl_id = created["id"].as_str().unwrap().to_string();

    // 1. Suggestions exclude local:t1 (already in playlist) and return local candidates.
    let sugg = json_body(
        send(
            &app,
            Method::GET,
            &format!("/api/v2/playlists/{pl_id}/suggestions?limit=6&scope=local"),
            "",
        )
        .await,
    )
    .await;
    let tracks = sugg["tracks"].as_array().unwrap();
    assert!(!tracks.is_empty());
    assert!(tracks.iter().all(|t| t["id"].as_str() != Some("local:t1")));

    // 2. Explicit ?exclude= omits the requested track IDs (used by Refresh).
    let first_id = tracks[0]["id"].as_str().unwrap();
    let refreshed = json_body(
        send(
            &app,
            Method::GET,
            &format!(
                "/api/v2/playlists/{pl_id}/suggestions?limit=6&scope=local&exclude={first_id}"
            ),
            "",
        )
        .await,
    )
    .await;
    let refreshed_tracks = refreshed["tracks"].as_array().unwrap();
    assert!(
        refreshed_tracks
            .iter()
            .all(|t| t["id"].as_str() != Some(first_id))
    );

    // 3. scope=qobuz returns no local tracks (empty when Qobuz is not connected).
    let qobuz_only = json_body(
        send(
            &app,
            Method::GET,
            &format!("/api/v2/playlists/{pl_id}/suggestions?limit=6&scope=qobuz"),
            "",
        )
        .await,
    )
    .await;
    assert!(qobuz_only["tracks"].as_array().unwrap().is_empty());

    // Invalid scope returns 400.
    let bad_scope = send(
        &app,
        Method::GET,
        &format!("/api/v2/playlists/{pl_id}/suggestions?scope=invalid"),
        "",
    )
    .await;
    assert_eq!(bad_scope.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn groups_routes_wire_and_validate() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    // Empty list returns an empty array.
    let list = json_body(send(&app, Method::GET, "/api/v2/groups", "").await).await;
    assert!(list["groups"].as_array().unwrap().is_empty());

    // Creating with fewer than two zones is a bad request.
    let few = send(
        &app,
        Method::POST,
        "/api/v2/groups",
        r#"{"memberZoneIds":["only-one"]}"#,
    )
    .await;
    assert_eq!(few.status(), StatusCode::BAD_REQUEST);

    // Creating with an unknown zone reports ZONE_NOT_FOUND.
    let unknown = send(
        &app,
        Method::POST,
        "/api/v2/groups",
        r#"{"memberZoneIds":["a","b"]}"#,
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let body = json_body(unknown).await;
    assert_eq!(body["error"]["code"], "ZONE_NOT_FOUND");

    // Unknown group lookups and deletes are 404 GROUP_NOT_FOUND.
    let get404 = send(&app, Method::GET, "/api/v2/groups/nope", "").await;
    assert_eq!(get404.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(get404).await["error"]["code"], "GROUP_NOT_FOUND");
    let del404 = send(&app, Method::DELETE, "/api/v2/groups/nope", "").await;
    assert_eq!(del404.status(), StatusCode::NOT_FOUND);

    // Unknown-field payloads are rejected (strict JSON).
    let strict = send(
        &app,
        Method::POST,
        "/api/v2/groups",
        r#"{"memberZoneIds":["a","b"],"bogus":1}"#,
    )
    .await;
    assert_eq!(strict.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn group_create_rejects_private_member_for_remote_peer() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Private Dev", "priv_grp").await;
    let set = send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"private":true}"#,
    )
    .await;
    assert_eq!(set.status(), StatusCode::OK);

    // A remote peer that is not the owner may not build a group around a private
    // zone; the access guard rejects before any group is formed (the group routes
    // are not covered by the zone router guard, so they enforce it themselves).
    let resp = send(
        &app,
        Method::POST,
        "/api/v2/groups",
        &format!(r#"{{"memberZoneIds":["{zone_id}"]}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(json_body(resp).await["error"]["code"], "ZONE_PRIVATE");
}

#[tokio::test]
async fn saved_renderers_list_and_forget_by_url_even_when_offline() {
    let cat = Catalog::new_in_memory(vec![]);
    // Seed two saved manual URLs; neither device is reachable, so neither is a
    // zone. They must still be listable and removable — that is the whole point.
    let urls = vec![
        "http://192.168.68.71:51786/description.xml".to_string(),
        "http://192.168.68.71:60690/description.xml".to_string(),
    ];
    cat.set_pref(
        crate::library::PREF_MANUAL_RENDERERS,
        &serde_json::to_string(&urls).unwrap(),
    )
    .unwrap();
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        Arc::clone(&cat),
        None,
        mgr,
        None,
        String::new(),
    ));

    let list = json_body(send_loopback(&app, Method::GET, "/api/v2/zones/connect", "").await).await;
    let saved = list["savedRenderers"].as_array().unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0]["url"], urls[0]);
    assert!(saved[0]["zoneId"].is_null(), "offline renderer has no zone");

    // Forgetting by URL removes exactly that entry.
    let forgot = send_loopback(
        &app,
        Method::DELETE,
        "/api/v2/zones/connect",
        &format!(r#"{{"url":"{}"}}"#, urls[0]),
    )
    .await;
    assert_eq!(forgot.status(), StatusCode::OK);
    let body = json_body(forgot).await;
    assert_eq!(body["forgot"], urls[0]);
    let saved = body["savedRenderers"].as_array().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["url"], urls[1]);
    // Persisted, not just in-memory.
    let stored: Vec<String> = serde_json::from_str(
        &cat.get_pref(crate::library::PREF_MANUAL_RENDERERS)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stored, vec![urls[1].clone()]);

    // Forgetting an unknown URL is 404.
    let missing = send_loopback(
        &app,
        Method::DELETE,
        "/api/v2/zones/connect",
        &format!(r#"{{"url":"{}"}}"#, urls[0]),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        json_body(missing).await["error"]["code"],
        "RENDERER_NOT_FOUND"
    );
}

#[tokio::test]
async fn saved_renderers_are_host_only() {
    let cat = Catalog::new_in_memory(vec![]);
    cat.set_pref(
        crate::library::PREF_MANUAL_RENDERERS,
        &serde_json::to_string(&vec!["http://10.0.0.5:49152/description.xml".to_string()]).unwrap(),
    )
    .unwrap();
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        Arc::clone(&cat),
        None,
        mgr,
        None,
        String::new(),
    ));

    // Like hidden devices, saved connections are the host's business only.
    let list = send(&app, Method::GET, "/api/v2/zones/connect", "").await;
    assert_eq!(list.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        json_body(list).await["error"]["code"],
        "DEVICE_FLAGS_LOCAL_ONLY"
    );
    let del = send(
        &app,
        Method::DELETE,
        "/api/v2/zones/connect",
        r#"{"url":"http://10.0.0.5:49152/description.xml"}"#,
    )
    .await;
    assert_eq!(del.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn group_patch_unknown_group_is_404() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);

    // PATCH on a missing group is GROUP_NOT_FOUND, mirroring GET/DELETE.
    let resp = send(
        &app,
        Method::PATCH,
        "/api/v2/groups/nope",
        r#"{"addZoneIds":["a"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(resp).await["error"]["code"], "GROUP_NOT_FOUND");

    // Unknown fields are rejected like the other group routes.
    let strict = send(&app, Method::PATCH, "/api/v2/groups/nope", r#"{"bogus":1}"#).await;
    assert_eq!(strict.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn group_patch_guards_private_leader_like_delete() {
    let cat = Catalog::new_in_memory(vec![]);
    // Register the device on a throwaway router so we learn its zone id, then
    // flag it private; the real app below shares the same catalog + manager.
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let zone_id = {
        let app = build_router(AppState::new(
            Arc::clone(&cat),
            None,
            Arc::clone(&mgr),
            None,
            String::new(),
        ));
        let (zone_id, dev, _token) = register_device(&app, "Private Dev", "priv_patch").await;
        let set = send_loopback(
            &app,
            Method::PATCH,
            &format!("/api/v2/devices/{dev}"),
            r#"{"private":true}"#,
        )
        .await;
        assert_eq!(set.status(), StatusCode::OK);
        zone_id
    };

    // Seed a persisted group led by the private zone (with a second, plain member
    // so it is a valid two-zone group) without needing a live Songcast join. The
    // pref must exist before AppState::new, which loads groups on construction.
    let seeded = serde_json::json!([{
        "id": "songcast:seeded",
        "name": "Seeded",
        "technology": "songcast",
        "leaderZoneId": zone_id,
        "members": [
            { "zoneId": zone_id, "deviceIdentity": zone_id, "name": "Private Dev", "leader": true },
            { "zoneId": "other", "deviceIdentity": "other", "name": "Other", "leader": false }
        ]
    }]);
    cat.set_pref(crate::library::PREF_GROUPS, &seeded.to_string())
        .unwrap();
    let app = build_router(AppState::new(
        Arc::clone(&cat),
        None,
        Arc::clone(&mgr),
        None,
        String::new(),
    ));

    // The group is listed (ids are enumerable), but a remote non-owner peer must
    // not be able to edit it — the private leader blocks the whole group, exactly
    // as delete_group does for its members.
    let list = json_body(send(&app, Method::GET, "/api/v2/groups", "").await).await;
    assert_eq!(list["groups"][0]["id"], "songcast:seeded");

    for (label, body) in [
        ("add", r#"{"addZoneIds":["peer-speaker"]}"#),
        ("remove", r#"{"removeZoneIds":["other"]}"#),
        ("rename", r#"{"name":"Hijacked"}"#),
    ] {
        let resp = send(&app, Method::PATCH, "/api/v2/groups/songcast:seeded", body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{label}");
        assert_eq!(
            json_body(resp).await["error"]["code"],
            "ZONE_PRIVATE",
            "{label}"
        );
    }
    // Nothing changed.
    let after =
        json_body(send(&app, Method::GET, "/api/v2/groups/songcast:seeded", "").await).await;
    assert_eq!(after["group"]["name"], "Seeded");
    assert_eq!(after["group"]["members"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn group_patch_rejects_removing_the_leader_before_any_side_effect() {
    let cat = Catalog::new_in_memory(vec![]);
    // Pref must exist before AppState::new, which loads groups on construction.
    let seeded = serde_json::json!([{
        "id": "songcast:seeded",
        "name": "Seeded",
        "technology": "songcast",
        "leaderZoneId": "leader",
        "members": [
            { "zoneId": "leader", "deviceIdentity": "leader", "name": "Leader", "leader": true },
            { "zoneId": "follower", "deviceIdentity": "follower", "name": "Follower", "leader": false }
        ]
    }]);
    cat.set_pref(crate::library::PREF_GROUPS, &seeded.to_string())
        .unwrap();
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        Arc::clone(&cat),
        None,
        mgr,
        None,
        String::new(),
    ));

    // Asking to remove the leader is rejected up front (400) rather than after
    // the additions in the same request have already been applied.
    let resp = send_loopback(
        &app,
        Method::PATCH,
        "/api/v2/groups/songcast:seeded",
        r#"{"addZoneIds":["new-speaker"],"removeZoneIds":["leader"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let after =
        json_body(send(&app, Method::GET, "/api/v2/groups/songcast:seeded", "").await).await;
    assert_eq!(after["group"]["members"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn group_create_rejects_hidden_member() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(cat, None, mgr, None, String::new());
    let app = build_router(state);
    let (zone_id, dev, _token) = register_device(&app, "Hidden Dev", "hide_grp").await;
    let set = send_loopback(
        &app,
        Method::PATCH,
        &format!("/api/v2/devices/{dev}"),
        r#"{"hidden":true}"#,
    )
    .await;
    assert_eq!(set.status(), StatusCode::OK);

    // Hidden zones are not-found to every peer, owner included, matching the
    // zone router guard — so a group may not be built around one.
    let resp = send_loopback(
        &app,
        Method::POST,
        "/api/v2/groups",
        &format!(r#"{{"memberZoneIds":["{zone_id}"]}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(resp).await["error"]["code"], "ZONE_NOT_FOUND");
}

#[tokio::test]
async fn playlist_sync_endpoint_throttles_repeated_visits() {
    let (base_url, _calls, _srv) = start_mock_qobuz_playlists_server().await;
    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url,
        app_id: "test_app".into(),
        app_secret: "test_secret".into(),
        auth_token: "test_token".into(),
        ..Default::default()
    });
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(cat, Some(qb), mgr, None, String::new());
    let app = build_router(state);

    // First visit fetches from Qobuz.
    let first = json_body(send(&app, Method::POST, "/api/v2/playlists/sync", "").await).await;
    assert_eq!(first["synced"], 2);
    assert_eq!(first["total"], 2);
    assert!(first["error"].is_null());

    // An immediate second visit is throttled: locally stored playlists come back
    // with synced=0 instead of re-fetching (a re-fetch would report synced=2).
    let second = json_body(send(&app, Method::POST, "/api/v2/playlists/sync", "").await).await;
    assert_eq!(second["synced"], 0);
    assert_eq!(second["total"], 2);
}

#[tokio::test]
#[expect(clippy::too_many_lines)]
async fn remote_qobuz_playlist_source_streams_without_local_import() {
    use axum::routing::get;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    // A missing row and a restricted row precede two playable tracks.
    let mock = axum::Router::new().route(
        "/playlist/get",
        get(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async {
                axum::Json(serde_json::json!({
                    "name": "Public Mix",
                    "tracks": {"total": 4, "items": [
                        null,
                        {"playlist_track_id": 10, "id": 900, "title": "Blocked", "streamable": false},
                        {"playlist_track_id": 11, "id": 901, "title": "Remote One", "duration": 200,
                         "artist": {"id": 5, "name": "Remote Artist"},
                         "album": {"id": "a1", "title": "Remote Album"}},
                        {"playlist_track_id": 12, "id": 902, "title": "Remote Two", "duration": 180,
                         "artist": {"id": 5, "name": "Remote Artist"},
                         "album": {"id": "a1", "title": "Remote Album"}},
                    ]}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url: format!("http://{addr}"),
        app_id: "100".into(),
        app_secret: "sec".into(),
        auth_token: "tok".into(),
        cache: Some(
            crate::cache::Cache::open(":memory:", crate::cache::CacheOptions::default()).unwrap(),
        ),
        ..Default::default()
    });
    let state = AppState::new(cat.clone(), Some(qb), mgr, None, String::new());
    let players = Arc::clone(&state.players);
    let app = build_router(state);

    let (zone_id, token, ack_handle) =
        register_ack_player(&app, &players, "Desk", "desk_remote_pl").await;

    let path = "/api/v2/qobuz/playlists/777";
    let opens =
        futures_util::future::join_all((0..4).map(|_| send(&app, Method::GET, path, ""))).await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let mut revision = None;
    for response in opens {
        let detail = json_body(response).await;
        assert_eq!(detail["items"].as_array().unwrap().len(), 4);
        assert_eq!(detail["items"][1]["trackId"], "qobuz:900");
        assert_eq!(detail["items"][0]["available"], false);
        assert_eq!(detail["items"][1]["available"], false);
        assert_eq!(detail["items"][2]["available"], true);
        let rev = detail["snapshotRevision"].as_str().unwrap().to_owned();
        assert_eq!(revision.get_or_insert(rev.clone()), &rev);
    }
    let source =
        serde_json::json!({"type":"qobuzPlaylist","playlistId":777,"snapshotRevision":revision});
    let queue = format!("/api/v2/zones/{zone_id}/queue");
    for (body, expected) in [
        (
            r#"{"source":{"type":"playlist","playlistId":"qobuz:777"}}"#,
            StatusCode::NOT_FOUND,
        ),
        (
            r#"{"source":{"type":"qobuzPlaylist","playlistId":777}}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"source":{"type":"qobuzPlaylist","playlistId":777,"snapshotRevision":"wrong"}}"#,
            StatusCode::CONFLICT,
        ),
    ] {
        let response = send_owner(&app, Method::PUT, &queue, body, &token).await;
        assert_eq!(response.status(), expected);
        if expected == StatusCode::CONFLICT {
            assert_eq!(
                json_body(response).await["error"]["code"],
                "PLAYLIST_CHANGED"
            );
        }
    }
    // A mirror may exist at the same ID but must not replace the public rows.
    cat.replace_remote_playlists(
        "qobuz",
        &[crate::library::SyncedRemotePlaylist {
            external_id: "777".into(),
            name: "Mirror".into(),
            description: String::new(),
            artwork_url: String::new(),
            is_read_only: true,
            created_at: 1,
            updated_at: 1,
            items: vec![],
        }],
    )
    .unwrap();
    // The zone is private to its registered host peer; drive it with the
    // owner token like a web client would.
    let rep = send_owner(
        &app,
        Method::POST,
        &format!("/api/v2/zones/{zone_id}/queue/items"),
        &serde_json::json!({"source":source,"position":"end"}).to_string(),
        &token,
    )
    .await;
    let body =
        String::from_utf8_lossy(&to_bytes(rep.into_body(), usize::MAX).await.unwrap()).to_string();
    let z_json: serde_json::Value =
        serde_json::from_str(&body).unwrap_or_else(|_| panic!("enqueue failed: {body}"));
    let items = z_json["queue"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["track"]["title"], "Remote One");
    assert_eq!(items[1]["track"]["title"], "Remote Two");

    let snapshot = json_body(
        send_owner(
            &app,
            Method::PUT,
            &format!("/api/v2/zones/{zone_id}/queue"),
            &serde_json::json!({"source":source,"startIndex":3}).to_string(),
            &token,
        )
        .await,
    )
    .await;
    assert_eq!(snapshot["currentTrack"]["id"], "qobuz:902", "{snapshot}");
    assert_eq!(snapshot["currentIndex"], 1);

    let import = "/api/v2/playlists/import-qobuz";
    assert_eq!(
        send(&app, Method::POST, import, r#"{"playlistId":777}"#)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Method::POST,
            import,
            r#"{"playlistId":777,"snapshotRevision":"wrong"}"#
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    // The local playlist store cannot retain disabled positions.
    let body = serde_json::json!({"playlistId":777,"snapshotRevision":revision});
    assert_eq!(
        send(&app, Method::POST, import, &body.to_string())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    ack_handle.abort();
    srv.abort();
}

#[tokio::test]
async fn public_playlist_import_checks_expired_order_and_keeps_repeated_occurrences() {
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let mock = Router::new().route(
        "/playlist/get",
        get(move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move {
                let mut rows = [
                    serde_json::json!({"playlist_track_id":10,"id":42,"title":"one"}),
                    serde_json::json!({"playlist_track_id":11,"id":42,"title":"one"}),
                    serde_json::json!({"playlist_track_id":12,"id":43,"title":"two"}),
                ];
                if n > 0 {
                    rows.swap(1, 2);
                }
                Json(serde_json::json!({"name":"Ordered","tracks":{"total":3,"items":rows}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let clock = Arc::new(AtomicI64::new(1000));
    let now = clock.clone();
    let cache = crate::cache::Cache::open(
        ":memory:",
        crate::cache::CacheOptions {
            now_fn: Some(Arc::new(move || now.load(Ordering::SeqCst))),
            ..Default::default()
        },
    )
    .unwrap();
    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url: format!("http://{addr}"),
        app_id: "100".into(),
        auth_token: "tok".into(),
        cache: Some(cache),
        ..Default::default()
    });
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(cat.clone(), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        cat.clone(),
        Some(qb),
        mgr,
        None,
        String::new(),
    ));
    let path = "/api/v2/qobuz/playlists/77";
    let import = "/api/v2/playlists/import-qobuz";
    let request = |detail: &serde_json::Value| {
        serde_json::json!({"playlistId":77,"snapshotRevision":detail["snapshotRevision"]})
            .to_string()
    };
    let old = json_body(send(&app, Method::GET, path, "").await).await;
    clock.fetch_add(15 * 60_000, Ordering::SeqCst);
    let response = send(&app, Method::POST, import, &request(&old)).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(response).await["error"]["code"],
        "PLAYLIST_CHANGED"
    );
    assert!(cat.list_playlists().unwrap().is_empty());
    let fresh = json_body(send(&app, Method::GET, path, "").await).await;
    let response = send(&app, Method::POST, import, &request(&fresh)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let imported = json_body(response).await;
    let ids = imported["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["trackId"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["qobuz:42", "qobuz:43", "qobuz:42"]);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    srv.abort();
}

#[tokio::test]
async fn track_suggestions_without_recommendations_use_radio_except_for_qobuz() {
    let cat = Catalog::open(":memory:", vec![]).unwrap();
    seed_radio_test_catalog(&cat);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    let path = "/api/v2/tracks/local:t1/suggestions";
    for (query, effective) in [
        ("", "smart"),
        ("&mode=auto", "smart"),
        ("&mode=personalized", "personalized"),
        ("&mode=smart", "smart"),
    ] {
        let res = send(&app, Method::GET, &format!("{path}?limit=1{query}"), "").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = json_body(res).await;
        assert_eq!(body["effectiveMode"], effective);
        assert_eq!(body["availableModes"], serde_json::json!(["smart"]));
        assert_eq!(body["fallback"], true);
        assert_eq!(body["tracks"].as_array().unwrap().len(), 1);
        assert_ne!(body["tracks"][0]["id"], "local:t1");
    }
    for (uri, mode) in [
        (format!("{path}?mode=qobuz"), "qobuz"),
        ("/api/v2/tracks/missing/suggestions".into(), "smart"),
    ] {
        let res = send(&app, Method::GET, &uri, "").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            json_body(res).await,
            serde_json::json!({"tracks":[], "effectiveMode":mode, "availableModes":["smart"], "fallback":false})
        );
    }
    assert_eq!(
        send(&app, Method::GET, &format!("{path}?mode=bad"), "")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn unified_search_keeps_library_available_without_qobuz() {
    let cat = Catalog::new_in_memory(vec![]);
    cat.create_playlist("Miles", "", &[]).unwrap();
    cat.create_playlist("Miles Live", "", &[]).unwrap();
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    for tier in ["", "&tier=library", "&tier=all"] {
        let url = format!("/api/v2/search?q=+Miles+&limit=1{tier}");
        let resp = send(&app, Method::GET, &url, "").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = json_body(resp).await;
        assert_eq!(body["library"]["query"], "Miles");
        assert_eq!(body["library"]["playlists"].as_array().unwrap().len(), 1);
        assert_eq!(body.get("remote"), Some(&serde_json::Value::Null));
        assert!(body.get("remoteError").is_none());
    }
    let resp = send(&app, Method::GET, "/api/v2/search?tier=other", "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn track_suggestions_provider_failure_keeps_qobuz_strict() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&called);
    let mock = Router::new().fallback(move || async move {
        flag.store(true, Ordering::Relaxed);
        StatusCode::FORBIDDEN
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url: format!("http://{addr}"),
        app_id: "100".into(),
        app_secret: "sec".into(),
        auth_token: "tok".into(),
        ..Default::default()
    });
    let cat = Catalog::open(":memory:", vec![]).unwrap();
    seed_radio_test_catalog(&cat);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let state = AppState::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        mgr,
        None,
        String::new(),
    );
    let tmp = tempfile::tempdir().unwrap();
    state.set_recommend(RecommendService::new(
        cat,
        Some(qb),
        tmp.path().join("rec"),
        state.shutdown.clone(),
    ));
    let app = build_router(state);
    for (mode, fallback) in [("qobuz", false), ("smart", true)] {
        let uri = format!("/api/v2/tracks/local:t1/suggestions?mode={mode}");
        let res = send(&app, Method::GET, &uri, "").await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = json_body(res).await;
        assert!(called.load(Ordering::Relaxed));
        assert_eq!(
            body["availableModes"],
            serde_json::json!(["smart", "qobuz"])
        );
        assert_eq!(body["effectiveMode"], mode);
        assert_eq!(body["fallback"], fallback);
        assert_eq!(!body["tracks"].as_array().unwrap().is_empty(), fallback);
    }
    srv.abort();
}

async fn search_provider() -> (Arc<QobuzClient>, tokio::task::JoinHandle<()>) {
    use serde_json::json;
    let albums = json!({"items": [
        {"id":"duplicate", "title":"空", "artist":{"id": 1, "name":"Beyonce"}},
        {"id":"other", "title":"夜", "artist":{"id":1, "name":"Beyonce"}},
        {"id":"edition", "title":"空 (Deluxe)", "artist":{"id":1, "name":"Beyonce"}}
    ]});
    let releases = albums.clone();
    let mock = Router::new()
        .route("/catalog/search", get(move |axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String,String>>| async move {
            if q["query"] == "offline" {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            axum::Json(json!({
                "albums": albums,
                "artists":{"items":[{"id":1,"name":"Beyonce"},{"id":2,"name":"坂本龍一"}]},
                "tracks":{"items":[{"id":1,"title":"Renamed","isrc":"USAT21501950"},{"id":2,"title":"New"}]}
            })).into_response()
        }))
        .route("/playlist/search", get(|| async { axum::Json(json!({"playlists":{"items":[
            {"id":123,"name":"Synced"},{"id":456,"name":"Renamed"},{"id":789,"name":"New"}
        ]}})) }))
        .route("/artist/get", get(move || async move { axum::Json(json!({"id":1,"name":"Beyonce","albums":releases})) }))
        .route("/artist/search", get(|| async { axum::Json(json!({"artists":{"items":[{"id":1,"name":"Beyonce"}]}})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let qb = QobuzClient::new(crate::qobuz::Config {
        base_url: format!("http://{addr}"),
        app_id: "100".into(),
        app_secret: "sec".into(),
        auth_token: "tok".into(),
        ..Default::default()
    });
    (qb, srv)
}

#[tokio::test]
async fn unified_search_filters_before_limits_and_shares_discography_identity() {
    let (qb, srv) = search_provider().await;
    let cat = Catalog::new_in_memory(vec![]);
    for title in ["A", "空"] {
        let album = Album {
            id: format!("local:{title}"),
            title: title.into(),
            artist: "Beyoncé".into(),
            source: SOURCE_LOCAL.into(),
            available: true,
            ..Default::default()
        };
        let track = Track {
            id: format!("local:track{title}"),
            album_id: album.id.clone(),
            title: title.into(),
            artist: album.artist.clone(),
            isrc: if title == "空" {
                "USAT21501950".into()
            } else {
                String::new()
            },
            available: true,
            ..Default::default()
        };
        cat.store()
            .upsert_album_with_tracks(&album, &[track])
            .unwrap();
    }
    cat.import_remote_playlist("456", "My Import", "", "", &[])
        .unwrap();
    cat.replace_remote_playlists(
        "qobuz",
        &[crate::library::SyncedRemotePlaylist {
            external_id: "123".into(),
            name: "Synced".into(),
            description: String::new(),
            artwork_url: String::new(),
            is_read_only: true,
            created_at: 1,
            updated_at: 1,
            items: vec![],
        }],
    )
    .unwrap();
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, Some(qb), mgr, None, String::new()));
    let body =
        json_body(send(&app, Method::GET, "/api/v2/search?q=Beyonce&limit=1", "").await).await;
    assert_eq!(body["library"]["albums"][0]["title"], "A");
    assert_eq!(body["library"]["artists"][0]["name"], "Beyoncé");
    let remote = &body["remote"];
    assert_eq!(remote["albums"].as_array().unwrap().len(), 1);
    assert_eq!(remote["albums"][0]["title"], "夜");
    assert_eq!(remote["artists"][0]["id"], 2);
    assert_eq!(remote["tracks"][0]["id"], "qobuz:2");
    assert_eq!(remote["playlists"][0]["playlistId"], 789);
    for target in ["id=1", "name=Beyonc%C3%A9"] {
        let url = format!("/api/v2/qobuz/artist?{target}&additionalOnly=true&limit=2");
        let body = json_body(send(&app, Method::GET, &url, "").await).await;
        assert_eq!(body["albums"][0]["title"], "夜");
        assert_eq!(body["albums"][1]["title"], "空 (Deluxe)");
    }
    let body = json_body(send(&app, Method::GET, "/api/v2/search?q=offline", "").await).await;
    assert_eq!(body["library"]["query"], "offline");
    assert!(body["remote"].is_null());
    assert!(body["remoteError"].is_string());
    srv.abort();
}

#[tokio::test]
async fn artist_validates_and_respects_limits_without_catalog_index() {
    let (qb, srv) = search_provider().await;
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(
        Arc::clone(&cat),
        Some(qb),
        mgr,
        None,
        String::new(),
    ));
    cat.close();
    let path = "/api/v2/qobuz/artist?additionalOnly=true";
    assert_eq!(
        send(&app, Method::GET, path, "").await.status(),
        StatusCode::BAD_REQUEST
    );
    let resp = send(&app, Method::GET, &format!("{path}&id=1&limit=1"), "").await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let error = json_body(resp).await;
    assert_eq!(error["error"]["code"], "CATALOG_UNAVAILABLE");
    assert_eq!(error["error"]["retryable"], true);
    let resp = send(&app, Method::GET, "/api/v2/qobuz/artist?id=1&limit=1", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await["albums"].as_array().unwrap().len(), 1);
    srv.abort();
}

#[tokio::test]
async fn qobuz_login_never_reactivates_stale_favorites() {
    let mock = Router::new().route(
        "/user/login",
        axum::routing::post(|| async { axum::Json(serde_json::json!({"user": {}})) }),
    );
    let mock = mock.route(
        "/oauth/callback",
        axum::routing::get(|| async { axum::Json(serde_json::json!({"token": "third"})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let srv = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let qb = crate::qobuz::Client::new(crate::qobuz::Config {
        base_url,
        app_id: "test_app".into(),
        app_secret: "test_secret".into(),
        auth_token: "first".into(),
        ..Default::default()
    });
    qb.restore_credentials(crate::qobuz::PersistedCredentials {
        private_key: "test_key".into(),
        ..Default::default()
    });
    let cat = Catalog::new_in_memory(vec![]);
    cat.register_remote_source(qb.as_remote_source());
    let mgr = QueueManager::new(
        Arc::clone(&cat),
        Some(Arc::clone(&qb)),
        4320,
        StreamMode::Relay,
    );
    let state = AppState::new(Arc::clone(&cat), Some(qb), mgr, None, String::new());
    state
        .oauth_state
        .lock()
        .unwrap()
        .insert("state".into(), Instant::now());
    let app = build_router(state);
    let album = |id: &str| Album {
        id: format!("qobuz:{id}"),
        available: true,
        ..Default::default()
    };
    for albums in [
        vec![album("gone"), album("current")],
        vec![album("current")],
    ] {
        cat.store()
            .replace_provider("qobuz", "remote", &albums, &[], true)
            .unwrap();
    }
    for token in ["first", "second"] {
        let resp = send(
            &app,
            Method::POST,
            "/api/v2/qobuz/login",
            &format!(r#"{{"authToken":"{token}"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(!cat.album("qobuz:gone").unwrap().available);
        assert_eq!(
            cat.album("qobuz:current").unwrap().available,
            token == "first"
        );
    }
    cat.store()
        .replace_provider("qobuz", "remote", &[album("second")], &[], true)
        .unwrap();
    let callback = app
        .oneshot(
            Request::builder()
                .uri("/api/v2/qobuz/oauth/callback?state=state&code=code")
                .header(header::COOKIE, "tacet_oauth_state=state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(callback.status().is_redirection());
    assert!(!cat.has_album("qobuz:second"));
    srv.abort();
}

#[tokio::test]
async fn api_contract_framework_errors_keep_status_headers_and_envelope() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr, None, String::new()));
    for (method, path, status, code) in [
        (
            Method::GET,
            "/api/v2/playlists/x/suggestions?limit=no",
            400,
            "INVALID_REQUEST",
        ),
        (Method::GET, "/api/v2/groups/%FF", 400, "INVALID_REQUEST"),
        (Method::PATCH, "/api/v2/settings", 413, "PAYLOAD_TOO_LARGE"),
        (Method::POST, "/api/v2/settings", 405, "METHOD_NOT_ALLOWED"),
        (Method::GET, "/api/v2/missing", 404, "NOT_FOUND"),
    ] {
        let body = if status == 413 {
            Body::from(vec![0; 2 * 1024 * 1024 + 1])
        } else {
            Body::empty()
        };
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, "tauri://localhost")
            .extension(test_connect_info())
            .body(body)
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), status, "{path}");
        assert_eq!(
            resp.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "tauri://localhost"
        );
        if status == 405 {
            assert!(
                resp.headers()[header::ALLOW]
                    .to_str()
                    .unwrap()
                    .contains("PATCH")
            );
        }
        assert_eq!(
            resp.headers().get_all(header::CONTENT_TYPE).iter().count(),
            1
        );
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/json");
        let body = json_body(resp).await;
        assert_eq!(body["error"]["code"], code, "{path}");
        assert_eq!(body["error"]["retryable"], false);
        assert!(!body["error"]["message"].as_str().unwrap().is_empty());
    }
    let media = send(&app, Method::POST, "/media/local/x", "").await;
    assert_eq!(media.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(!media.headers().contains_key(header::CONTENT_TYPE));
}

#[tokio::test]
async fn api_contract_settings_validation_precedes_mutation() {
    for (qb, status) in [
        (None, 503),
        (Some(QobuzClient::new(Default::default())), 400),
    ] {
        let cat = Catalog::new_in_memory(vec![]);
        let mgr = QueueManager::new(Arc::clone(&cat), qb.clone(), 4320, StreamMode::Relay);
        let app = build_router(AppState::new(
            cat.clone(),
            qb,
            mgr.clone(),
            None,
            String::new(),
        ));
        let mut events = mgr.subscribe();
        let resp = send(
            &app,
            Method::PATCH,
            "/api/v2/settings",
            r#"{"streamMode":"direct","qobuzMaxQuality":"invalid"}"#,
        )
        .await;
        assert_eq!(resp.status(), status);
        assert_eq!(mgr.stream_mode(), StreamMode::Relay);
        assert_eq!(cat.get_pref(PREF_STREAM_MODE).unwrap(), None);
        assert!(events.try_recv().is_err());
    }
}

#[tokio::test]
async fn api_contract_settings_store_failure_rolls_back_every_field() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    let cat = Catalog::open(path.to_str().unwrap(), vec![]).unwrap();
    let qb = QobuzClient::new(Default::default());
    let mgr = QueueManager::new(cat.clone(), Some(qb.clone()), 4320, StreamMode::Relay);
    let scanner = AutoScanner::new(cat.clone(), Default::default(), None);
    let state = AppState::new(
        cat.clone(),
        Some(qb.clone()),
        mgr.clone(),
        None,
        String::new(),
    );
    state.set_auto_scanner(scanner.clone());
    let app = build_router(state);
    let mut events = mgr.subscribe();
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(&format!(
        "CREATE TRIGGER fail_watch BEFORE INSERT ON app_prefs
         WHEN NEW.key = '{PREF_LIBRARY_WATCH_ENABLED}'
         BEGIN SELECT RAISE(ABORT, 'failure'); END;"
    ))
    .unwrap();
    let before = cat.list_prefs().unwrap();
    let quality = qb.max_quality();
    let patch =
        r#"{"streamMode":"direct","qobuzMaxQuality":"MP3_320","libraryWatchEnabled":false}"#;
    let resp = send(&app, Method::PATCH, "/api/v2/settings", patch).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json_body(resp).await["error"]["code"], "STORE_ERROR");
    assert_eq!(cat.list_prefs().unwrap(), before);
    assert_eq!(mgr.stream_mode(), StreamMode::Relay);
    assert_eq!(qb.max_quality(), quality);
    assert!(scanner.config().watch_enabled);
    assert!(events.try_recv().is_err());
    conn.execute_batch("DROP TRIGGER fail_watch").unwrap();
    let resp = send(&app, Method::PATCH, "/api/v2/settings", patch).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let updated = json_body(resp).await;
    assert_eq!(updated["qobuzMaxQuality"], "mp3_320");
    assert_eq!(updated["libraryWatchEnabled"], false);
    assert_eq!(events.try_recv().unwrap().event_type, "qobuz.status");
    assert_eq!(events.try_recv().unwrap().data, updated);
    assert_eq!(
        cat.get_pref(PREF_QOBUZ_MAX_QUALITY).unwrap().unwrap(),
        "mp3_320"
    );
    assert_eq!(
        cat.get_pref(PREF_LIBRARY_WATCH_ENABLED).unwrap().unwrap(),
        "false"
    );
}

#[tokio::test]
async fn api_contract_hidden_leader_suppresses_entire_group_until_unhidden() {
    let cat = Catalog::new_in_memory(vec![]);
    let seeded = serde_json::json!([{
        "id":"g", "name":"Secret", "technology":"songcast", "leaderZoneId":"leader",
        "members":[
            {"zoneId":"leader","deviceIdentity":"dev","name":"Secret","leader":true},
            {"zoneId":"other","deviceIdentity":"other","name":"Other","leader":false}
        ]
    }]);
    cat.set_pref(crate::library::PREF_GROUPS, &seeded.to_string())
        .unwrap();
    let mgr = QueueManager::new(cat.clone(), None, 4320, StreamMode::Relay);
    let app = build_router(AppState::new(cat, None, mgr.clone(), None, String::new()));
    // A persisted leader's stable identity must still guard group edits
    // even before its first live zone projection is registered.
    let private = send_loopback(
        &app,
        Method::PATCH,
        "/api/v2/devices/dev",
        r#"{"private":true}"#,
    )
    .await;
    assert_eq!(private.status(), StatusCode::OK);
    let rejected = send(&app, Method::PATCH, "/api/v2/groups/g", r#"{"name":"new"}"#).await;
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    let error = json_body(rejected).await;
    assert_eq!(error["error"]["code"], "ZONE_PRIVATE");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("host") && message.contains("matching player token"));
    for hidden in [true, false] {
        let mut events = mgr.subscribe();
        let patch = serde_json::json!({"hidden":hidden}).to_string();
        let resp = send_loopback(&app, Method::PATCH, "/api/v2/devices/dev", &patch).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let list = json_body(send(&app, Method::GET, "/api/v2/groups", "").await).await;
        assert_eq!(
            list["groups"],
            if hidden {
                serde_json::json!([])
            } else {
                seeded.clone()
            }
        );
        assert_eq!(events.try_recv().unwrap().event_type, "zones.updated");
        let groups = events.try_recv().unwrap();
        assert_eq!(groups.event_type, "groups.updated");
        assert_eq!(groups.data, list);
        let sse = send(&app, Method::GET, "/api/v2/events", "").await;
        let mut stream = sse.into_body().into_data_stream();
        let first = futures_util::StreamExt::next(&mut stream)
            .await
            .unwrap()
            .unwrap();
        let snapshot = std::str::from_utf8(&first).unwrap();
        assert!(snapshot.contains("event: snapshot"));
        assert_eq!(snapshot.contains("Secret"), !hidden);
        if hidden {
            for (method, path, body) in [
                (Method::GET, "/api/v2/groups/g", ""),
                (Method::PATCH, "/api/v2/groups/g", r#"{"name":"new"}"#),
                (Method::POST, "/api/v2/groups/g/relink", ""),
                (Method::DELETE, "/api/v2/groups/g", ""),
            ] {
                let resp = send_loopback(&app, method, path, body).await;
                assert_eq!(resp.status(), StatusCode::NOT_FOUND);
                assert_eq!(json_body(resp).await["error"]["code"], "GROUP_NOT_FOUND");
            }
        }
    }

    // A hidden follower leaves the group addressable, but must not appear
    // in the echoed group or list, even after the group is deleted.
    let hide = send_loopback(
        &app,
        Method::PATCH,
        "/api/v2/devices/other",
        r#"{"hidden":true}"#,
    )
    .await;
    assert_eq!(hide.status(), StatusCode::OK);
    for (method, body) in [
        (Method::PATCH, r#"{"name":"edited"}"#),
        (Method::DELETE, ""),
    ] {
        let resp = send_loopback(&app, method, "/api/v2/groups/g", body).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let data = json_body(resp).await;
        assert_eq!(data["group"]["members"].as_array().unwrap().len(), 1);
        assert!(!data.to_string().contains("other"));
    }
}
