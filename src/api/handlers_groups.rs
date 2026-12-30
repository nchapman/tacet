//! HTTP handlers for `/api/v2/groups` — Songcast multi-room grouping.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use super::AppState;
use super::errors::{ApiError, ApiResult, parse_strict_json};
use super::{Access, access_for_zone, is_owner, peer_is_local};
use crate::groups::{Group, GroupError};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateGroupReq {
    /// Zones that will follow the leader via Songcast (the leader is also listed).
    member_zone_ids: Vec<String>,
    /// Optional explicit leader; auto-selected (playing+sender, else first sender) when unset.
    #[serde(default)]
    leader_zone_id: Option<String>,
    /// Optional display name; defaults to the leader's name.
    #[serde(default)]
    name: Option<String>,
}

pub async fn list_groups(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "groups": st.groups.list() }))
}

pub async fn get_group(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let group = st.groups.visible_group(&id).map_err(group_error_to_api)?;
    Ok(Json(serde_json::json!({ "group": group })))
}

/// Reject grouping a zone the peer may not touch. Mirrors the zone router guard:
/// a hidden zone is not-found (it must not be grouped), and a private zone
/// rejects control by a non-owner peer. `create` builds control around every
/// member, so each requested member zone passes through here.
fn deny_uncontrolled_member(
    st: &AppState,
    zone_id: &str,
    headers: &HeaderMap,
    local: bool,
) -> Result<(), ApiError> {
    let owner = is_owner(st, zone_id, headers, local);
    match access_for_zone(&st.manager, zone_id, true, owner) {
        Access::Allow => Ok(()),
        Access::NotFound => Err(ApiError::not_found(
            "ZONE_NOT_FOUND",
            format!("zone {zone_id:?} not found"),
        )),
        Access::Forbidden => Err(ApiError::zone_private()),
    }
}

/// Resolve visibility before checking control rights so a hidden leader is
/// indistinguishable from an unknown group, even on mutation endpoints.
fn controlled_group(st: &AppState, id: &str, headers: &HeaderMap, local: bool) -> ApiResult<Group> {
    let group = st.groups.visible_group(id).map_err(group_error_to_api)?;
    for member in &group.members {
        deny_uncontrolled_member(st, &member.zone_id, headers, local)?;
        // The live lookup above cannot resolve a disconnected member. Its
        // persisted identity still protects against edits before rediscovery.
        if st
            .manager
            .get_device_settings(&member.device_identity)
            .is_some_and(|s| s.private)
            && !is_owner(st, &member.zone_id, headers, local)
        {
            return Err(ApiError::zone_private());
        }
    }
    Ok(group)
}

/// Visibility can change while awaiting Songcast commands. Re-project even
/// the echo of a dissolved group, which is no longer available by id.
fn group_response(st: &AppState, group: &Group) -> Json<serde_json::Value> {
    let mut response = serde_json::json!({ "groups": st.groups.list() });
    if let Some(visible) = st.groups.visible_view(group) {
        response["group"] = serde_json::json!(visible);
    }
    Json(response)
}

pub async fn create_group(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: CreateGroupReq = parse_strict_json(&body)?;
    // Enforce hide/private on every member zone before any Songcast join.
    let local = peer_is_local(connect.0.ip(), &headers);
    for zid in &req.member_zone_ids {
        let zid = zid.trim();
        if zid.is_empty() {
            continue;
        }
        deny_uncontrolled_member(&st, zid, &headers, local)?;
    }
    let group = st
        .groups
        .create(req.member_zone_ids, req.leader_zone_id, req.name)
        .await
        .map_err(group_error_to_api)?;
    Ok(group_response(&st, &group))
}

