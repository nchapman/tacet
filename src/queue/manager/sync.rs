use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::library::Track;
use crate::upnp::{Controller, DeviceEvent};

use super::listen::{
    FlushReason, flush_active_listen, sync_active_listen, tick_active_listen_if_playing,
};
use super::{Manager, Zone, ZoneInner, compute_next_index, is_live_playback};
use crate::queue::types::{AudioQuality, PlaybackState, RepeatMode, VolumeEvent};

struct PreloadTarget {
    next_index: i32,
    track: Track,
    quality: AudioQuality,
    expected_cur: i32,
    generation: u64,
}

impl PreloadTarget {
    fn matches(&self, zi: &ZoneInner) -> bool {
        zi.next_preloaded
            && zi.preload_generation == self.generation
            && zi.current_index == self.expected_cur
            && zi.next_index == self.next_index
    }
}

impl Manager {
    // Only actual renderer reports count, not optimistic PLAYING states on command
    // dispatch, queue loads, preloads, or requests to the public relay.
    fn confirm_radio_start(
        self: &Arc<Self>,
        zi: &mut ZoneInner,
        zone_id: &str,
        state: PlaybackState,
        uri: &str,
    ) {
        if !is_live_playback(zi) || state == PlaybackState::Stopped {
            zi.confirmed_radio_item = None;
            return;
        }
        let item = &zi.queue[zi.current_index as usize];
        if state != PlaybackState::Playing
            || zi.confirmed_radio_item.as_ref() == Some(&item.item_id)
        {
            return;
        }
        // A player can report PLAYING before its play command returns. Match the
        // per-enqueue trace, not a stale current URI or a station's display name.
        let Some(trace) = super::radio_trace(&item.track, zone_id) else {
            return;
        };
        if uri.is_empty() && zi.user_stopped {
            return;
        }
        let uri = if uri.is_empty() { &zi.current_uri } else { uri };
        if !uri.ends_with(&format!("&trace={trace}")) {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        zi.confirmed_radio_item = Some(item.item_id.clone());
        let id = item.track.external_id.clone();
        let uuid = item.track.radio_station_uuid.clone();
        let entry = item.track.radio_directory_entry.clone();
        let started_at = Utc::now().timestamp_micros();
        let manager = Arc::clone(self);
        runtime.spawn_blocking(move || {
            match manager.catalog.record_radio_start(
                &id,
                uuid.as_deref(),
                started_at,
                entry.as_deref(),
            ) {
                Ok(()) => manager.broadcast("radio.library.updated", &serde_json::json!({})),
                Err(error) => tracing::warn!(%error, "failed to record internet radio start"),
            }
        });
    }

    /// Handles push events from UPnP GENA or remote HTTP/SSE players.
    #[expect(clippy::too_many_lines)]
    pub fn apply_device_event(self: &Arc<Self>, ev: DeviceEvent) {
        self.log_event("gena", &ev.renderer_id, &ev);
        let Some(z) = self.get_zone(&ev.renderer_id) else {
            return;
        };

        let mut need_advance = false;
        let need_preload;
        let mut recorded_event = None;
        let advance_rev: u64;

        let (ctrl, vol_ev, pb_ev) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ctrl = Arc::clone(&zi.ctrl);
            let prev_state = PlaybackState::normalize(&zi.status.state);
            let had_external = zi.external_track.is_some();
            let eff_state = if ev.has_state {
                ev.state.as_str()
            } else {
                zi.status.state.as_str()
            };
            let eff_uri = if ev.has_track_uri && !ev.track_uri.is_empty() {
                ev.track_uri.as_str()
            } else {
                zi.status.track_uri.as_str()
            };
            let foreign =
                is_external_playback(&zi, eff_state, eff_uri, ev.track_meta.as_ref(), None);
            let (vol_changed, mut pb_changed) =
                apply_event_fields(&mut zi, &ev.renderer_id, &ev, foreign);
            let new_state = PlaybackState::normalize(&zi.status.state);

            if foreign {
                recorded_event =
                    flush_active_listen(&mut zi, &ev.renderer_id, FlushReason::Interrupted);
            }

            let uri = zi.status.track_uri.clone();
            let (transitioned, gapless_ev) =
                detect_gapless_transition(&mut zi, &ev.renderer_id, &uri);
            if transitioned {
                pb_changed = true;
                if recorded_event.is_none() {
                    recorded_event = gapless_ev;
                }
            }

            // An early play acknowledgment can precede finish_start_locked's URI
            // update and look foreign. Its exact enqueue trace is authoritative.
            if ev.has_state && (!foreign || ev.has_track_uri) {
                self.confirm_radio_start(
                    &mut zi,
                    &ev.renderer_id,
                    PlaybackState::normalize(&ev.state),
                    &ev.track_uri,
                );
            }

            // Ignore GENA initial snapshot (seq == 0 on AVTransport) to avoid spurious advances.
            let is_gena_initial = ev.service == "AVTransport" && ev.seq == 0;
            let natural_stop = !foreign
                && !had_external
                && !is_gena_initial
                && !zi.user_stopped
                && zi.loaded_at.elapsed() > Duration::from_secs(2)
                && prev_state == PlaybackState::Playing
                && new_state == PlaybackState::Stopped
                && zi.last_command_at.elapsed() > Duration::from_secs(3);
            if natural_stop {
                if ctrl.as_queue_controller().is_none() {
                    need_advance = true;
                } else if recorded_event.is_none() {
                    recorded_event =
                        flush_active_listen(&mut zi, &ev.renderer_id, FlushReason::NaturalEnd);
                }
            }
            if !foreign
                && zi.external_track.is_none()
                && let Some(ev_rec) = sync_active_listen(&mut zi, &ev.renderer_id, new_state)
                && recorded_event.is_none()
            {
                recorded_event = Some(ev_rec);
            }

            if vol_changed || pb_changed {
                zi.revision += 1;
            }
            advance_rev = zi.revision;
            need_preload = if foreign {
                None
            } else {
                arm_gapless_preload(&mut zi, &ctrl, new_state)
            };

            let ve = vol_changed.then(|| VolumeEvent {
                zone_id: ev.renderer_id.clone(),
                revision: zi.revision,
                volume: zi.status.volume,
                muted: zi.status.muted,
            });
            let pe = pb_changed.then(|| self.make_playback_event(&ev.renderer_id, &zi));
            (ctrl, ve, pe)
        };

        if let Some(rec) = recorded_event {
            self.record_play_event_async(rec);
        }
        if let Some(ve) = vol_ev {
            self.emit("zone.volume", &ev.renderer_id, &ve);
        }
        if let Some(pe) = pb_ev {
            self.emit("zone.playback", &ev.renderer_id, &pe);
        }

        if let Some(target) = need_preload {
            let mgr = Arc::clone(self);
            let z_clone = Arc::clone(&z);
            tokio::spawn(async move {
                mgr.preload_next_if_unchanged(&z_clone, &ctrl, target).await;
            });
        }
        if need_advance {
            let mgr = Arc::clone(self);
            let zid = ev.renderer_id;
            let z_clone = Arc::clone(&z);
            tokio::spawn(async move {
                mgr.advance_if_unchanged(&zid, &z_clone, advance_rev).await;
            });
        }
    }

