//! Songcast multi-room grouping: the group entity, its persistence, and the
//! server-side orchestration that ties it together.
//!
//! A group is one **leader** zone plus one or more **follower** zones. tacet
//! drives the followers' OpenHome `Receiver:1` services (`SetSender` + `Play`)
//! to point them at the leader's Songcast sender URI; while the leader plays its
//! own playlist it rebroadcasts the PCM (tacet-endpoint's `SongcastTap`), so the
//! group's transport is simply the leader's transport and the followers follow in
//! sync on their own. Groups are persisted (prefs, device-settings style) so
//! they survive restarts and are re-linked on startup.
//!
//! See `docs/multi-room-research.md` for why Songcast is the primary grouping
//! path and why grouping is strictly per-technology.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::library::{Catalog, PREF_GROUPS};
use crate::queue::{Manager as QueueManager, ZoneSnapshot};

/// Grouping technology. Songcast is the only one tacet orchestrates end-to-end;
/// Cast groups are discovered and consumed read-only, and Linkplay multiroom is
/// blocked on current WiiM firmware (see `docs/multi-room-research.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupTechnology {
    Songcast,
}

/// One member of a group. `zone_id` is the live zone used for orchestration;
/// `device_identity` is the stable key that survives zone-projection swaps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub zone_id: String,
    pub device_identity: String,
    pub name: String,
    pub leader: bool,
}

/// A persisted multi-room group.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub name: String,
    pub technology: GroupTechnology,
    pub leader_zone_id: String,
    pub members: Vec<GroupMember>,
}

#[derive(Debug, Error)]
pub enum GroupError {
    #[error("zone not found: {0}")]
    ZoneNotFound(String),
    #[error("{0} cannot join a Songcast group (no Receiver service)")]
    NotReceiver(String),
    #[error("{0} cannot lead a Songcast group (no Sender service)")]
    NotSender(String),
    #[error("no Songcast leader among the selected zones")]
    NoLeader,
    #[error("leader does not expose a Songcast sender URI")]
    NoSenderUri,
    #[error("failed to point {zone} at the leader: {error}")]
    Join { zone: String, error: String },
    #[error("group not found: {0}")]
    GroupNotFound(String),
    #[error("invalid request: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, GroupError>;

/// Holds the group table and orchestrates Songcast membership through the
/// queue [`Manager`] (zone lookups, `Receiver:1` control, SSE).
pub struct GroupManager {
    catalog: Arc<Catalog>,
    manager: Arc<QueueManager>,
    groups: RwLock<HashMap<String, Group>>,
    /// Serializes group mutations (create/delete/relink) so a zone cannot be
    /// double-booked into two groups by concurrent requests and the membership
    /// check + insert in `create` stay atomic.
    mutation_lock: tokio::sync::Mutex<()>,
}

impl GroupManager {
    pub fn new(catalog: Arc<Catalog>, manager: Arc<QueueManager>) -> Arc<Self> {
        let gm = Arc::new(Self {
            catalog,
            manager,
            groups: RwLock::new(HashMap::new()),
            mutation_lock: tokio::sync::Mutex::new(()),
        });
        gm.load_persisted();
        gm
    }

    // --- persistence -------------------------------------------------------

    fn load_persisted(&self) {
        if let Ok(Some(raw)) = self.catalog.get_pref(PREF_GROUPS)
            && let Ok(groups) = serde_json::from_str::<Vec<Group>>(&raw)
        {
            let mut g = self.groups.write().unwrap_or_else(|e| e.into_inner());
            for grp in groups {
                g.insert(grp.id.clone(), grp);
            }
        }
    }

    fn persist(&self) {
        let snapshot: Vec<Group> = {
            let g = self.groups.read().unwrap_or_else(|e| e.into_inner());
            g.values().cloned().collect()
        };
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = self.catalog.set_pref(PREF_GROUPS, &json);
        }
    }

    // --- queries -----------------------------------------------------------

    pub fn list(&self) -> Vec<Group> {
        let g = self.groups.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<Group> = g
            .values()
            .filter_map(|grp| self.visible_view(grp))
            .collect();
        out.sort_by_key(|g| g.name.to_lowercase());
        out
    }