pub async fn delete_group(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    controlled_group(&st, &id, &headers, peer_is_local(connect.0.ip(), &headers))?;
    let deleted = st.groups.delete(&id).await.map_err(group_error_to_api)?;
    Ok(group_response(&st, &deleted))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchGroupReq {
    /// Followers to add to the group (ignored if already a member).
    #[serde(default)]
    add_zone_ids: Vec<String>,
    /// Followers to remove from the group. Removing the last follower dissolves it.
    #[serde(default)]
    remove_zone_ids: Vec<String>,
    /// Optional display name.
    #[serde(default)]
    name: Option<String>,
}

/// Edit a group's membership in place, preserving its id so clients can keep
/// their UI state (expanded drawer, selection) anchored to a stable identity.
pub async fn patch_group(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: PatchGroupReq = parse_strict_json(&body)?;
    let local = peer_is_local(connect.0.ip(), &headers);
    let existing = controlled_group(&st, &id, &headers, local)?;
    for zid in &req.add_zone_ids {
        let zid = zid.trim();
        if !zid.is_empty() {
            deny_uncontrolled_member(&st, zid, &headers, local)?;
        }
    }
    // Validate removal semantics up front so a 400 cannot leave the additions
    // half-applied: the leader can never be removed from its own group.
    for zid in &req.remove_zone_ids {
        if zid.trim() == existing.leader_zone_id {
            return Err(ApiError::bad_request(
                "the leader cannot be removed from its own group",
            ));
        }
    }

    let mut group = existing;
    if !req.add_zone_ids.is_empty() {
        group = st
            .groups
            .add_members(&id, req.add_zone_ids)
            .await
            .map_err(group_error_to_api)?;
    }
    for zid in &req.remove_zone_ids {
        let zid = zid.trim();
        if zid.is_empty() || !group.members.iter().any(|m| m.zone_id == zid) {
            continue;
        }
        group = st
            .groups
            .remove_member(&id, zid)
            .await
            .map_err(group_error_to_api)?;
        // Removing the last follower dissolves the group; nothing left to edit.
        if !group.members.iter().any(|m| !m.leader) {
            break;
        }
    }
    if let Some(name) = req.name {
        let name = name.trim().to_string();
        if !name.is_empty() && name != group.name && st.groups.get(&id).is_some() {
            st.groups.rename(&id, &name).await;
            group.name = name;
        }
    }
    Ok(group_response(&st, &group))
}

pub async fn relink_group(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    controlled_group(&st, &id, &headers, peer_is_local(connect.0.ip(), &headers))?;
    st.groups.relink(&id).await.map_err(group_error_to_api)?;
    Ok(Json(serde_json::json!({ "groups": st.groups.list() })))
}

#[tokio::test]
async fn successful_mutation_does_not_echo_a_leader_hidden_during_commands() {
    use crate::{
        api::QueueManager,
        library::{Catalog, DeviceSettings},
        queue::StreamMode,
    };
    let catalog = Catalog::new_in_memory(vec![]);
    let mgr = QueueManager::new(catalog.clone(), None, 4320, StreamMode::Relay);
    let state = AppState::new(catalog, None, mgr.clone(), None, String::new());
    let group: Group = serde_json::from_value(serde_json::json!({
        "id":"g", "name":"Secret", "technology":"songcast", "leaderZoneId":"leader",
        "members":[{"zoneId":"leader","deviceIdentity":"dev","name":"Secret","leader":true}]
    }))
    .unwrap();
    mgr.upsert_device_settings(&DeviceSettings {
        hidden: true,
        ..DeviceSettings::new("dev".into())
    })
    .unwrap();
    let Json(body) = group_response(&state, &group);
    assert_eq!(body, serde_json::json!({"groups":[]}));
}

fn group_error_to_api(e: GroupError) -> ApiError {
    match e {
        GroupError::ZoneNotFound(z) => {
            ApiError::not_found("ZONE_NOT_FOUND", format!("zone {z:?} not found"))
        }
        GroupError::GroupNotFound(g) => {
            ApiError::not_found("GROUP_NOT_FOUND", format!("group {g:?} not found"))
        }
        GroupError::Invalid(m) => ApiError::bad_request(m),
        GroupError::NoLeader => {
            ApiError::bad_request("no Songcast leader among the selected zones")
        }
        GroupError::NoSenderUri => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "NO_SENDER_URI",
            "leader does not expose a Songcast sender URI",
            false,
        ),
        GroupError::NotSender(n) => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "NOT_A_SENDER",
            format!("{n} cannot lead a Songcast group (no Sender service)"),
            false,
        ),
        GroupError::NotReceiver(n) => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "NOT_A_RECEIVER",
            format!("{n} cannot join a Songcast group (no Receiver service)"),
            false,
        ),
        GroupError::Join { zone, error } => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "JOIN_FAILED",
            format!("failed to point {zone} at the leader: {error}"),
            true,
        ),
    }
}