    async fn preload_next_if_unchanged(
        &self,
        z: &Zone,
        ctrl: &Arc<dyn Controller>,
        target: PreloadTarget,
    ) {
        let Ok((mi, _)) = self
            .build_media_item(&target.track, ctrl, target.quality)
            .await
        else {
            clear_preload_if_matching(z, &target, false);
            return;
        };
        let _op = z.op_mu.lock().await;
        {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !target.matches(&zi) {
                return;
            }
            // Identical URLs give us no way to tell a handoff from another
            // position tick. Let natural-stop advancement load this occurrence.
            if mi.url == zi.current_uri {
                zi.next_preloaded = false;
                zi.next_index = -1;
                return;
            }
        }
        match ctrl.set_next_uri(&mi).await {
            Ok(()) => {
                let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                if target.matches(&zi) {
                    zi.next_uri = mi.url;
                }
            }
            Err(e) if e.is_action_unsupported() => {
                clear_preload_if_matching(z, &target, true);
            }
            Err(_) => {
                clear_preload_if_matching(z, &target, false);
            }
        }
    }

    async fn advance_if_unchanged(&self, zone_id: &str, z: &Zone, expected_rev: u64) {
        let _op = z.op_mu.lock().await;
        let (next_idx, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if zi.revision != expected_rev {
                return;
            }
            let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::NaturalEnd);
            (compute_next_index(&zi), flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        if let Some(ni) = next_idx
            && let Err(e) = self.play_index_locked(zone_id, z, ni as usize).await
        {
            self.emit_zone_error(zone_id, "ADVANCE_FAILED", e.to_string(), true);
        }
    }

    pub(super) fn start_poll_loop(self: &Arc<Self>) {
        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = mgr.stop.cancelled() => break,
                    _ = tick.tick() => {
                        mgr.poll_all_zones().await;
                        // Zone state is fresh after polling: retry any dual-protocol
                        // evictions deferred while the UPnP twin was still playing.
                        mgr.retry_deferred_evictions();
                    }
                }
            }
        });
    }

    async fn poll_all_zones(self: &Arc<Self>) {
        let snapshot: Vec<(String, Arc<Zone>)> = {
            let g = self.zones.read().unwrap_or_else(|e| e.into_inner());
            g.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect()
        };
        for (_, z) in &snapshot {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            tick_active_listen_if_playing(&mut zi);
        }
        let futs = snapshot
            .into_iter()
            .map(|(zone_id, z)| async move { self.poll_one_zone(zone_id, z).await });
        futures_util::future::join_all(futs).await;
    }

    fn poll_controller_if_due(&self, zone_id: &str, z: &Zone) -> Option<Arc<dyn Controller>> {
        let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        let info = zi.ctrl.info();
        if info.kind == "player" || zi.ctrl.push_connected() {
            return None;
        }
        if info.kind == "cast" && zi.status.state == "STOPPED" {
            return None;
        }
        let has_gena = self
            .gena
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|g| g.is_active(zone_id));
        let near_end = zi.status.state == "PLAYING"
            && zi.status.duration > Duration::ZERO
            && zi.status.duration.saturating_sub(zi.status.position) <= Duration::from_secs(15);
        let recently_commanded = zi.last_command_at.elapsed() < Duration::from_secs(8);
        let cadence = match zi.status.state.as_str() {
            "PLAYING" if near_end || recently_commanded => Duration::from_secs(2),
            "PLAYING" => Duration::from_secs(if has_gena { 15 } else { 3 }),
            "TRANSITIONING" => Duration::from_secs(2),
            _ => Duration::from_secs(if has_gena { 60 } else { 10 }),
        };
        if zi.last_poll.elapsed() < cadence.saturating_sub(Duration::from_millis(200)) {
            return None;
        }
        zi.last_poll = Instant::now();
        Some(Arc::clone(&zi.ctrl))
    }

    #[expect(clippy::too_many_lines)]
    pub(super) async fn poll_one_zone(self: &Arc<Self>, zone_id: String, z: Arc<Zone>) {
        let Some(ctrl) = self.poll_controller_if_due(&zone_id, &z) else {
            return;
        };
        let Ok(st) = ctrl.status().await else {
            return;
        };
        self.log_event("poll", &zone_id, &st);

        let mut need_advance = false;
        let need_preload;
        let mut recorded_event = None;
        let advance_rev: u64;

        let (vol_ev, pb_ev) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let prev_state = PlaybackState::normalize(&zi.status.state);
            let had_external = zi.external_track.is_some();
            let prev_pos = zi.status.position;
            let prev_dur = zi.status.duration;
            let device_idx = st
                .has_queue_index
                .then_some(st.queue_index)
                .and_then(|idx| server_queue_index(&zi, idx));
            let foreign = is_external_playback(
                &zi,
                &st.state,
                &st.track_uri,
                st.track_meta.as_ref(),
                device_idx,
            );
            let repeat_one_via_manager = is_manager_repeat_one(&zi, &ctrl);
            let suppress_device_index =
                should_suppress_device_index(&zi, &st, foreign, repeat_one_via_manager);

            let (vol_changed, mut pb_changed) = apply_poll_status(
                &mut zi,
                &zone_id,
                &st,
                !foreign && !suppress_device_index,
                foreign,
            );
            let new_state = PlaybackState::normalize(&zi.status.state);

            if foreign {
                recorded_event = flush_active_listen(&mut zi, &zone_id, FlushReason::Interrupted);
            } else if suppress_device_index {
                recorded_event = flush_active_listen(&mut zi, &zone_id, FlushReason::NaturalEnd);
                need_advance = true;
            }

            let (transitioned, gapless_ev) =
                detect_gapless_transition(&mut zi, &zone_id, &st.track_uri);
            if transitioned {
                pb_changed = true;
                if recorded_event.is_none() {
                    recorded_event = gapless_ev;
                }
            }

            if !foreign && !suppress_device_index {
                self.confirm_radio_start(&mut zi, &zone_id, new_state, &st.track_uri);
            }

            // Detect native RepeatMode::One loop wraparound on Cast/LinkPlay so each repeat
            // emits its own play event instead of accumulating into one giant listen.
            if !foreign
                && recorded_event.is_none()
                && ctrl.as_queue_controller().is_some()
                && zi.repeat == RepeatMode::One
                && new_state == PlaybackState::Playing
                && st.has_position
                && !prev_dur.is_zero()
                && prev_pos >= prev_dur / 2
                && st.position < Duration::from_secs(10)
                && zi.last_command_at.elapsed() > Duration::from_secs(3)
            {
                recorded_event = flush_active_listen(&mut zi, &zone_id, FlushReason::NaturalEnd);
            }

            let natural_stop = !foreign
                && !had_external
                && !zi.user_stopped
                && zi.loaded_at.elapsed() > Duration::from_secs(2)
                && prev_state == PlaybackState::Playing
                && new_state == PlaybackState::Stopped
                && zi.last_command_at.elapsed() > Duration::from_secs(3);
            if natural_stop {
                if ctrl.as_queue_controller().is_none() || repeat_one_via_manager {
                    need_advance = true;
                } else if recorded_event.is_none() {
                    recorded_event =
                        flush_active_listen(&mut zi, &zone_id, FlushReason::NaturalEnd);
                }
            }
            if !foreign
                && zi.external_track.is_none()
                && let Some(ev_rec) = sync_active_listen(&mut zi, &zone_id, new_state)
                && recorded_event.is_none()
            {
                recorded_event = Some(ev_rec);
            }

            if vol_changed || pb_changed {
                zi.revision += 1;
            }
            advance_rev = zi.revision;
            need_preload = if foreign {
                None
            } else {
                arm_gapless_preload(&mut zi, &ctrl, new_state)
            };

            let ve = vol_changed.then(|| VolumeEvent {
                zone_id: zone_id.clone(),
                revision: zi.revision,
                volume: zi.status.volume,
                muted: zi.status.muted,
            });
            let pe = pb_changed.then(|| self.make_playback_event(&zone_id, &zi));
            (ve, pe)
        };

        if let Some(rec) = recorded_event {
            self.record_play_event_async(rec);
        }
        if let Some(ve) = vol_ev {
            self.emit("zone.volume", &zone_id, &ve);
        }
        if let Some(pe) = pb_ev {
            self.emit("zone.playback", &zone_id, &pe);
        }
        if let Some(target) = need_preload {
            self.preload_next_if_unchanged(&z, &ctrl, target).await;
        }
        if need_advance {
            self.advance_if_unchanged(&zone_id, &z, advance_rev).await;
        }
    }
}