    pub fn get(&self, id: &str) -> Option<Group> {
        self.groups
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Externally visible view of a group: members whose device is hidden are
    /// stripped — mirroring `list_zones`, which omits hidden zones — so a device
    /// hidden *after* it joined a group cannot leak its zone id / name through
    /// group listings, SSE, or single-group responses. `None` when no member is
    /// visible. `get` deliberately stays unfiltered: `delete` must detach every
    /// follower and `relink` must still see hidden members in order to skip them.
    pub(crate) fn visible_view(&self, group: &Group) -> Option<Group> {
        let members: Vec<GroupMember> = group
            .members
            .iter()
            .filter(|m| !self.manager.device_hidden(&m.device_identity))
            .cloned()
            .collect();
        if members.is_empty() {
            return None;
        }
        let mut visible = group.clone();
        visible.members = members;
        Some(visible)
    }

    /// The id of the group `zone_id` currently belongs to, if any. A zone may
    /// follow at most one leader, so `create` rejects zones already in a group.
    fn existing_group_of(&self, zone_id: &str) -> Option<String> {
        let g = self.groups.read().unwrap_or_else(|e| e.into_inner());
        g.values()
            .find(|grp| grp.members.iter().any(|m| m.zone_id == zone_id))
            .map(|grp| grp.id.clone())
    }

    // --- orchestration -----------------------------------------------------

    /// Create a Songcast group: `member_zone_ids` follow `leader_zone_id` (or an
    /// auto-selected leader) via Songcast. Every follower must join successfully,
    /// otherwise the joins are rolled back and no group is persisted.
    pub async fn create(
        &self,
        member_zone_ids: Vec<String>,
        leader_zone_id: Option<String>,
        name: Option<String>,
    ) -> Result<Group> {
        // De-duplicate, preserve order, ignore blanks.
        let mut members: Vec<String> = Vec::new();
        for zid in member_zone_ids {
            let zid = zid.trim().to_string();
            if !zid.is_empty() && !members.contains(&zid) {
                members.push(zid);
            }
        }
        if members.len() < 2 {
            return Err(GroupError::Invalid(
                "a group needs at least two zones".into(),
            ));
        }

        // Serialize group mutations: the membership check below and the insert at
        // the end must be atomic with respect to concurrent create/delete/relink,
        // or two requests could double-book a zone into two groups.
        let _guard = self.mutation_lock.lock().await;

        // Snapshot each member's live info + Songcast capability. Hidden zones are
        // "unreachable, not cosmetic" and must not be grouped or controlled. A zone
        // follows at most one leader, so reject zones already in another group.
        let mut snaps: Vec<ZoneSnapshot> = Vec::with_capacity(members.len());
        for zid in &members {
            if self.manager.is_zone_hidden(zid) {
                return Err(GroupError::Invalid(format!("zone {zid:?} is hidden")));
            }
            if let Some(gid) = self.existing_group_of(zid) {
                return Err(GroupError::Invalid(format!(
                    "zone {zid:?} already belongs to group {gid:?}"
                )));
            }
            let snap = self
                .manager
                .zone_snapshot(zid)
                .map_err(|_| GroupError::ZoneNotFound(zid.clone()))?;
            snaps.push(snap);
        }

        let leader_zone_id = self.resolve_leader(&snaps, leader_zone_id.as_deref())?;
        let leader_snap = snaps
            .iter()
            .find(|s| s.zone_id == leader_zone_id)
            .ok_or(GroupError::NoLeader)?;
        if !leader_snap.renderer.songcast_sender {
            return Err(GroupError::NotSender(leader_snap.renderer.name.clone()));
        }
        for s in snaps.iter().filter(|s| s.zone_id != leader_zone_id) {
            if !s.renderer.songcast_receiver {
                return Err(GroupError::NotReceiver(s.renderer.name.clone()));
            }
        }

        let leader_uri = self
            .manager
            .songcast_presentation_url(&leader_zone_id)
            .await
            .map_err(|e| GroupError::Join {
                zone: leader_zone_id.clone(),
                error: e.to_string(),
            })?
            .ok_or(GroupError::NoSenderUri)?;

        // Point each follower at the leader; roll back partial joins on failure.
        let mut joined: Vec<String> = Vec::new();
        for s in snaps.iter().filter(|s| s.zone_id != leader_zone_id) {
            match self.manager.songcast_join(&s.zone_id, &leader_uri).await {
                Ok(()) => joined.push(s.zone_id.clone()),
                Err(e) => {
                    for jz in &joined {
                        let _ = self.manager.songcast_leave(jz).await;
                    }
                    return Err(GroupError::Join {
                        zone: s.zone_id.clone(),
                        error: e.to_string(),
                    });
                }
            }
        }

        let group_name = name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| leader_snap.renderer.name.clone());
        let group = Group {
            id: format!("songcast:{:016x}", rand::random::<u64>()),
            name: group_name,
            technology: GroupTechnology::Songcast,
            leader_zone_id: leader_zone_id.clone(),
            members: snaps
                .iter()
                .map(|s| GroupMember {
                    zone_id: s.zone_id.clone(),
                    device_identity: s.device_identity.clone(),
                    name: s.renderer.name.clone(),
                    leader: s.zone_id == leader_zone_id,
                })
                .collect(),
        };

        {
            let mut g = self.groups.write().unwrap_or_else(|e| e.into_inner());
            g.insert(group.id.clone(), group.clone());
        }
        self.persist();
        self.emit_updated();
        Ok(group)
    }

