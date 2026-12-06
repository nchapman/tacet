//! HTTP handlers for `/api/v1/groups` — Songcast multi-room grouping.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use super::AppState;
use super::errors::{ApiError, ApiResult, parse_strict_json};
use super::{Access, access_for_zone, is_owner, peer_is_local};
use crate::groups::GroupError;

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
    // Resolve to the externally visible view: a member hidden after the group
    // was created must not leak, and a group with no visible members is
    // indistinguishable from one that does not exist.
    let group = st
        .groups
        .get(&id)
        .and_then(|g| st.groups.visible_view(&g))
        .ok_or_else(|| {
            ApiError::not_found("GROUP_NOT_FOUND", format!("group {id:?} not found"))
        })?;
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
        Access::Forbidden => Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "ZONE_PRIVATE",
            "device is private to its host machine".to_string(),
            false,
        )),
    }
}

/// Reject non-owner control of an *existing* group member during delete/relink.
/// A member hidden after the group was created is not rejected here: the manager
/// skips hidden members (relink) or best-effort leaves them (delete), so the
/// group can still be dissolved or re-linked around it.
fn deny_private_member(
    st: &AppState,
    zone_id: &str,
    headers: &HeaderMap,
    local: bool,
) -> Result<(), ApiError> {
    let owner = is_owner(st, zone_id, headers, local);
    if access_for_zone(&st.manager, zone_id, true, owner) == Access::Forbidden {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "ZONE_PRIVATE",
            "device is private to its host machine".to_string(),
            false,
        ));
    }
    Ok(())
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
    Ok(Json(serde_json::json!({
        "group": group,
        "groups": st.groups.list(),
    })))
}

pub async fn delete_group(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    // Resolve the group first so each member zone can be access-controlled
    // before any Songcast leave command is issued.
    let members: Vec<String> = st
        .groups
        .get(&id)
        .ok_or_else(|| {
            ApiError::not_found("GROUP_NOT_FOUND", format!("group {id:?} not found"))
        })?
        .members
        .into_iter()
        .map(|m| m.zone_id)
        .collect();
    let local = peer_is_local(connect.0.ip(), &headers);
    for zone_id in &members {
        deny_private_member(&st, zone_id, &headers, local)?;
    }
    let deleted = st.groups.delete(&id).await.map_err(group_error_to_api)?;
    // Strip hidden members from the echoed group so the delete response cannot
    // leak a device hidden after it joined; the group is being dissolved, so an
    // all-hidden group simply echoes with no members.
    let visible = st.groups.visible_view(&deleted);
    let group = visible.unwrap_or_else(|| {
        let mut g = deleted;
        g.members = Vec::new();
        g
    });
    Ok(Json(serde_json::json!({
        "group": group,
        "groups": st.groups.list(),
    })))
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
    // Resolve first so each touched zone can be access-controlled before any
    // Songcast join/leave command is issued.
    let existing = st
        .groups
        .get(&id)
        .ok_or_else(|| {
            ApiError::not_found("GROUP_NOT_FOUND", format!("group {id:?} not found"))
        })?;
    let local = peer_is_local(connect.0.ip(), &headers);
    // Mirror create/delete: every member is guarded, including the leader, so a
    // hidden or private leader blocks edits from non-owner peers (otherwise a
    // remote peer could attach its own speaker to a private device's stream,
    // dissolve the group, or rename it).
    for m in &existing.members {
        deny_private_member(&st, &m.zone_id, &headers, local)?;
    }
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
    // The group may have been dissolved by the last removal; echo the final
    // membership (hidden members stripped) alongside the full list.
    let visible = st.groups.visible_view(&group).unwrap_or_else(|| {
        let mut g = group;
        g.members = Vec::new();
        g
    });
    Ok(Json(serde_json::json!({
        "group": visible,
        "groups": st.groups.list(),
    })))
}

pub async fn relink_group(
    State(st): State<Arc<AppState>>,
    connect: ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let members: Vec<String> = st
        .groups
        .get(&id)
        .ok_or_else(|| {
            ApiError::not_found("GROUP_NOT_FOUND", format!("group {id:?} not found"))
        })?
        .members
        .into_iter()
        .map(|m| m.zone_id)
        .collect();
    let local = peer_is_local(connect.0.ip(), &headers);
    for zone_id in &members {
        deny_private_member(&st, zone_id, &headers, local)?;
    }
    st.groups.relink(&id).await.map_err(group_error_to_api)?;
    Ok(Json(serde_json::json!({ "groups": st.groups.list() })))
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