fn apply_event_fields(
    zi: &mut ZoneInner,
    zone_id: &str,
    ev: &DeviceEvent,
    foreign: bool,
) -> (bool, bool) {
    let mut vol_changed = false;
    let mut pb_changed = false;

    if ev.has_volume && zi.status.volume != ev.volume {
        zi.status.volume = ev.volume;
        zi.status.has_vol_value = true;
        vol_changed = true;
    }
    if ev.has_mute && zi.status.muted != ev.muted {
        zi.status.muted = ev.muted;
        zi.status.has_mute_val = true;
        vol_changed = true;
    }
    let prev_norm = PlaybackState::normalize(&zi.status.state);
    if ev.has_state && zi.status.state != ev.state {
        zi.status.state = ev.state.clone();
        pb_changed = true;
        // Re-anchor clock on any transition into Playing when the event carries no position
        // (covers hardware resume from pause and post-load/post-seek buffering).
        if prev_norm != PlaybackState::Playing
            && PlaybackState::normalize(&zi.status.state) == PlaybackState::Playing
            && !ev.has_position
        {
            zi.position_updated_at = Utc::now();
        }
    }
    if ev.has_position {
        let seek_settling = zi.last_seek_at.elapsed() < Duration::from_secs(2);
        let stale_after_seek =
            seek_settling && ev.position.abs_diff(zi.status.position) > Duration::from_secs(3);
        if !stale_after_seek {
            let changed = zi.status.position != ev.position;
            // Mirror the poll path: a playing renderer stuck at 0 (live/stream source) must
            // re-stamp the anchor or the interpolated clock drifts without bound on event-only
            // zones whose poll timer is disabled.
            let new_norm = PlaybackState::normalize(&zi.status.state);
            let stuck_at_zero = ev.position.is_zero()
                && matches!(new_norm, PlaybackState::Playing | PlaybackState::Buffering)
                && Utc::now().signed_duration_since(zi.position_updated_at)
                    > chrono::Duration::seconds(1);
            zi.status.position = ev.position;
            zi.status.has_position = true;
            if changed || prev_norm != PlaybackState::Playing || stuck_at_zero {
                zi.position_updated_at = Utc::now();
                pb_changed = true;
            }
        }
    }
    if ev.has_track_uri && !ev.track_uri.is_empty() {
        zi.status.track_uri = ev.track_uri.clone();
    }
    if foreign {
        if let Some(ref meta) = ev.track_meta {
            // Pass the event's own duration (zero when absent), not `status.duration`, so a new
            // external track doesn't inherit the previous track's length on the GENA path.
            let ev_dur = if ev.has_duration {
                ev.duration
            } else {
                Duration::ZERO
            };
            if sync_external_track(zi, zone_id, meta, ev_dur, !ev.has_position) {
                pb_changed = true;
            }
        } else if zi.external_track.is_none() && zi.status.state != "STOPPED" {
            zi.status.state = "STOPPED".into();
            pb_changed = true;
        }
    } else if zi.external_track.is_some() {
        let cur_state = PlaybackState::normalize(&zi.status.state);
        let uri_is_ours = ev.has_track_uri
            && !ev.track_uri.is_empty()
            && (ev.track_uri == zi.current_uri
                || (!zi.next_uri.is_empty() && ev.track_uri == zi.next_uri));
        if matches!(cur_state, PlaybackState::Stopped | PlaybackState::Idle) || uri_is_ours {
            zi.external_track = None;
            zi.external_artwork_url = None;
            pb_changed = true;
        }
    }
    if update_reported_duration(zi, ev.has_duration.then_some(ev.duration), foreign) {
        pb_changed = true;
    }
    (vol_changed, pb_changed)
}