    /// Add followers to an existing group in place. The leader is never re-joined,
    /// so playback on current members is uninterrupted. Every new follower must
    /// join successfully, otherwise the additions are rolled back.
    pub async fn add_members(&self, id: &str, zone_ids: Vec<String>) -> Result<Group> {
        let _guard = self.mutation_lock.lock().await;
        let mut group = self
            .get(id)
            .ok_or_else(|| GroupError::GroupNotFound(id.to_string()))?;

        // De-duplicate, drop blanks and zones already in this group.
        let mut fresh: Vec<String> = Vec::new();
        for zid in zone_ids {
            let zid = zid.trim().to_string();
            if zid.is_empty()
                || group.members.iter().any(|m| m.zone_id == zid)
                || fresh.contains(&zid)
            {
                continue;
            }
            fresh.push(zid);
        }
        if fresh.is_empty() {
            return Ok(group);
        }

        let leader_uri = self
            .manager
            .songcast_presentation_url(&group.leader_zone_id)
            .await
            .map_err(|e| GroupError::Join {
                zone: group.leader_zone_id.clone(),
                error: e.to_string(),
            })?
            .ok_or(GroupError::NoSenderUri)?;

        // Validate every candidate before any join so a bad request has no side effects.
        let mut snaps: Vec<ZoneSnapshot> = Vec::with_capacity(fresh.len());
        for zid in &fresh {
            if self.manager.is_zone_hidden(zid) {
                return Err(GroupError::Invalid(format!("zone {zid:?} is hidden")));
            }
            if let Some(other) = self.existing_group_of(zid) {
                return Err(GroupError::Invalid(format!(
                    "zone {zid:?} already belongs to group {other:?}"
                )));
            }
            let snap = self
                .manager
                .zone_snapshot(zid)
                .map_err(|_| GroupError::ZoneNotFound(zid.clone()))?;
            if !snap.renderer.songcast_receiver {
                return Err(GroupError::NotReceiver(snap.renderer.name.clone()));
            }
            snaps.push(snap);
        }

        // Join one at a time, rolling back the ones already attached on failure.
        let mut joined: Vec<String> = Vec::new();
        for s in &snaps {
            match self.manager.songcast_join(&s.zone_id, &leader_uri).await {
                Ok(()) => joined.push(s.zone_id.clone()),
                Err(e) => {
                    for jz in &joined {
                        let _ = self.manager.songcast_leave(jz).await;
                    }
                    return Err(GroupError::Join {
                        zone: s.zone_id.clone(),
                        error: e.to_string(),
                    });
                }
            }
        }

        for s in snaps {
            group.members.push(GroupMember {
                zone_id: s.zone_id.clone(),
                device_identity: s.device_identity.clone(),
                name: s.renderer.name.clone(),
                leader: false,
            });
        }
        self.replace_group(group.clone())?;
        Ok(group)
    }

    /// Remove one follower from a group in place. Removing the last follower
    /// dissolves the group (there is nothing left to follow).
    pub async fn remove_member(&self, id: &str, zone_id: &str) -> Result<Group> {
        let _guard = self.mutation_lock.lock().await;
        let group = self
            .get(id)
            .ok_or_else(|| GroupError::GroupNotFound(id.to_string()))?;
        if group.leader_zone_id == zone_id {
            return Err(GroupError::Invalid(
                "the leader cannot be removed from its own group".into(),
            ));
        }
        if !group.members.iter().any(|m| m.zone_id == zone_id) {
            return Err(GroupError::Invalid(format!(
                "zone {zone_id:?} is not a member of group {id:?}"
            )));
        }

        // Hidden members must not be controlled (same rule as relink): skip the
        // leave command but still drop the member from the record.
        if self.manager.is_zone_hidden(zone_id) {
            tracing::debug!(zone = %zone_id, "skipping leave for hidden member on group remove");
        } else if let Err(e) = self.manager.songcast_leave(zone_id).await {
            tracing::warn!(
                zone = %zone_id,
                error = %e,
                "group remove_member: follower may still be attached to the leader"
            );
        }

        self.remove_member_record(id, zone_id).await
    }

    /// Record the removal (dissolving the group when the last follower goes).
    /// Split from `remove_member` so the hidden-member path shares it.
    async fn remove_member_record(&self, id: &str, zone_id: &str) -> Result<Group> {
        let group = self
            .get(id)
            .ok_or_else(|| GroupError::GroupNotFound(id.to_string()))?;
        let followers: Vec<&GroupMember> = group
            .members
            .iter()
            .filter(|m| !m.leader && m.zone_id != zone_id)
            .collect();
        if followers.is_empty() {
            let mut g = self.groups.write().unwrap_or_else(|e| e.into_inner());
            g.remove(id);
            drop(g);
            self.persist();
            self.emit_updated();
            // Echo the group as it was *after* the removal: no followers remain.
            let mut dissolved = group;
            dissolved.members.retain(|m| m.leader);
            return Ok(dissolved);
        }

        let mut updated = group.clone();
        updated.members.retain(|m| m.zone_id != zone_id);
        self.replace_group(updated.clone())?;
        Ok(updated)
    }

    /// Update a group's display name in place. Serialized with the membership
    /// mutations so a rename cannot be clobbered by a concurrent clone-modify-replace
    /// (add/remove members snapshot the group first).
    pub async fn rename(&self, id: &str, name: &str) {
        let _guard = self.mutation_lock.lock().await;
        let mut g = self.groups.write().unwrap_or_else(|e| e.into_inner());
        let Some(group) = g.get_mut(id) else {
            return;
        };
        group.name = name.to_string();
        drop(g);
        self.persist();
        self.emit_updated();
    }