fn is_foreign_track_uri(zi: &ZoneInner, uri: &str) -> bool {
    if uri.is_empty() || zi.current_uri.is_empty() {
        return false;
    }
    if uri == zi.current_uri || (!zi.next_uri.is_empty() && uri == zi.next_uri) {
        return false;
    }
    !uri.contains("/media/local/") && !uri.contains("/media/qobuz/")
}

fn matches_queued_track_title(
    zi: &ZoneInner,
    title: &str,
    device_queue_index: Option<i32>,
) -> bool {
    let t = title.trim();
    if t.is_empty() {
        return false;
    }
    let matches_idx = |idx: i32| -> bool {
        idx >= 0
            && (idx as usize) < zi.queue.len()
            && zi.queue[idx as usize]
                .track
                .title
                .trim()
                .eq_ignore_ascii_case(t)
    };
    if matches_idx(zi.current_index) || matches_idx(zi.next_index) {
        return true;
    }
    if compute_next_index(zi).is_some_and(matches_idx) {
        return true;
    }
    if zi.ctrl.as_queue_controller().is_some()
        && (zi.active_quality.is_some() || zi.restored_unplayed)
        && !zi.user_stopped
        && device_queue_index.is_some_and(matches_idx)
    {
        return true;
    }
    false
}

/// Returns true when the renderer is playing a track that this Tacet instance did not load —
/// either because another controller (another Tacet server, WiiM app, Qobuz/Spotify Connect)
/// took over the speaker, or because Tacet just connected to a speaker that was already playing.
fn is_external_playback(
    zi: &ZoneInner,
    state: &str,
    track_uri: &str,
    track_meta: Option<&crate::upnp::TransportTrackMeta>,
    device_queue_index: Option<i32>,
) -> bool {
    let norm_state = PlaybackState::normalize(state);
    let active = matches!(
        norm_state,
        PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Buffering
    );
    if !active {
        return false;
    }
    if !track_uri.is_empty()
        && (track_uri == zi.current_uri || (!zi.next_uri.is_empty() && track_uri == zi.next_uri))
    {
        return false;
    }
    // A native queue may auto-advance before updating the title metadata.
    if !track_uri.is_empty()
        && zi.active_quality.is_some()
        && !zi.user_stopped
        && zi.ctrl.as_queue_controller().is_some()
        && zi
            .queue
            .get(device_queue_index.unwrap_or(zi.current_index) as usize)
            .filter(|item| item.track.is_live())
            .and_then(|item| zi.native_media.get(&item.item_id))
            .is_some_and(|(url, _)| url == track_uri)
    {
        return false;
    }
    // Once in external mode, stay external until playback stops or our own URI returns.
    if zi.external_track.is_some() {
        return true;
    }
    // Give our own SetAVTransportURI / native queue jump a brief grace window to settle on the
    // hardware (native queue `play_index` clears `current_uri`, so check `loaded_at` regardless).
    if zi.loaded_at.elapsed() < Duration::from_secs(3) {
        return false;
    }
    // Native-queue renderers (WiiM/LinkPlay, Cast, OpenHome) may report a different/empty URI
    // after device-side auto-advance or queue jumps; if Tacet owns playback and the reported
    // title matches our current, next, or device-indexed queued track, keep Tacet's rich Track.
    // `active_quality` is in-memory only and is not restored on restart, so also accept the match
    // for a restored-but-unplayed queue: a renderer still playing Tacet's persisted queue must not
    // be misclassified as external after a server restart. A freshly-queued, never-started zone is
    // NOT covered (`restored_unplayed` false), so foreign playback there is still detected.
    if zi.ctrl.as_queue_controller().is_some()
        && (zi.active_quality.is_some() || zi.restored_unplayed)
        && !zi.user_stopped
        && let Some(meta) = track_meta
        && matches_queued_track_title(zi, &meta.title, device_queue_index)
    {
        return false;
    }
    if zi.current_uri.is_empty() {
        return track_meta.is_some();
    }
    if is_foreign_track_uri(zi, track_uri) {
        return true;
    }
    // Another Tacet server or input (Spotify Connect, AirPlay, Bluetooth, Optical) playing a
    // different track on the same speaker: its URI may be empty or contain `/media/...`, so
    // compare track metadata against our queued track.
    if let Some(meta) = track_meta
        && !matches_queued_track_title(zi, &meta.title, device_queue_index)
    {
        return true;
    }
    false
}