    /// Persist a modified copy of an existing group under the same id and notify listeners.
    fn replace_group(&self, group: Group) -> Result<()> {
        let mut g = self.groups.write().unwrap_or_else(|e| e.into_inner());
        if !g.contains_key(&group.id) {
            // Removed concurrently while we held the mutation lock: impossible
            // in practice, but treat it as not-found rather than resurrecting it.
            return Err(GroupError::GroupNotFound(group.id));
        }
        g.insert(group.id.clone(), group);
        drop(g);
        self.persist();
        self.emit_updated();
        Ok(())
    }

    /// Dissolve a group: every follower leaves (the leader stays standalone).
    pub async fn delete(&self, id: &str) -> Result<Group> {
        let _guard = self.mutation_lock.lock().await;
        let group = self
            .get(id)
            .ok_or_else(|| GroupError::GroupNotFound(id.to_string()))?;
        for m in group.members.iter().filter(|m| !m.leader) {
            // Hidden members are never commanded (same rule as relink); they stay
            // attached to the leader, which is the boundary the hide flag promises.
            if self.manager.is_zone_hidden(&m.zone_id) {
                tracing::debug!(zone = %m.zone_id, "skipping leave for hidden member on group delete");
                continue;
            }
            // Best-effort dissolve: log a follower that fails to leave so a
            // "successful" delete that left a device attached to the leader is
            // diagnosable rather than silently wrong.
            if let Err(e) = self.manager.songcast_leave(&m.zone_id).await {
                tracing::warn!(
                    zone = %m.zone_id,
                    error = %e,
                    "group delete: follower may still be attached to the leader"
                );
            }
        }
        {
            let mut g = self.groups.write().unwrap_or_else(|e| e.into_inner());
            g.remove(id);
        }
        self.persist();
        self.emit_updated();
        Ok(group)
    }