fn is_renderer_lan_https_url(raw: &str, renderer_host: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    // `host` comes from Url::host_str(), which brackets IPv6 literals; strip them before parsing.
    let Ok(renderer_ip) = renderer_host
        .trim()
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
    else {
        return false;
    };
    let url_ip = match url.host() {
        Some(url::Host::Ipv4(ip)) => Some(std::net::IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => Some(std::net::IpAddr::V6(ip)),
        _ => None,
    };
    url_ip.is_some_and(|ip| ip == renderer_ip && crate::upnp::is_allowed_renderer_ip(ip))
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn sync_external_track(
    zi: &mut ZoneInner,
    zone_id: &str,
    meta: &crate::upnp::TransportTrackMeta,
    duration: Duration,
    reset_pos_on_track_change: bool,
) -> bool {
    let dur_sec = duration.as_secs_f64().round() as i32;
    let renderer_host = zi.ctrl.info().host;
    let is_lan_art = is_renderer_lan_https_url(&meta.artwork_url, &renderer_host);
    let same_track = zi.external_track.as_ref().is_some_and(|existing| {
        existing
            .title
            .trim()
            .eq_ignore_ascii_case(meta.title.trim())
            && existing
                .artist
                .trim()
                .eq_ignore_ascii_case(meta.artist.trim())
            && existing
                .album
                .trim()
                .eq_ignore_ascii_case(meta.album.trim())
    });
    // Renderers like WiiM often emit the upstream CDN artwork URL first and rewrite it a beat
    // later to a locally cached `https://<lan-ip>/data/lmp_cover_...jpeg` URL (or rotate its
    // suffix). Keep the existing non-empty display URL for the same track to avoid double-fades;
    // when both old and new URLs are LAN-HTTPS, refresh `external_artwork_url` in case the device
    // deleted the older cached filename.
    let (display_art, upstream_lan_art) = if same_track
        && let Some(ref existing) = zi.external_track
        && !existing.artwork_url.is_empty()
    {
        let refreshed_upstream = if is_lan_art && zi.external_artwork_url.is_some() {
            Some(meta.artwork_url.clone())
        } else {
            zi.external_artwork_url.clone()
        };
        (existing.artwork_url.clone(), refreshed_upstream)
    } else if is_lan_art {
        let enc =
            percent_encoding::utf8_percent_encode(zone_id, percent_encoding::NON_ALPHANUMERIC);
        let ver = fnv1a_64(meta.artwork_url.as_bytes());
        (
            format!("/api/v2/zones/{enc}/external-art?v={ver:x}"),
            Some(meta.artwork_url.clone()),
        )
    } else {
        (meta.artwork_url.clone(), None)
    };
    let effective_dur = if dur_sec > 0 {
        dur_sec
    } else if same_track {
        zi.external_track
            .as_ref()
            .map_or(0, |existing| existing.duration_sec)
    } else {
        0
    };
    // Use the same normalized comparison as `same_track` so case/whitespace jitter between
    // events doesn't rebuild the track (and churn revision/SSE) on every poll.
    let changed = match zi.external_track {
        Some(ref existing) => {
            !same_track
                || existing.artwork_url != display_art
                || (effective_dur > 0 && existing.duration_sec != effective_dur)
        }
        None => true,
    };
    // Even if display URL stayed stable, keep upstream LAN URL fresh for new tabs.
    zi.external_artwork_url = upstream_lan_art;
    if changed {
        // Reset on ANY track change (including the first external takeover, where was_external
        // is false): a metadata-only event otherwise leaves the previous Tacet track's position
        // attached to the new external track for the whole session.
        if !same_track && reset_pos_on_track_change {
            zi.status.position = Duration::ZERO;
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
        }
        zi.external_track = Some(crate::library::Track {
            title: meta.title.clone(),
            artist: meta.artist.clone(),
            album: meta.album.clone(),
            artwork_url: display_art,
            duration_sec: effective_dur.max(0),
            available: true,
            ..Default::default()
        });
        // Don't let a new external track inherit the previous track's length in `status.duration`
        // (snapshot/events prefer it over the track's own duration); write the resolved value,
        // including zero when the renderer reports none.
        zi.status.duration = Duration::from_secs(effective_dur.max(0) as u64);
        zi.active_quality = None;
        zi.next_preloaded = false;
        zi.next_uri.clear();
        zi.next_index = -1;
    }
    changed
}

// Ownership checks need the server item (notably for radio URLs without metadata).
// Dirty-queue advance detection instead compares the raw device slot used at load time.
fn server_queue_index(zi: &ZoneInner, device_index: i32) -> Option<i32> {
    match zi.native_index_override {
        None => Some(device_index),
        Some(current) if device_index == current => Some(zi.current_index),
        Some(_) => zi
            .queue
            .iter()
            .enumerate()
            .filter(|(_, item)| zi.native_media.contains_key(&item.item_id))
            .nth(usize::try_from(device_index).ok()?)
            .map(|(i, _)| i as i32),
    }
}

fn should_suppress_device_index(
    zi: &ZoneInner,
    st: &crate::upnp::TransportStatus,
    foreign: bool,
    repeat_one_via_manager: bool,
) -> bool {
    !foreign && (repeat_one_via_manager || zi.native_queue_dirty) && device_advanced_index(zi, st)
}

fn is_manager_repeat_one(zi: &ZoneInner, ctrl: &Arc<dyn Controller>) -> bool {
    zi.repeat == RepeatMode::One
        && ctrl
            .as_queue_controller()
            .is_some_and(|qc| !qc.supports_repeat_one())
}

fn device_advanced_index(zi: &ZoneInner, st: &crate::upnp::TransportStatus) -> bool {
    st.has_queue_index
        && st.queue_index >= 0
        && st.queue_index != zi.native_index_override.unwrap_or(zi.current_index)
        && zi.last_command_at.elapsed() > Duration::from_secs(3)
}

fn apply_poll_status(
    zi: &mut ZoneInner,
    zone_id: &str,
    st: &crate::upnp::TransportStatus,
    accept_queue_index: bool,
    foreign: bool,
) -> (bool, bool) {
    let mut vol_changed = false;
    let mut pb_changed = false;

    if st.has_vol_value && st.volume != zi.status.volume {
        zi.status.volume = st.volume;
        vol_changed = true;
    }
    if st.has_mute_val && st.muted != zi.status.muted {
        zi.status.muted = st.muted;
        vol_changed = true;
    }
    if !st.track_uri.is_empty() {
        zi.status.track_uri = st.track_uri.clone();
    }
    let prev_norm = PlaybackState::normalize(&zi.status.state);
    if foreign {
        if let Some(ref meta) = st.track_meta {
            if st.state != zi.status.state {
                zi.status.state = st.state.clone();
                pb_changed = true;
            }
            if sync_external_track(zi, zone_id, meta, st.duration, !st.has_position) {
                pb_changed = true;
            }
        } else if zi.external_track.is_none() && is_foreign_track_uri(zi, &st.track_uri) {
            if zi.status.state != "STOPPED" {
                zi.status.state = "STOPPED".into();
                pb_changed = true;
            }
        } else if st.state != zi.status.state {
            zi.status.state = st.state.clone();
            pb_changed = true;
        }
    } else {
        if st.state != zi.status.state {
            zi.status.state = st.state.clone();
            pb_changed = true;
        }
        if zi.external_track.is_some() {
            let cur_state = PlaybackState::normalize(&zi.status.state);
            let uri_is_ours = !st.track_uri.is_empty()
                && (st.track_uri == zi.current_uri
                    || (!zi.next_uri.is_empty() && st.track_uri == zi.next_uri));
            if matches!(cur_state, PlaybackState::Stopped | PlaybackState::Idle) || uri_is_ours {
                zi.external_track = None;
                zi.external_artwork_url = None;
                pb_changed = true;
            }
        }
    }
    let new_norm = PlaybackState::normalize(&zi.status.state);
    if st.has_position {
        let seek_settling = zi.last_seek_at.elapsed() < Duration::from_secs(2);
        let stale_after_seek =
            seek_settling && st.position.abs_diff(zi.status.position) > Duration::from_secs(3);
        if !stale_after_seek {
            let diff = zi.status.position.abs_diff(st.position);
            let pos_changed = zi.status.position != st.position;
            // Only a *playing* renderer stuck at 0 needs a clock re-stamp; a paused/stopped zone
            // sitting at 00:00 must not emit a playback event on every poll forever.
            let stuck_at_zero = st.position.is_zero()
                && matches!(new_norm, PlaybackState::Playing | PlaybackState::Buffering)
                && Utc::now().signed_duration_since(zi.position_updated_at)
                    > chrono::Duration::seconds(1);
            zi.status.position = st.position;
            // Don't re-stamp `position_updated_at` on a duplicate whole-second poll while playing,
            // which otherwise shifts the interpolated clock backward by up to ~1s.
            if pos_changed
                || prev_norm != PlaybackState::Playing
                || new_norm != PlaybackState::Playing
                || stuck_at_zero
            {
                zi.position_updated_at = Utc::now();
                if stuck_at_zero {
                    pb_changed = true;
                }
            }
            if diff >= Duration::from_secs(1) {
                pb_changed = true;
            }
        }
    } else if prev_norm != PlaybackState::Playing && new_norm == PlaybackState::Playing {
        zi.position_updated_at = Utc::now();
    }
    if accept_queue_index && !foreign && apply_reported_queue_index(zi, st) {
        pb_changed = true;
    }
    if update_reported_duration(zi, Some(st.duration), foreign) {
        pb_changed = true;
    }
    (vol_changed, pb_changed)
}

fn apply_reported_queue_index(zi: &mut ZoneInner, st: &crate::upnp::TransportStatus) -> bool {
    if zi.external_track.is_some()
        || zi.native_queue_dirty
        || !st.has_queue_index
        || st.queue_index < 0
        || (st.queue_index as usize) >= zi.queue.len()
        || st.queue_index == zi.current_index
        || zi.last_command_at.elapsed() <= Duration::from_secs(3)
    {
        return false;
    }
    let was_live = is_live_playback(zi);
    zi.current_index = st.queue_index;
    let item = &zi.queue[st.queue_index as usize];
    let loaded = zi.native_media.get(&item.item_id);
    if !st.track_uri.is_empty() {
        zi.current_uri = st.track_uri.clone();
    } else if item.track.is_live() || was_live {
        zi.current_uri = loaded.map(|(uri, _)| uri.clone()).unwrap_or_default();
    }
    zi.next_preloaded = false;
    zi.next_uri.clear();
    zi.next_index = -1;
    if let Some((_, quality)) = loaded {
        zi.active_quality = Some(*quality);
    } else if item.track.is_live() {
        zi.active_quality = None;
    } else if was_live {
        zi.active_quality = Some(zi.audio_quality);
    }
    true
}

fn update_reported_duration(zi: &mut ZoneInner, reported: Option<Duration>, foreign: bool) -> bool {
    let duration = if !foreign && is_live_playback(zi) {
        Duration::ZERO
    } else if let Some(duration) = reported.filter(|d| !d.is_zero()) {
        duration
    } else {
        return false;
    };
    let changed = zi.status.duration != duration;
    zi.status.duration = duration;
    changed
}

fn detect_gapless_transition(
    zi: &mut ZoneInner,
    zone_id: &str,
    track_uri: &str,
) -> (bool, Option<crate::library::PlayEventRecord>) {
    if zi.next_preloaded
        && !track_uri.is_empty()
        && track_uri == zi.next_uri
        && zi.next_index >= 0
        && (zi.next_index as usize) < zi.queue.len()
    {
        let flushed = flush_active_listen(zi, zone_id, FlushReason::NaturalEnd);
        zi.current_index = zi.next_index;
        zi.current_uri = zi.next_uri.clone();
        zi.next_preloaded = false;
        zi.next_uri.clear();
        zi.next_index = -1;
        let tr = zi.queue[zi.current_index as usize].track.clone();
        zi.status.position = Duration::ZERO;
        zi.status.duration = Duration::from_secs(tr.duration_sec.max(0) as u64);
        zi.loaded_at = Instant::now();
        zi.position_updated_at = Utc::now();
        return (true, flushed);
    }
    (false, None)
}

/// Optimistically marks `next_preloaded` under lock so rapid position ticks cannot spawn
/// duplicate `set_next_uri` calls (cleared on failure in `preload_next_if_unchanged`).
fn arm_gapless_preload(
    zi: &mut ZoneInner,
    ctrl: &Arc<dyn Controller>,
    new_state: PlaybackState,
) -> Option<PreloadTarget> {
    if new_state == PlaybackState::Playing
        && zi.external_track.is_none()
        && !zi.next_preloaded
        && !zi.set_next_unsupported
        && ctrl.as_queue_controller().is_none()
        && !zi.status.duration.is_zero()
        && zi.status.duration.saturating_sub(zi.status.position) <= Duration::from_secs(25)
        && let Some(n) = compute_next_index(zi)
        && n != zi.current_index
        && !zi.queue[n as usize].track.is_live()
        // Avoid resolving the same track again on every tick near its end.
        && let Some(current) = super::current_queue_track(zi)
        && (current.id.is_empty() || current.id != zi.queue[n as usize].track.id)
    {
        // Queue edits can re-arm the very same indices while media is resolving.
        zi.preload_generation += 1;
        zi.next_preloaded = true;
        zi.next_index = n;
        return Some(PreloadTarget {
            next_index: n,
            track: zi.queue[n as usize].track.clone(),
            quality: zi.audio_quality,
            expected_cur: zi.current_index,
            generation: zi.preload_generation,
        });
    }
    None
}

fn clear_preload_if_matching(z: &Zone, target: &PreloadTarget, mark_unsupported: bool) {
    let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
    if target.matches(&zi) {
        zi.set_next_unsupported |= mark_unsupported;
        zi.next_preloaded = false;
        zi.next_uri.clear();
        zi.next_index = -1;
    }
}

#[cfg(test)]
mod tests {
    use super::is_renderer_lan_https_url;
    use super::{ZoneInner, apply_event_fields, sync_external_track};
    use crate::queue::types::{AudioQuality, RepeatMode};
    use crate::upnp::{Controller, DeviceEvent, RendererInfo, TransportStatus, TransportTrackMeta};
    use chrono::Utc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct StubCtrl;
    #[async_trait::async_trait]
    impl Controller for StubCtrl {
        fn info(&self) -> RendererInfo {
            RendererInfo {
                id: "z".into(),
                kind: "upnp".into(),
                name: "Stub".into(),
                ..Default::default()
            }
        }
        fn local_ip(&self) -> String {
            "127.0.0.1".into()
        }
        async fn set_uri(&self, _: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_next_uri(&self, _: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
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
    }

    fn test_zone() -> ZoneInner {
        ZoneInner {
            ctrl: Arc::new(StubCtrl),
            queue: vec![],
            original_queue: vec![],
            current_index: -1,
            shuffle: false,
            repeat: RepeatMode::default(),
            revision: 0,
            status: TransportStatus::default(),
            position_updated_at: Utc::now(),
            current_uri: String::new(),
            next_uri: String::new(),
            next_index: -1,
            audio_quality: AudioQuality::default(),
            active_quality: None,
            next_preloaded: false,
            preload_generation: 0,
            set_next_unsupported: false,
            native_queue_dirty: false,
            native_index_override: None,
            native_quality_changed: false,
            native_media: Default::default(),
            user_stopped: false,
            loaded_at: Instant::now(),
            active_listen: None,
            confirmed_radio_item: None,
            last_command_at: Instant::now(),
            last_seek_at: Instant::now(),
            last_poll: Instant::now(),
            external_track: None,
            external_artwork_url: None,
            restored_unplayed: false,
            engine_dirty: false,
        }
    }

    fn position_event(position: Duration) -> DeviceEvent {
        DeviceEvent {
            renderer_id: "z".into(),
            service: "AVTransport".into(),
            seq: 1,
            has_state: true,
            state: "PLAYING".into(),
            has_position: true,
            position,
            has_track_uri: false,
            track_uri: String::new(),
            track_meta: None,
            has_duration: false,
            duration: Duration::ZERO,
            has_volume: false,
            volume: 0,
            has_mute: false,
            muted: false,
        }
    }

    #[test]
    fn event_stuck_at_zero_while_playing_reanchors_clock() {
        let mut zi = test_zone();
        zi.status.state = "PLAYING".into();
        zi.status.position = Duration::ZERO;
        zi.position_updated_at = Utc::now() - chrono::Duration::seconds(5);
        // A live/stream renderer keeps reporting 0 while PLAYING; the anchor must refresh or the
        // interpolated clock drifts without bound on event-only zones.
        let (_, pb_changed) =
            apply_event_fields(&mut zi, "z", &position_event(Duration::ZERO), false);
        assert!(pb_changed);
        assert!(
            Utc::now().signed_duration_since(zi.position_updated_at) < chrono::Duration::seconds(1)
        );
    }

    #[test]
    fn first_external_takeover_resets_inherited_position() {
        let mut zi = test_zone();
        zi.status.position = Duration::from_secs(180);
        zi.position_updated_at = Utc::now() - chrono::Duration::seconds(5);
        let meta = TransportTrackMeta {
            title: "New".into(),
            artist: "A".into(),
            album: "B".into(),
            artwork_url: String::new(),
        };
        // Metadata-only takeover (no position in the event): the new external track must not
        // inherit the previous Tacet track's 3:00 position.
        assert!(sync_external_track(
            &mut zi,
            "z",
            &meta,
            Duration::ZERO,
            true
        ));
        assert_eq!(zi.status.position, Duration::ZERO);
        assert!(zi.external_track.is_some());
    }

    #[test]
    fn lan_https_art_matches_ipv6_renderer_host_with_or_without_brackets() {
        // Url::host_str() brackets IPv6 literals; both forms must parse.
        assert!(is_renderer_lan_https_url(
            "https://[fd00::1]/cover.jpg",
            "[fd00::1]"
        ));
        assert!(is_renderer_lan_https_url(
            "https://[fd00::1]/cover.jpg",
            "fd00::1"
        ));
        // Mismatched host or non-HTTPS must not be proxied.
        assert!(!is_renderer_lan_https_url(
            "https://[fd00::2]/cover.jpg",
            "[fd00::1]"
        ));
        assert!(!is_renderer_lan_https_url(
            "http://[fd00::1]/cover.jpg",
            "[fd00::1]"
        ));
    }
}