    /// Re-point a group's followers at its leader. Idempotent; used on startup
    /// and after devices reconnect.
    pub async fn relink(&self, id: &str) -> Result<()> {
        let _guard = self.mutation_lock.lock().await;
        let group = self
            .get(id)
            .ok_or_else(|| GroupError::GroupNotFound(id.to_string()))?;
        let leader_uri = self
            .manager
            .songcast_presentation_url(&group.leader_zone_id)
            .await
            .map_err(|e| GroupError::Join {
                zone: group.leader_zone_id.clone(),
                error: e.to_string(),
            })?
            .ok_or(GroupError::NoSenderUri)?;
        let mut first_err: Option<GroupError> = None;
        for m in group.members.iter().filter(|m| !m.leader) {
            // A member hidden after the group was created must not be controlled.
            // startup_relink runs without a request to reject on, so skip it here
            // and relink the rest of the group around the hidden member.
            if self.manager.is_zone_hidden(&m.zone_id) {
                tracing::debug!(zone = %m.zone_id, "skipping hidden member on group relink");
                continue;
            }
            if let Err(e) = self.manager.songcast_join(&m.zone_id, &leader_uri).await {
                // One unreachable speaker must not block the members behind it:
                // log and keep relinking, surfacing the first failure afterwards so
                // startup_relink still retries the group on the next sweep.
                tracing::warn!(zone = %m.zone_id, error = %e, "group relink: follower join failed");
                if first_err.is_none() {
                    first_err = Some(GroupError::Join {
                        zone: m.zone_id.clone(),
                        error: e.to_string(),
                    });
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Background startup relink: persisted groups are re-pointed at their leaders
    /// over the discovery window (devices appear asynchronously). Best-effort —
    /// failures are logged and retried on the next sweep.
    pub async fn startup_relink(&self) {
        const SWEEPS: usize = 6;
        for sweep in 0..SWEEPS {
            let ids: Vec<String> = {
                let g = self.groups.read().unwrap_or_else(|e| e.into_inner());
                g.keys().cloned().collect()
            };
            if ids.is_empty() {
                return;
            }
            let mut all_ok = true;
            for id in ids {
                if let Err(e) = self.relink(&id).await {
                    all_ok = false;
                    tracing::debug!(group = %id, error = %e, "startup group relink pending");
                }
            }
            if all_ok || sweep + 1 == SWEEPS {
                return;
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }

    /// Pick the group leader: an explicit request if it is a sender-capable member,
    /// otherwise a member that is already playing and can send, otherwise the first
    /// sender-capable member.
    fn resolve_leader(&self, snaps: &[ZoneSnapshot], requested: Option<&str>) -> Result<String> {
        if let Some(rid) = requested {
            let snap = snaps
                .iter()
                .find(|s| s.zone_id == rid)
                .ok_or_else(|| GroupError::ZoneNotFound(rid.to_string()))?;
            if !snap.renderer.songcast_sender {
                return Err(GroupError::NotSender(snap.renderer.name.clone()));
            }
            return Ok(rid.to_string());
        }
        if let Some(s) = snaps
            .iter()
            .find(|s| s.renderer.songcast_sender && self.manager.is_zone_active(&s.zone_id))
        {
            return Ok(s.zone_id.clone());
        }
        snaps
            .iter()
            .find(|s| s.renderer.songcast_sender)
            .map(|s| s.zone_id.clone())
            .ok_or(GroupError::NoLeader)
    }

    fn emit_updated(&self) {
        let groups = self.list();
        self.manager
            .broadcast("groups.updated", &serde_json::json!({ "groups": groups }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::StreamMode;
    use crate::upnp::{Controller, MediaItem, RendererInfo, SongcastController, TransportStatus};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A test renderer that optionally exposes Songcast sender/receiver services and
    /// records join/leave calls so group orchestration can be asserted without devices.
    struct SongcastStub {
        id: String,
        name: String,
        sender: bool,
        receiver: bool,
        presentation: Option<String>,
        joins: AtomicUsize,
        leaves: AtomicUsize,
        last_sender: Mutex<Option<String>>,
        /// When set, `join` fails — simulates a follower that is powered off or
        /// otherwise unreachable, exercising relink's continue-past-failure path.
        fail_joins: AtomicBool,
    }

    impl SongcastStub {
        fn new(
            id: &str,
            name: &str,
            sender: bool,
            receiver: bool,
            presentation: Option<&str>,
        ) -> Arc<Self> {
            Arc::new(Self {
                id: id.into(),
                name: name.into(),
                sender,
                receiver,
                presentation: presentation.map(|s| s.into()),
                joins: AtomicUsize::new(0),
                leaves: AtomicUsize::new(0),
                last_sender: Mutex::new(None),
                fail_joins: AtomicBool::new(false),
            })
        }
    }

    #[async_trait::async_trait]
    impl Controller for SongcastStub {
        fn info(&self) -> RendererInfo {
            RendererInfo {
                id: self.id.clone(),
                kind: "openhome".into(),
                name: self.name.clone(),
                songcast_sender: self.sender,
                songcast_receiver: self.receiver,
                ..Default::default()
            }
        }
        fn local_ip(&self) -> String {
            "127.0.0.1".into()
        }
        async fn set_uri(&self, _: &MediaItem) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_next_uri(&self, _: &MediaItem) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn play(&self) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn pause(&self) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn stop(&self) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn seek(&self, _: Duration) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn status(&self) -> crate::upnp::Result<TransportStatus> {
            Ok(TransportStatus::default())
        }
        async fn set_volume(&self, _: i32) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_mute(&self, _: bool) -> crate::upnp::Result<()> {
            Ok(())
        }
        fn as_songcast_controller(&self) -> Option<&dyn SongcastController> {
            if self.sender || self.receiver {
                Some(self)
            } else {
                None
            }
        }
    }

    #[async_trait::async_trait]
    impl SongcastController for SongcastStub {
        async fn presentation_url(&self) -> crate::upnp::Result<Option<String>> {
            Ok(self.presentation.clone())
        }
        async fn join(&self, sender_uri: &str) -> crate::upnp::Result<()> {
            if self.fail_joins.load(Ordering::SeqCst) {
                return Err(crate::upnp::UpnpError::Other("stub join failed".into()));
            }
            self.joins.fetch_add(1, Ordering::SeqCst);
            *self.last_sender.lock().unwrap() = Some(sender_uri.to_string());
            Ok(())
        }
        async fn leave(&self) -> crate::upnp::Result<()> {
            self.leaves.fetch_add(1, Ordering::SeqCst);
            *self.last_sender.lock().unwrap() = None;
            Ok(())
        }
    }

    #[test]
    fn group_serializes_camel_case_with_technology() {
        let group = Group {
            id: "songcast:abc".into(),
            name: "Kitchen".into(),
            technology: GroupTechnology::Songcast,
            leader_zone_id: "openhome:leader".into(),
            members: vec![
                GroupMember {
                    zone_id: "openhome:leader".into(),
                    device_identity: "uuid:leader".into(),
                    name: "Kitchen".into(),
                    leader: true,
                },
                GroupMember {
                    zone_id: "openhome:follow".into(),
                    device_identity: "uuid:follow".into(),
                    name: "Office".into(),
                    leader: false,
                },
            ],
        };
        let json = serde_json::to_string(&group).unwrap();
        assert!(json.contains("\"technology\":\"songcast\""));
        assert!(json.contains("\"leaderZoneId\":\"openhome:leader\""));
        let back: Group = serde_json::from_str(&json).unwrap();
        assert_eq!(back.id, group.id);
        assert_eq!(back.members.len(), 2);
        assert!(back.members[0].leader && !back.members[1].leader);
    }

    #[test]
    fn persist_round_trip_via_pref() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let groups: Vec<Group> = vec![Group {
            id: "songcast:1".into(),
            name: "Downstairs".into(),
            technology: GroupTechnology::Songcast,
            leader_zone_id: "openhome:a".into(),
            members: vec![],
        }];
        let json = serde_json::to_string(&groups).unwrap();
        catalog.set_pref(PREF_GROUPS, &json).unwrap();
        let raw = catalog.get_pref(PREF_GROUPS).unwrap().unwrap();
        let loaded: Vec<Group> = serde_json::from_str(&raw).unwrap();
        assert_eq!(loaded[0].name, "Downstairs");
    }

    fn manager_with(catalog: &Arc<Catalog>, stubs: &[Arc<SongcastStub>]) -> Arc<QueueManager> {
        let manager = QueueManager::new(Arc::clone(catalog), None, 4320, StreamMode::Relay);
        for s in stubs {
            manager.register_renderer(Arc::clone(s) as Arc<dyn Controller>);
        }
        manager
    }

    #[tokio::test]
    async fn create_joins_followers_to_leader_sender() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let follower = SongcastStub::new("follower", "Office", false, true, None);
        let manager = manager_with(&catalog, &[Arc::clone(&leader), Arc::clone(&follower)]);

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let group = gm
            .create(vec!["leader".into(), "follower".into()], None, None)
            .await
            .unwrap();

        // Leader auto-selected as the sender-capable member; follower points at it.
        assert_eq!(group.leader_zone_id, "leader");
        assert_eq!(group.members.len(), 2);
        assert_eq!(follower.joins.load(Ordering::SeqCst), 1);
        assert_eq!(
            follower.last_sender.lock().unwrap().as_deref(),
            Some("ohu://leader/sc")
        );
        assert_eq!(leader.joins.load(Ordering::SeqCst), 0);
        assert!(gm.get(&group.id).is_some());
        assert_eq!(gm.list().len(), 1);
    }

    #[tokio::test]
    async fn create_rejects_member_without_receiver() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let plain = SongcastStub::new("plain", "TV", false, false, None);
        let manager = manager_with(&catalog, &[Arc::clone(&leader), Arc::clone(&plain)]);

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let err = gm
            .create(vec!["leader".into(), "plain".into()], None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::NotReceiver(_)));
        assert!(gm.list().is_empty());
    }

    #[tokio::test]
    async fn create_rejects_non_sender_leader() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let a = SongcastStub::new("a", "Kitchen", true, true, Some("ohu://a/sc"));
        let b = SongcastStub::new("b", "Office", false, true, None);
        let manager = manager_with(&catalog, &[Arc::clone(&a), Arc::clone(&b)]);

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        // Explicit leader "b" cannot send.
        let err = gm
            .create(vec!["a".into(), "b".into()], Some("b".into()), None)
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::NotSender(_)));
    }

    #[tokio::test]
    async fn delete_leaves_followers_and_drops_group() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let follower = SongcastStub::new("follower", "Office", false, true, None);
        let manager = manager_with(&catalog, &[Arc::clone(&leader), Arc::clone(&follower)]);

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let group = gm
            .create(vec!["leader".into(), "follower".into()], None, None)
            .await
            .unwrap();
        assert_eq!(follower.joins.load(Ordering::SeqCst), 1);

        gm.delete(&group.id).await.unwrap();
        assert_eq!(follower.leaves.load(Ordering::SeqCst), 1);
        assert!(gm.get(&group.id).is_none());
        assert!(gm.list().is_empty());
    }

    #[tokio::test]
    async fn add_members_joins_in_place_and_keeps_group_id() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let first = SongcastStub::new("first", "Office", false, true, None);
        let second = SongcastStub::new("second", "Den", false, true, None);
        let manager = manager_with(
            &catalog,
            &[Arc::clone(&leader), Arc::clone(&first), Arc::clone(&second)],
        );

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let group = gm
            .create(vec!["leader".into(), "first".into()], None, None)
            .await
            .unwrap();

        let updated = gm
            .add_members(&group.id, vec!["second".into()])
            .await
            .unwrap();
        // Same id, one more member, and only the new follower was told to join.
        assert_eq!(updated.id, group.id);
        assert_eq!(updated.members.len(), 3);
        assert!(
            updated
                .members
                .iter()
                .any(|m| m.zone_id == "second" && !m.leader)
        );
        assert_eq!(second.joins.load(Ordering::SeqCst), 1);
        assert_eq!(first.joins.load(Ordering::SeqCst), 1);
        assert_eq!(leader.joins.load(Ordering::SeqCst), 0);
        assert_eq!(gm.list().len(), 1);

        // Adding an existing member is a no-op, not an error.
        let again = gm
            .add_members(&group.id, vec!["first".into()])
            .await
            .unwrap();
        assert_eq!(again.members.len(), 3);
        assert_eq!(first.joins.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn add_members_rejects_zone_in_another_group_without_side_effects() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader_a = SongcastStub::new("leader_a", "Kitchen", true, true, Some("ohu://a/sc"));
        let leader_b = SongcastStub::new("leader_b", "Bedroom", true, true, Some("ohu://b/sc"));
        let taken = SongcastStub::new("taken", "Office", false, true, None);
        let filler = SongcastStub::new("filler", "Hall", false, true, None);
        let manager = manager_with(
            &catalog,
            &[
                Arc::clone(&leader_a),
                Arc::clone(&leader_b),
                Arc::clone(&taken),
                Arc::clone(&filler),
            ],
        );

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let ga = gm
            .create(vec!["leader_a".into(), "taken".into()], None, None)
            .await
            .unwrap();
        let gb = gm
            .create(vec!["leader_b".into(), "filler".into()], None, None)
            .await
            .unwrap();

        // "taken" already follows leader_a: adding it to group b is rejected
        // before any join, leaving both groups untouched.
        let err = gm
            .add_members(&gb.id, vec!["taken".into()])
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::Invalid(_)), "got {err:?}");
        assert_eq!(gm.get(&ga.id).unwrap().members.len(), 2);
        assert_eq!(gm.get(&gb.id).unwrap().members.len(), 2);
        assert_eq!(taken.joins.load(Ordering::SeqCst), 1);
        assert_eq!(
            taken.last_sender.lock().unwrap().as_deref(),
            Some("ohu://a/sc")
        );
    }

    #[tokio::test]
    async fn remove_member_leaves_in_place_and_dissolves_on_last_follower() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let first = SongcastStub::new("first", "Office", false, true, None);
        let second = SongcastStub::new("second", "Den", false, true, None);
        let manager = manager_with(
            &catalog,
            &[Arc::clone(&leader), Arc::clone(&first), Arc::clone(&second)],
        );

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let group = gm
            .create(
                vec!["leader".into(), "first".into(), "second".into()],
                None,
                None,
            )
            .await
            .unwrap();

        // Remove one of two followers: group survives under the same id.
        let updated = gm.remove_member(&group.id, "first").await.unwrap();
        assert_eq!(updated.id, group.id);
        assert_eq!(updated.members.len(), 2);
        assert!(!updated.members.iter().any(|m| m.zone_id == "first"));
        assert_eq!(first.leaves.load(Ordering::SeqCst), 1);
        assert_eq!(second.leaves.load(Ordering::SeqCst), 0);
        assert!(gm.get(&group.id).is_some());

        // The leader cannot be removed.
        let err = gm.remove_member(&group.id, "leader").await.unwrap_err();
        assert!(matches!(err, GroupError::Invalid(_)));

        // Removing the last follower dissolves the group; the echo reports only
        // the leader so clients can tell the group is gone.
        let dissolved = gm.remove_member(&group.id, "second").await.unwrap();
        assert_eq!(second.leaves.load(Ordering::SeqCst), 1);
        assert!(dissolved.members.iter().all(|m| m.leader));
        assert_eq!(dissolved.members.len(), 1);
        assert!(gm.get(&group.id).is_none());
        assert!(gm.list().is_empty());
    }

    /// Hidden = unreachable. Dissolving or editing a group must never send the
    /// hidden follower a Songcast command, even though the record operation succeeds.
    #[tokio::test]
    async fn delete_and_remove_never_command_a_hidden_member() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let first = SongcastStub::new("first", "Office", false, true, None);
        let second = SongcastStub::new("second", "Den", false, true, None);
        let manager = manager_with(
            &catalog,
            &[Arc::clone(&leader), Arc::clone(&first), Arc::clone(&second)],
        );
        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));

        // Groups cannot be *created* with hidden members; the rule under test is
        // that a member hidden after joining must not be commanded either.
        let group = gm
            .create(
                vec!["leader".into(), "first".into(), "second".into()],
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(first.joins.load(Ordering::SeqCst), 1);
        assert_eq!(second.joins.load(Ordering::SeqCst), 1);

        let hide = |zone: &str, manager: &QueueManager| {
            let dev = manager.zone_device_id(zone).expect("zone");
            let mut settings = crate::library::DeviceSettings::new(dev);
            settings.hidden = true;
            manager.upsert_device_settings(&settings).unwrap();
            assert!(manager.is_zone_hidden(zone));
        };
        hide("first", &manager);
        hide("second", &manager);

        // Removing a hidden follower still updates the record but never leaves.
        let updated = gm.remove_member(&group.id, "first").await.unwrap();
        assert_eq!(updated.members.len(), 2, "record update still happens");
        assert_eq!(
            first.leaves.load(Ordering::SeqCst),
            0,
            "hidden member must not be commanded on remove"
        );

        // Dissolving a group whose remaining follower is hidden: same rule.
        gm.delete(&group.id).await.unwrap();
        assert_eq!(
            second.leaves.load(Ordering::SeqCst),
            0,
            "hidden member must not be commanded on delete"
        );
        assert!(gm.get(&group.id).is_none());
    }

    #[tokio::test]
    async fn create_rejects_zone_already_in_another_group() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader_a =
            SongcastStub::new("leader_a", "Kitchen", true, true, Some("ohu://leader_a/sc"));
        let shared = SongcastStub::new("shared", "Office", false, true, None);
        let leader_b =
            SongcastStub::new("leader_b", "Bedroom", true, true, Some("ohu://leader_b/sc"));
        let manager = manager_with(
            &catalog,
            &[
                Arc::clone(&leader_a),
                Arc::clone(&shared),
                Arc::clone(&leader_b),
            ],
        );

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let g1 = gm
            .create(vec!["leader_a".into(), "shared".into()], None, None)
            .await
            .unwrap();
        assert_eq!(shared.joins.load(Ordering::SeqCst), 1);

        // A zone follows at most one leader: reusing "shared" in a second group
        // is rejected and leaves the first group untouched.
        let err = gm
            .create(vec!["leader_b".into(), "shared".into()], None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, GroupError::Invalid(_)), "got {err:?}");
        assert!(gm.get(&g1.id).is_some());
        assert_eq!(gm.list().len(), 1);
        assert_eq!(leader_b.joins.load(Ordering::SeqCst), 0);
        assert_eq!(shared.joins.load(Ordering::SeqCst), 1);

        // Dissolving the first group frees "shared" to regroup under leader_b.
        gm.delete(&g1.id).await.unwrap();
        let g2 = gm
            .create(vec!["leader_b".into(), "shared".into()], None, None)
            .await
            .unwrap();
        assert_eq!(g2.leader_zone_id, "leader_b");
        assert_eq!(shared.joins.load(Ordering::SeqCst), 2);
        assert_eq!(
            shared.last_sender.lock().unwrap().as_deref(),
            Some("ohu://leader_b/sc")
        );
    }

    #[tokio::test]
    async fn relink_skips_member_hidden_after_creation() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let follower = SongcastStub::new("follower", "Office", false, true, None);
        let manager = manager_with(&catalog, &[Arc::clone(&leader), Arc::clone(&follower)]);

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let group = gm
            .create(vec!["leader".into(), "follower".into()], None, None)
            .await
            .unwrap();
        assert_eq!(follower.joins.load(Ordering::SeqCst), 1);

        // Hide the follower after the group exists, as a user would via device
        // settings. startup_relink runs without a request to reject on, so it
        // must not control the hidden member.
        let dev = manager.zone_device_id("follower").expect("follower zone");
        let mut hidden = crate::library::DeviceSettings::new(dev);
        hidden.hidden = true;
        manager.upsert_device_settings(&hidden).unwrap();
        assert!(manager.is_zone_hidden("follower"));

        gm.relink(&group.id).await.unwrap();
        assert_eq!(
            follower.joins.load(Ordering::SeqCst),
            1,
            "hidden member must not be re-joined on relink"
        );
    }

    #[tokio::test]
    async fn hidden_members_are_stripped_from_visible_listings() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let follower = SongcastStub::new("follower", "Office", false, true, None);
        let manager = manager_with(&catalog, &[Arc::clone(&leader), Arc::clone(&follower)]);

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        let group = gm
            .create(vec!["leader".into(), "follower".into()], None, None)
            .await
            .unwrap();
        assert_eq!(gm.list()[0].members.len(), 2);

        // Hide the follower after the group exists (e.g. the user hid the device).
        let dev = manager.zone_device_id("follower").expect("follower zone");
        let mut hidden = crate::library::DeviceSettings::new(dev);
        hidden.hidden = true;
        manager.upsert_device_settings(&hidden).unwrap();

        // The visible listing drops the hidden member; the group remains (leader).
        let listed = gm.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].members.len(), 1);
        assert_eq!(listed[0].members[0].zone_id, "leader");
        // The internal view still sees every member, so delete/relink are unaffected.
        assert_eq!(gm.get(&group.id).unwrap().members.len(), 2);
        // visible_view strips the hidden member for external responses.
        let vis = gm.visible_view(&gm.get(&group.id).unwrap()).unwrap();
        assert_eq!(vis.members.len(), 1);
        assert_eq!(vis.members[0].zone_id, "leader");
    }

    #[tokio::test]
    async fn relink_continues_past_an_unreachable_follower() {
        let catalog = Arc::new(Catalog::new_in_memory(vec![]));
        let leader = SongcastStub::new("leader", "Kitchen", true, true, Some("ohu://leader/sc"));
        let offline = SongcastStub::new("offline", "Office", false, true, None);
        let online = SongcastStub::new("online", "Bedroom", false, true, None);
        let manager = manager_with(
            &catalog,
            &[
                Arc::clone(&leader),
                Arc::clone(&offline),
                Arc::clone(&online),
            ],
        );

        let gm = GroupManager::new(Arc::clone(&catalog), Arc::clone(&manager));
        // "offline" is stored before "online", so the old abort-on-first-error
        // behaviour would have skipped the online follower.
        let group = gm
            .create(
                vec!["leader".into(), "offline".into(), "online".into()],
                None,
                None,
            )
            .await
            .unwrap();

        // Take the first follower offline and reset counters to observe relink.
        offline.fail_joins.store(true, Ordering::SeqCst);
        offline.joins.store(0, Ordering::SeqCst);
        online.joins.store(0, Ordering::SeqCst);

        // Relink reports the failure but must still re-link the follower behind it.
        assert!(gm.relink(&group.id).await.is_err());
        assert_eq!(offline.joins.load(Ordering::SeqCst), 0);
        assert_eq!(
            online.joins.load(Ordering::SeqCst),
            1,
            "online follower must be relinked past the unreachable one"
        );
    }
}
