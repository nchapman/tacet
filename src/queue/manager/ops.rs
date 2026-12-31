use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::library::{
    DeviceSettings, PlayContext, PlayEventRecord, RecentPlayRecency, SOURCE_LOCAL, Track,
};
use crate::media::radio_transcode_available;
use crate::upnp::{Controller, MediaItem};

use super::listen::{FlushReason, flush_active_listen, sync_active_listen};
use super::shuffle::{FRESH_SHUFFLE_WINDOW_SECS, fresh_shuffle};
use super::{Manager, Zone, current_item_pair, is_live_playback};
use crate::queue::types::{
    AudioQuality, Item, PlaybackState, QueueError, RepeatMode, Result, VolumeEvent, ZoneSnapshot,
    check_radio_mime, is_dsd_track, normalize_mime, radio_lossy_container, resolve_radio_quality,
};

// Invalidate under the queue lock. Only a completed preload needs a device
// command; pending builds will fail the generation check under op_mu.
fn invalidate_preload(zi: &mut super::ZoneInner) -> Option<Arc<dyn Controller>> {
    let armed = !zi.next_uri.is_empty();
    zi.next_preloaded = false;
    zi.next_uri.clear();
    zi.next_index = -1;
    armed.then(|| Arc::clone(&zi.ctrl))
}

// Keep op_mu held until the clear completes so it cannot erase a newer preload.
async fn clear_renderer_preload(ctrl: Option<Arc<dyn Controller>>) {
    if let Some(ctrl) = ctrl
        && let Err(error) = ctrl.set_next_uri(&MediaItem::default()).await
    {
        tracing::warn!(zone = %ctrl.info().id, %error, "failed to clear renderer preload");
    }
}

impl Manager {
    pub async fn set_queue(
        &self,
        zone_id: &str,
        tracks: Vec<Track>,
        start_index: i32,
        autoplay: bool,
    ) -> Result<ZoneSnapshot> {
        self.set_queue_with_context(zone_id, tracks, start_index, autoplay, None)
            .await
    }

    pub async fn set_queue_with_context(
        &self,
        zone_id: &str,
        tracks: Vec<Track>,
        start_index: i32,
        autoplay: bool,
        source_context: Option<PlayContext>,
    ) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        self.set_queue_with_context_locked(
            zone_id,
            &z,
            tracks,
            start_index,
            autoplay,
            source_context,
        )
        .await
    }

    async fn set_queue_with_context_locked(
        &self,
        zone_id: &str,
        z: &Arc<Zone>,
        tracks: Vec<Track>,
        start_index: i32,
        autoplay: bool,
        source_context: Option<PlayContext>,
    ) -> Result<ZoneSnapshot> {
        let items = self.wrap_tracks_with_context(tracks, source_context);
        let start = if items.is_empty() {
            -1
        } else {
            start_index.clamp(0, items.len() as i32 - 1)
        };
        let starts_live = start >= 0 && items[start as usize].track.is_live();

        let clear_next;
        let (ctrl, q_ev, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::Interrupted);
            zi.original_queue = items.clone();
            zi.queue = items;
            zi.native_media.clear();
            zi.native_index_override = None;
            zi.current_index = start;
            clear_next = invalidate_preload(&mut zi);
            zi.revision += 1;
            let q_ev = Self::make_items_event(zone_id, &zi);
            (Arc::clone(&zi.ctrl), q_ev, flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        self.emit("zone.queue", zone_id, &q_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if start >= 0 && autoplay {
            let result = self.start_current_locked(zone_id, z, &ctrl, true).await;
            if starts_live && result.is_err() {
                // A rejected live URL must not inherit the previous queue's playing state.
                let _ = self.stop_locked(zone_id, z).await;
            }
            result.map_err(QueueError::after_queue_commit)?;
        } else if start < 0 {
            let _ = ctrl.stop().await;
            let pb = {
                let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                zi.external_track = None;
                zi.external_artwork_url = None;
                zi.status.state = "STOPPED".into();
                zi.status.position = Duration::ZERO;
                zi.position_updated_at = Utc::now();
                zi.revision += 1;
                self.make_playback_event(zone_id, &zi)
            };
            self.emit("zone.playback", zone_id, &pb);
        }

        Ok(self.snapshot_zone(zone_id, z))
    }

    async fn sync_native_radio_tail(
        &self,
        z: &Zone,
        ctrl: &Arc<dyn Controller>,
        cur_idx: usize,
        old_len: usize,
        tail_items: &[Item],
        requested_q: AudioQuality,
    ) -> bool {
        let Some(qc) = ctrl.as_queue_controller() else {
            return true;
        };
        let Some((media_items, qualities)) =
            self.build_native_items(tail_items, ctrl, requested_q).await
        else {
            return false;
        };
        // Re-verify the device didn't advance or become dirty while we resolved Qobuz URLs.
        {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if zi.current_index != cur_idx as i32
                || zi.queue.len() != old_len
                || zi.native_queue_dirty
                || zi.external_track.is_some()
            {
                return false;
            }
        }
        if old_len > cur_idx + 1
            && qc
                .remove_queue_range(cur_idx + 1, old_len - 1)
                .await
                .is_err()
        {
            return false;
        }
        if !media_items.is_empty() && qc.append_queue(&media_items).await.is_err() {
            return false;
        }
        remember_native_media(z, tail_items, media_items, qualities);
        true
    }

    /// Starts a radio station on `zone_id`.
    /// If `seed_track_id` matches the currently active (PLAYING/PAUSED) track in the zone,
    /// keeps that track playing seamlessly and replaces the upcoming queue with the rest of
    /// the station; otherwise replaces the queue starting at index 0 and begins playback.
    pub async fn start_radio_queue(
        &self,
        zone_id: &str,
        seed_track_id: Option<&str>,
        tracks: Vec<Track>,
        source_context: PlayContext,
    ) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;

        let was_paused = {
            let _op = z.op_mu.lock().await;
            let match_info = seed_track_id.and_then(|sid| {
                let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                if zi.external_track.is_some() || zi.native_queue_dirty {
                    return None;
                }
                let cur = usize::try_from(zi.current_index).ok()?;
                let norm = PlaybackState::normalize(&zi.status.state);
                let active_state = matches!(norm, PlaybackState::Playing | PlaybackState::Paused);
                let it = zi.queue.get(cur)?;
                if active_state && it.track.id == sid {
                    Some((
                        cur,
                        zi.queue.len(),
                        norm == PlaybackState::Paused,
                        Arc::clone(&zi.ctrl),
                        zi.audio_quality,
                    ))
                } else {
                    None
                }
            });

            let Some((cur_idx, old_len, paused, ctrl, requested_q)) = match_info else {
                return self
                    .set_queue_with_context_locked(
                        zone_id,
                        &z,
                        tracks,
                        0,
                        true,
                        Some(source_context),
                    )
                    .await;
            };

            let sid = seed_track_id.unwrap_or_default();
            let tail_tracks: Vec<Track> =
                tracks.iter().skip_while(|t| t.id == sid).cloned().collect();
            let tail_items = self.wrap_tracks_with_context(tail_tracks, Some(source_context));

            if !self
                .sync_native_radio_tail(&z, &ctrl, cur_idx, old_len, &tail_items, requested_q)
                .await
            {
                return self
                    .set_queue_with_context_locked(
                        zone_id,
                        &z,
                        tracks,
                        0,
                        true,
                        Some(source_context),
                    )
                    .await;
            }

            let clear_next;
            let q_ev = {
                let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                for item in zi.queue.split_off(cur_idx + 1) {
                    zi.native_media.remove(&item.item_id);
                }
                zi.queue.extend(tail_items);
                zi.original_queue = zi.queue.clone();
                clear_next = invalidate_preload(&mut zi);
                zi.revision += 1;
                Self::make_items_event(zone_id, &zi)
            };
            self.emit("zone.queue", zone_id, &q_ev);
            self.persist_zone_queues();
            clear_renderer_preload(clear_next).await;

            paused
        };

        if was_paused {
            self.play(zone_id)
                .await
                .map_err(QueueError::after_queue_commit)?;
        }
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn enqueue(&self, zone_id: &str, tracks: Vec<Track>) -> Result<ZoneSnapshot> {
        self.enqueue_with_autoplay(zone_id, tracks, true).await
    }

    pub async fn enqueue_with_autoplay(
        &self,
        zone_id: &str,
        tracks: Vec<Track>,
        autoplay: bool,
    ) -> Result<ZoneSnapshot> {
        self.enqueue_with_context(zone_id, tracks, autoplay, None)
            .await
    }

    pub(crate) async fn enqueue_with_context(
        &self,
        zone_id: &str,
        tracks: Vec<Track>,
        autoplay: bool,
        source_context: Option<PlayContext>,
    ) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;

        let new_items = self.wrap_tracks_with_context(tracks, source_context);
        if new_items.is_empty() {
            return Ok(self.snapshot_zone(zone_id, &z));
        }

        let mut clear_next = None;
        let (ctrl, was_empty, q_ev, requested_q) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let was_empty = zi.queue.is_empty();
            zi.original_queue.extend(new_items.clone());
            zi.queue.extend(new_items.clone());
            if was_empty {
                zi.current_index = 0;
            }
            if zi.next_preloaded && super::compute_next_index(&zi) != Some(zi.next_index) {
                clear_next = invalidate_preload(&mut zi);
            }
            zi.revision += 1;
            let q_ev = Self::make_items_event(zone_id, &zi);
            (Arc::clone(&zi.ctrl), was_empty, q_ev, zi.audio_quality)
        };
        self.emit("zone.queue", zone_id, &q_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if was_empty {
            if autoplay {
                self.start_current_locked(zone_id, &z, &ctrl, true)
                    .await
                    .map_err(QueueError::after_queue_commit)?;
            }
        } else if let Some(qc) = ctrl.as_queue_controller() {
            let already_dirty = z
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty;
            if !already_dirty {
                let mut synced = false;
                if let Some((media, qualities)) = self
                    .build_native_items(&new_items, &ctrl, requested_q)
                    .await
                    && qc.append_queue(&media).await.is_ok()
                {
                    remember_native_media(&z, &new_items, media, qualities);
                    synced = true;
                }
                if !synced {
                    z.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .native_queue_dirty = true;
                }
            }
        }

        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn play_next(&self, zone_id: &str, tracks: Vec<Track>) -> Result<ZoneSnapshot> {
        self.play_next_with_autoplay(zone_id, tracks, true).await
    }

    pub async fn play_next_with_autoplay(
        &self,
        zone_id: &str,
        tracks: Vec<Track>,
        autoplay: bool,
    ) -> Result<ZoneSnapshot> {
        self.play_next_with_context(zone_id, tracks, autoplay, None)
            .await
    }

    pub(crate) async fn play_next_with_context(
        &self,
        zone_id: &str,
        tracks: Vec<Track>,
        autoplay: bool,
        source_context: Option<PlayContext>,
    ) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;

        let new_items = self.wrap_tracks_with_context(tracks, source_context);
        if new_items.is_empty() {
            return Ok(self.snapshot_zone(zone_id, &z));
        }

        let clear_next;
        let (ctrl, was_empty, insert_at, prev_len, q_ev) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let was_empty = zi.queue.is_empty();
            let prev_len = zi.queue.len();
            let insert_at = if was_empty {
                zi.queue = new_items.clone();
                zi.original_queue = new_items.clone();
                zi.current_index = 0;
                0
            } else {
                let ins = ((zi.current_index + 1).max(0) as usize).min(zi.queue.len());
                zi.queue.splice(ins..ins, new_items.clone());
                zi.original_queue.extend(new_items.iter().cloned());
                ins
            };
            clear_next = invalidate_preload(&mut zi);
            zi.revision += 1;
            let q_ev = Self::make_items_event(zone_id, &zi);
            (Arc::clone(&zi.ctrl), was_empty, insert_at, prev_len, q_ev)
        };
        self.emit("zone.queue", zone_id, &q_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if was_empty {
            if autoplay {
                self.start_current_locked(zone_id, &z, &ctrl, true)
                    .await
                    .map_err(QueueError::after_queue_commit)?;
            }
        } else if ctrl.as_queue_controller().is_some() {
            self.sync_native_play_next(zone_id, &z, &new_items, prev_len, insert_at)
                .await;
        }

        Ok(self.snapshot_zone(zone_id, &z))
    }

    async fn sync_native_play_next(
        &self,
        zone_id: &str,
        z: &Zone,
        added_items: &[Item],
        prev_len: usize,
        insert_at: usize,
    ) {
        let (ctrl, req_q, already_dirty) = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                Arc::clone(&zi.ctrl),
                zi.audio_quality,
                zi.native_queue_dirty,
            )
        };
        if already_dirty {
            return;
        }
        let Some(qc) = ctrl.as_queue_controller() else {
            return;
        };
        let Some((media, qualities)) = self.build_native_items(added_items, &ctrl, req_q).await
        else {
            z.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty = true;
            return;
        };
        if let Err(e) = qc.insert_queue_at(prev_len, insert_at, &media).await {
            tracing::warn!(zone = %zone_id, error = %e, "native insert_queue_at failed during play_next");
            z.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty = true;
        } else {
            remember_native_media(z, added_items, media, qualities);
        }
    }

    pub async fn remove_item(&self, zone_id: &str, index: usize) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        self.remove_item_locked(zone_id, &z, index).await
    }

    pub async fn remove_item_by_id(&self, zone_id: &str, item_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let idx = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.queue
                .iter()
                .position(|it| it.item_id == item_id)
                .ok_or(QueueError::InvalidIndex)?
        };
        self.remove_item_locked(zone_id, &z, idx).await
    }

    async fn remove_item_locked(
        &self,
        zone_id: &str,
        z: &Zone,
        index: usize,
    ) -> Result<ZoneSnapshot> {
        let clear_next;
        let (ctrl, removed_current, q_ev, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if index >= zi.queue.len() {
                return Err(QueueError::InvalidIndex);
            }
            let idx_i32 = index as i32;
            let removed_current = idx_i32 == zi.current_index;
            let flushed = if removed_current {
                flush_active_listen(&mut zi, zone_id, FlushReason::UserSkip)
            } else {
                None
            };
            let removed = zi.queue.remove(index);
            zi.native_media.remove(&removed.item_id);
            zi.original_queue.retain(|it| it.item_id != removed.item_id);
            if zi.queue.is_empty() {
                zi.current_index = -1;
            } else if idx_i32 < zi.current_index {
                zi.current_index -= 1;
            } else if removed_current && zi.current_index >= zi.queue.len() as i32 {
                zi.current_index = zi.queue.len() as i32 - 1;
            }
            clear_next = invalidate_preload(&mut zi);
            zi.revision += 1;
            let q_ev = Self::make_items_event(zone_id, &zi);
            (Arc::clone(&zi.ctrl), removed_current, q_ev, flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        self.emit("zone.queue", zone_id, &q_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if let Some(qc) = ctrl.as_queue_controller()
            && let Err(e) = qc.remove_queue_range(index, index).await
        {
            tracing::warn!(zone = %zone_id, index, error = %e, "native remove_queue_range failed");
            z.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty = true;
        }
        if removed_current {
            let has_items = !z
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .queue
                .is_empty();
            if has_items {
                let _ = self.start_current_locked(zone_id, z, &ctrl, true).await;
            } else {
                let _ = ctrl.stop().await;
            }
        }

        Ok(self.snapshot_zone(zone_id, z))
    }

    pub async fn move_item(&self, zone_id: &str, from: usize, to: usize) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        self.move_item_locked(zone_id, &z, from, to).await
    }

    pub async fn move_item_by_id(
        &self,
        zone_id: &str,
        item_id: &str,
        to: usize,
    ) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let from = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.queue
                .iter()
                .position(|it| it.item_id == item_id)
                .ok_or(QueueError::InvalidIndex)?
        };
        self.move_item_locked(zone_id, &z, from, to).await
    }

    async fn move_item_locked(
        &self,
        zone_id: &str,
        z: &Zone,
        from: usize,
        to: usize,
    ) -> Result<ZoneSnapshot> {
        let mut clear_next = None;
        let (ctrl, q_ev, pb_ev) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if from >= zi.queue.len() || to >= zi.queue.len() {
                return Err(QueueError::InvalidIndex);
            }
            if from != to {
                let item = zi.queue.remove(from);
                zi.queue.insert(to, item);
                let cur = zi.current_index as usize;
                if zi.current_index >= 0 {
                    if cur == from {
                        zi.current_index = to as i32;
                    } else if from < cur && to >= cur {
                        zi.current_index -= 1;
                    } else if from > cur && to <= cur {
                        zi.current_index += 1;
                    }
                }
                clear_next = invalidate_preload(&mut zi);
                zi.revision += 1;
            }
            let q_ev = Self::make_items_event(zone_id, &zi);
            let pb_ev = self.make_playback_event(zone_id, &zi);
            (Arc::clone(&zi.ctrl), q_ev, pb_ev)
        };
        self.emit("zone.queue", zone_id, &q_ev);
        self.emit("zone.playback", zone_id, &pb_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if from != to
            && let Some(qc) = ctrl.as_queue_controller()
            && let Err(e) = qc.move_queue_item(from, to).await
        {
            tracing::warn!(zone = %zone_id, from, to, error = %e, "native move_queue_item failed");
            z.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty = true;
        }

        Ok(self.snapshot_zone(zone_id, z))
    }

    pub async fn clear(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let clear_next;
        let (ctrl, prev_len, q_ev, pb_ev, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::Interrupted);
            let prev_len = zi.queue.len();
            zi.queue.clear();
            zi.original_queue.clear();
            zi.current_index = -1;
            zi.current_uri.clear();
            zi.external_track = None;
            zi.external_artwork_url = None;
            clear_next = invalidate_preload(&mut zi);
            zi.native_queue_dirty = false;
            zi.native_quality_changed = false;
            zi.native_media.clear();
            zi.native_index_override = None;
            zi.status.state = "STOPPED".into();
            zi.status.position = Duration::ZERO;
            zi.status.duration = Duration::ZERO;
            zi.user_stopped = true;
            zi.confirmed_radio_item = None;
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
            zi.revision += 1;
            (
                Arc::clone(&zi.ctrl),
                prev_len,
                Self::make_items_event(zone_id, &zi),
                self.make_playback_event(zone_id, &zi),
                flushed,
            )
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        self.emit("zone.queue", zone_id, &q_ev);
        self.emit("zone.playback", zone_id, &pb_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if prev_len > 0
            && let Some(qc) = ctrl.as_queue_controller()
        {
            let _ = qc.remove_queue_range(0, prev_len - 1).await;
        }
        let _ = ctrl.stop().await;
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn play_item_by_id(&self, zone_id: &str, item_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let idx = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.queue
                .iter()
                .position(|it| it.item_id == item_id)
                .ok_or(QueueError::InvalidIndex)?
        };
        self.play_index_locked(zone_id, &z, idx).await
    }

    pub async fn play_index(&self, zone_id: &str, index: usize) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        self.play_index_locked(zone_id, &z, index).await
    }

    pub(super) async fn play_index_locked(
        &self,
        zone_id: &str,
        z: &Zone,
        index: usize,
    ) -> Result<ZoneSnapshot> {
        let (ctrl, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if index >= zi.queue.len() {
                return Err(QueueError::InvalidIndex);
            }
            let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::UserSkip);
            zi.current_index = index as i32;
            zi.confirmed_radio_item = None;
            zi.next_preloaded = false;
            zi.next_uri.clear();
            zi.next_index = -1;
            zi.revision += 1;
            (Arc::clone(&zi.ctrl), flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }

        self.jump_or_start_locked(zone_id, z, &ctrl, index).await?;
        Ok(self.snapshot_zone(zone_id, z))
    }

    async fn jump_or_start_locked(
        &self,
        zone_id: &str,
        z: &Zone,
        ctrl: &Arc<dyn Controller>,
        index: usize,
    ) -> Result<()> {
        if let Some(qc) = ctrl.as_queue_controller() {
            let (may_jump, loaded) = {
                let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                let item = &zi.queue[index];
                let loaded = zi.native_media.get(&item.item_id).cloned();
                let may_jump = !zi.native_queue_dirty
                    && !zi.native_quality_changed
                    && (!item.track.is_live() || loaded.is_some());
                (may_jump, loaded)
            };
            if may_jump && qc.play_index(index).await.is_ok() {
                let (flushed, pb_ev) = {
                    let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let tr = zi.queue.get(index).map(|it| it.track.clone());
                    let now = Instant::now();
                    zi.status.state = "PLAYING".into();
                    zi.status.position = Duration::ZERO;
                    zi.status.duration = tr
                        .as_ref()
                        .map(|t| Duration::from_secs(t.duration_sec.max(0) as u64))
                        .unwrap_or(Duration::ZERO);
                    let live_track = tr.as_ref().filter(|t| t.is_live());
                    zi.current_uri = if live_track.is_some() {
                        loaded
                            .as_ref()
                            .map(|(url, _)| url.clone())
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    zi.external_track = None;
                    zi.external_artwork_url = None;
                    zi.next_preloaded = false;
                    zi.next_uri.clear();
                    zi.next_index = -1;
                    zi.active_quality =
                        Some(loaded.map_or(zi.audio_quality, |(_, quality)| quality));
                    zi.loaded_at = now;
                    zi.position_updated_at = Utc::now();
                    zi.last_command_at = now;
                    zi.revision += 1;
                    let flushed = sync_active_listen(&mut zi, zone_id, PlaybackState::Playing);
                    (flushed, self.make_playback_event(zone_id, &zi))
                };
                if let Some(rec) = flushed {
                    self.record_play_event_async(rec);
                }
                self.emit("zone.playback", zone_id, &pb_ev);
                return Ok(());
            }
            // Fall back to reloading the native queue so multi-track queues stay intact.
            return self.start_current_locked(zone_id, z, ctrl, true).await;
        }
        self.start_current_locked(zone_id, z, ctrl, false).await
    }

    pub(super) fn record_play_event_async(&self, event: PlayEventRecord) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let cat = Arc::clone(&self.catalog);
            tokio::task::spawn_blocking(move || {
                cat.record_play_event(&event);
            });
        } else {
            self.catalog.record_play_event(&event);
        }
    }

    /// The Songcast leader URI for a zone, if the device exposes `Sender:1`.
    pub async fn songcast_presentation_url(&self, zone_id: &str) -> Result<Option<String>> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        let sc = ctrl.as_songcast_controller().ok_or_else(|| {
            QueueError::CapabilityUnsupported(format!("zone {zone_id:?} has no Songcast"))
        })?;
        sc.presentation_url()
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))
    }

    /// Point a zone's Songcast receiver at `sender_uri` and start following it (join).
    pub async fn songcast_join(&self, zone_id: &str, sender_uri: &str) -> Result<()> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        let sc = ctrl.as_songcast_controller().ok_or_else(|| {
            QueueError::CapabilityUnsupported(format!("zone {zone_id:?} has no Songcast"))
        })?;
        sc.join(sender_uri)
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))
    }

    /// Clear a zone's Songcast receiver (leave its group). No-op if not Songcast.
    pub async fn songcast_leave(&self, zone_id: &str) -> Result<()> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        let Some(sc) = ctrl.as_songcast_controller() else {
            return Ok(());
        };
        sc.leave()
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))
    }

    pub async fn play(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;

        let (ctrl, need_load) = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let st = PlaybackState::normalize(&zi.status.state);
            let resuming_external = zi.external_track.is_some() && st == PlaybackState::Paused;
            if !resuming_external && zi.queue.is_empty() {
                return Err(QueueError::EmptyQueue);
            }
            let need_load = !resuming_external
                && (st == PlaybackState::Idle
                    || st == PlaybackState::Stopped
                    || zi.engine_dirty
                    || (st != PlaybackState::Paused && zi.current_uri.is_empty()));
            (Arc::clone(&zi.ctrl), need_load)
        };

        if need_load {
            let use_native = ctrl.as_queue_controller().is_some();
            self.start_current_locked(zone_id, &z, &ctrl, use_native)
                .await?;
        } else {
            ctrl.play().await.map_err(QueueError::playback)?;
            let (pb, flushed) = {
                let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                zi.user_stopped = false;
                zi.status.state = "PLAYING".into();
                zi.position_updated_at = Utc::now();
                zi.last_command_at = Instant::now();
                zi.revision += 1;
                let flushed = if zi.external_track.is_none() {
                    sync_active_listen(&mut zi, zone_id, PlaybackState::Playing)
                } else {
                    None
                };
                (self.make_playback_event(zone_id, &zi), flushed)
            };
            if let Some(rec) = flushed {
                self.record_play_event_async(rec);
            }
            self.emit("zone.playback", zone_id, &pb);
        }
        Ok(self.snapshot_zone(zone_id, &z))
    }

    /// Re-syncs a freshly attached remote (browser/desktop) player engine when
    /// the zone sits paused with a queued track. After a tab refresh the engine
    /// is empty while the zone still holds the queue, so seeks would hit a dead
    /// element; reload the current track into the engine and park it paused —
    /// playback resumes on the next explicit play, same as after the owning tab
    /// was closed. Skips playing zones: an attach during active playback never
    /// reaches here (the handler defers to the live owner), and if a play just
    /// beat us here the engine already has media.
    pub async fn resync_player_controller(&self, zone_id: &str) {
        let Some(z) = self.get_zone(zone_id) else {
            return;
        };
        let _op = z.op_mu.lock().await;
        let Some((ctrl, track, quality, position)) = Self::paused_current_for_resync(&z) else {
            return;
        };
        let Ok((media, eff_q, restored)) = self
            .load_paused_media(&track, &ctrl, quality, position)
            .await
        else {
            tracing::debug!(zone_id, "player resync: media load failed");
            return;
        };
        let pb = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.current_uri = media.url.clone();
            zi.active_quality = Some(eff_q);
            zi.user_stopped = false;
            zi.engine_dirty = false;
            zi.loaded_at = Instant::now();
            zi.status.state = "PAUSED_PLAYBACK".into();
            zi.status.position = restored;
            if !restored.is_zero() {
                zi.last_seek_at = Instant::now();
            }
            zi.status.duration = media.duration;
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
            zi.next_preloaded = false;
            zi.next_uri.clear();
            zi.next_index = -1;
            zi.revision += 1;
            self.make_playback_event(zone_id, &zi)
        };
        self.emit("zone.playback", zone_id, &pb);
        tracing::info!(zone_id, "player reattached: reloaded current track paused");
    }

    async fn load_paused_media(
        &self,
        track: &Track,
        ctrl: &Arc<dyn Controller>,
        quality: AudioQuality,
        position: Duration,
    ) -> Result<(MediaItem, AudioQuality, Duration)> {
        let (media, effective) = self.build_media_item(track, ctrl, quality).await?;
        // set_uri loads without autoplay. A failed seek still leaves usable
        // media parked at the start until the next explicit play command.
        ctrl.set_uri(&media).await.map_err(QueueError::playback)?;
        let restored = if !position.is_zero()
            && !media.live
            && media.seekable
            && ctrl.info().supports_seek
            && ctrl.seek(position).await.is_ok()
        {
            position
        } else {
            Duration::ZERO
        };
        Ok((media, effective, restored))
    }

    // Snapshot before set_uri: its acknowledgement may report position zero.
    fn paused_current_for_resync(
        z: &Zone,
    ) -> Option<(Arc<dyn Controller>, Track, AudioQuality, Duration)> {
        let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
        if PlaybackState::normalize(&zi.status.state) != PlaybackState::Paused
            || zi.external_track.is_some()
        {
            return None;
        }
        Some((
            Arc::clone(&zi.ctrl),
            super::current_queue_track(&zi)?.clone(),
            zi.audio_quality,
            zi.status.position,
        ))
    }

    /// Stops playback bookkeeping when a player's command stream dies (tab
    /// closed or refreshed). The owning engine is gone, so a zone that still
    /// reads as playing flips to paused and every controller tab sees the
    /// truth; the engine must reload media before the next play. No-op when
    /// another stream has already taken over (replaced stream).
    pub async fn player_stream_detached(&self, zone_id: &str) {
        let Some(z) = self.get_zone(zone_id) else {
            return;
        };
        let _op = z.op_mu.lock().await;
        let pb = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.engine_dirty = true;
            let was_active = matches!(
                PlaybackState::normalize(&zi.status.state),
                PlaybackState::Playing | PlaybackState::Buffering
            );
            if !was_active {
                return;
            }
            zi.status.state = "PAUSED_PLAYBACK".into();
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
            zi.revision += 1;
            self.make_playback_event(zone_id, &zi)
        };
        self.emit("zone.playback", zone_id, &pb);
        tracing::info!(zone_id, "player stream detached: playback paused");
    }

    pub async fn pause(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        ctrl.pause()
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))?;
        let pb = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if PlaybackState::normalize(&zi.status.state) == PlaybackState::Playing
                && let Ok(elapsed) = Utc::now()
                    .signed_duration_since(zi.position_updated_at)
                    .to_std()
            {
                let interp = zi.status.position.saturating_add(elapsed);
                zi.status.position = if !zi.status.duration.is_zero() {
                    interp.min(zi.status.duration)
                } else {
                    interp
                };
            }
            zi.status.state = "PAUSED_PLAYBACK".into();
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
            zi.revision += 1;
            let _ = sync_active_listen(&mut zi, zone_id, PlaybackState::Paused);
            self.make_playback_event(zone_id, &zi)
        };
        self.emit("zone.playback", zone_id, &pb);
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn stop(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        self.stop_locked(zone_id, &z).await
    }

    /// Stop body usable when the zone's `op_mu` is already held (e.g. transfer's
    /// check-and-stop under a single guard).
    async fn stop_locked(&self, zone_id: &str, z: &Zone) -> Result<ZoneSnapshot> {
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        ctrl.stop()
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))?;
        let (pb, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::Interrupted);
            zi.user_stopped = true;
            zi.confirmed_radio_item = None;
            zi.external_track = None;
            zi.external_artwork_url = None;
            zi.status.state = "STOPPED".into();
            zi.status.position = Duration::ZERO;
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
            zi.revision += 1;
            (self.make_playback_event(zone_id, &zi), flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        self.emit("zone.playback", zone_id, &pb);
        Ok(self.snapshot_zone(zone_id, z))
    }

    pub async fn next(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let (ctrl, next_idx, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if zi.queue.is_empty() {
                return Err(QueueError::EmptyQueue);
            }
            let len = zi.queue.len() as i32;
            let next_idx = if zi.repeat == RepeatMode::One {
                zi.current_index.max(0)
            } else if zi.current_index + 1 < len {
                zi.current_index + 1
            } else if zi.repeat == RepeatMode::All {
                0
            } else {
                return Err(QueueError::EndOfQueue);
            };
            let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::UserSkip);
            zi.current_index = next_idx;
            zi.next_preloaded = false;
            zi.next_uri.clear();
            zi.next_index = -1;
            zi.revision += 1;
            (Arc::clone(&zi.ctrl), next_idx, flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        if next_idx >= 0 {
            self.jump_or_start_locked(zone_id, &z, &ctrl, next_idx as usize)
                .await?;
        }
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn previous(&self, zone_id: &str) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;

        let (ctrl, restart_only, target_idx, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if zi.queue.is_empty() {
                return Err(QueueError::EmptyQueue);
            }
            let can_seek = is_stream_seekable(&zi);
            if zi.status.position > Duration::from_secs(5) && can_seek {
                (Arc::clone(&zi.ctrl), true, zi.current_index, None)
            } else {
                let len = zi.queue.len() as i32;
                let prev = if zi.current_index > 0 {
                    zi.current_index - 1
                } else if zi.repeat == RepeatMode::All {
                    len - 1
                } else {
                    0
                };
                let flushed = flush_active_listen(&mut zi, zone_id, FlushReason::Interrupted);
                zi.current_index = prev;
                zi.next_preloaded = false;
                zi.next_uri.clear();
                zi.next_index = -1;
                zi.revision += 1;
                (Arc::clone(&zi.ctrl), false, prev, flushed)
            }
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }

        if restart_only {
            if ctrl.seek(Duration::ZERO).await.is_ok() {
                let pb = {
                    let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                    zi.status.position = Duration::ZERO;
                    zi.position_updated_at = Utc::now();
                    let now = Instant::now();
                    zi.last_command_at = now;
                    zi.last_seek_at = now;
                    zi.revision += 1;
                    self.make_playback_event(zone_id, &zi)
                };
                self.emit("zone.playback", zone_id, &pb);
            }
        } else if target_idx >= 0 {
            self.jump_or_start_locked(zone_id, &z, &ctrl, target_idx as usize)
                .await?;
        }
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn seek(&self, zone_id: &str, position_sec: i32) -> Result<ZoneSnapshot> {
        if position_sec < 0 {
            return Err(QueueError::InvalidArgument(
                "positionSec must be non-negative".into(),
            ));
        }
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let (ctrl, stream_seekable) = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            if is_live_playback(&zi) {
                return Err(QueueError::CapabilityUnsupported(
                    "seeking is not supported on live radio stations".into(),
                ));
            }
            (Arc::clone(&zi.ctrl), is_stream_seekable(&zi))
        };
        if !ctrl.info().supports_seek {
            return Err(QueueError::CapabilityUnsupported(
                "renderer does not support seek".into(),
            ));
        }
        if !stream_seekable {
            return Err(QueueError::CapabilityUnsupported(
                "seeking is not supported on live-transcoded streams".into(),
            ));
        }
        let pos = Duration::from_secs(position_sec as u64);
        ctrl.seek(pos)
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))?;
        let pb = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.status.position = pos;
            zi.position_updated_at = Utc::now();
            let now = Instant::now();
            zi.last_command_at = now;
            zi.last_seek_at = now;
            zi.revision += 1;
            self.make_playback_event(zone_id, &zi)
        };
        self.emit("zone.playback", zone_id, &pb);
        Ok(self.snapshot_zone(zone_id, &z))
    }

    /// Move playback from one zone to another (Spotify-Connect style transfer).
    ///
    /// The target receives a copy of the source queue (order, shuffle order, repeat mode),
    /// starts the current track at the source's extrapolated position, and mirrors the
    /// source's play/pause state. The source keeps its own volume and per-device quality;
    /// the target keeps the volume already configured for it. The source is stopped only
    /// after the target successfully starts, so a failed transfer never silences the
    /// currently playing device.
    ///
    /// Returns `(target snapshot, source_stopped, source_moved_on)`. `source_moved_on` is
    /// true when the source changed during the transfer (advanced to a newer track,
    /// had its queue edited, or started playback on the device itself) and was
    /// therefore deliberately left untouched; `source_stopped` is false in that case
    /// but it is not an error.
    pub async fn transfer(
        &self,
        from_zone_id: &str,
        to_zone_id: &str,
    ) -> Result<(ZoneSnapshot, bool, bool)> {
        self.transfer_with_radio_probe(from_zone_id, to_zone_id, |_, _| std::future::ready(None))
            .await
    }

    pub(crate) async fn transfer_with_radio_probe<F: Future<Output = Option<u32>>>(
        &self,
        from_zone_id: &str,
        to_zone_id: &str,
        probe: impl Fn(String, String) -> F,
    ) -> Result<(ZoneSnapshot, bool, bool)> {
        if from_zone_id == to_zone_id {
            return Err(QueueError::InvalidArgument(
                "cannot transfer a zone to itself".into(),
            ));
        }
        let from = self
            .get_zone(from_zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(from_zone_id.into()))?;
        let to = self
            .get_zone(to_zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(to_zone_id.into()))?;
        // One physical device can surface as several zone ids (e.g. UPnP + OpenHome
        // duplicates); stopping the "source" would then kill the just-started target.
        {
            let fi = from
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ctrl
                .info();
            let ti = to
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ctrl
                .info();
            if super::same_physical_device(&fi, &ti) {
                return Err(QueueError::InvalidArgument(
                    "source and target are the same physical device".into(),
                ));
            }
        }

        // Capture the source state under its op lock; mutate nothing yet so a failure on the
        // target side leaves the source untouched.
        let mut captured = {
            let _op = from.op_mu.lock().await;
            let zi = from.inner.lock().unwrap_or_else(|e| e.into_inner());
            Self::capture_transfer_source(&zi)
        }?;

        // Only probe missing evidence if passthrough is impossible. Do network
        // I/O outside both zone locks, then recheck the target under its lock.
        captured.prepare_radio_transfer(&to, probe).await;

        // Install the copied queue on the target and start it. Never hold two zone op locks at
        // once so concurrent opposing transfers cannot deadlock.
        {
            let _op = to.op_mu.lock().await;
            check_transfer_radio(&to, &captured.queue)?;
            let (ctrl, prev) = self.install_transfer_queue(to_zone_id, &to, &captured);
            if let Err(e) = self
                .start_current_locked(to_zone_id, &to, &ctrl, true)
                .await
            {
                // The target never switched: restore its bookkeeping so it still matches
                // whatever the device is actually playing (polling reconciles the rest).
                self.rollback_transfer_queue(to_zone_id, &to, prev);
                return Err(e);
            }
            self.resume_transferred_target(to_zone_id, &to, &ctrl, &captured)
                .await;
        }

        // Target is live: stop the source, but only while it still plays exactly what was
        // captured — if it advanced, was re-queued, or went external during the (multi-RPC)
        // start, the user's newer source playback must not be killed.
        let (source_stopped, source_moved_on) = {
            let _op = from.op_mu.lock().await;
            let still_matches = {
                let zi = from.inner.lock().unwrap_or_else(|e| e.into_inner());
                zi.external_track.is_none()
                    && zi.current_index == captured.current_index
                    && zi.queue.len() == captured.queue.len()
                    && zi
                        .queue
                        .get(captured.current_index as usize)
                        .is_some_and(|it| it.item_id == captured.current_item_id)
            };
            if !still_matches {
                tracing::debug!(
                    "transfer: source zone {from_zone_id} changed during transfer; not stopped"
                );
                // The source moved on to something newer (skipped, re-queued), so it
                // was deliberately not stopped — it is very likely still playing its
                // own track. Report both facts: the previous device did not go
                // silent, and that is a deliberate keep-playing outcome, not a
                // stop failure.
                (false, true)
            } else {
                match self.stop_locked(from_zone_id, &from).await {
                    Ok(_) => (true, false),
                    Err(e) => {
                        tracing::warn!("transfer: failed to stop source zone {from_zone_id}: {e}");
                        self.emit_zone_error(
                            from_zone_id,
                            "TRANSFER_STOP_FAILED",
                            format!(
                                "playback moved, but the previous device could not be stopped: {e}"
                            ),
                            true,
                        );
                        (false, false)
                    }
                }
            }
        };
        self.persist_zone_queues();

        Ok((
            self.snapshot_zone(to_zone_id, &to),
            source_stopped,
            source_moved_on,
        ))
    }

    /// Validate + snapshot the source zone's playable context. Must be called with the
    /// source's `op_mu` held; reads only.
    fn capture_transfer_source(zi: &super::ZoneInner) -> Result<TransferCapture> {
        if zi.external_track.is_some() {
            return Err(QueueError::CapabilityUnsupported(
                "cannot transfer playback that was started on the device itself".into(),
            ));
        }
        if zi.current_index < 0 || (zi.current_index as usize) >= zi.queue.len() {
            return Err(QueueError::EmptyQueue);
        }
        let norm = PlaybackState::normalize(&zi.status.state);
        let resume_playing = matches!(norm, PlaybackState::Playing | PlaybackState::Buffering);
        let mut position = zi.status.position;
        // Only a playing source needs the stored clock extrapolated forward; a paused one
        // already froze its position at pause time.
        if norm == PlaybackState::Playing
            && let Ok(elapsed) = Utc::now()
                .signed_duration_since(zi.position_updated_at)
                .to_std()
        {
            let interp = position.saturating_add(elapsed);
            position = if !zi.status.duration.is_zero() {
                interp.min(zi.status.duration)
            } else {
                interp
            };
        }
        Ok(TransferCapture {
            queue: zi.queue.clone(),
            original_queue: zi.original_queue.clone(),
            current_index: zi.current_index,
            current_item_id: zi.queue[zi.current_index as usize].item_id.clone(),
            shuffle: zi.shuffle,
            repeat: zi.repeat,
            position,
            resume_playing,
        })
    }

    /// Replace the target zone's queue with the transferred copy, returning its controller
    /// and the previous state for rollback. Must be called with the target's `op_mu` held.
    /// The target's active listen is deliberately left in place: a successful start flushes
    /// it through the normal `finish_start_locked` path, and a failed one never happened.
    fn install_transfer_queue(
        &self,
        to_zone_id: &str,
        to: &Arc<Zone>,
        captured: &TransferCapture,
    ) -> (Arc<dyn Controller>, PrevTargetState) {
        let mut zi = to.inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = PrevTargetState {
            queue: zi.queue.clone(),
            original_queue: zi.original_queue.clone(),
            current_index: zi.current_index,
            shuffle: zi.shuffle,
            repeat: zi.repeat,
            external_track: zi.external_track.clone(),
            external_artwork_url: zi.external_artwork_url.clone(),
            restored_unplayed: zi.restored_unplayed,
            next_preloaded: zi.next_preloaded,
            next_uri: zi.next_uri.clone(),
            next_index: zi.next_index,
            current_uri: zi.current_uri.clone(),
            status: zi.status.clone(),
            position_updated_at: zi.position_updated_at,
        };
        zi.queue = captured.queue.clone();
        zi.original_queue = captured.original_queue.clone();
        zi.current_index = captured.current_index;
        zi.shuffle = captured.shuffle;
        zi.repeat = captured.repeat;
        zi.next_preloaded = false;
        zi.next_uri.clear();
        zi.next_index = -1;
        zi.native_queue_dirty = true;
        zi.external_track = None;
        zi.external_artwork_url = None;
        zi.restored_unplayed = false;
        zi.revision += 1;
        let q_ev = Self::make_items_event(to_zone_id, &zi);
        let ctrl = Arc::clone(&zi.ctrl);
        drop(zi);
        self.emit("zone.queue", to_zone_id, &q_ev);
        (ctrl, prev)
    }

    /// Restore the target's pre-transfer state after a failed start and reconcile clients.
    /// `native_queue_dirty` stays true: the device may have been partially reloaded, so the
    /// next start must push the full queue regardless of what the rollback recorded.
    /// Must be called with the target's `op_mu` held.
    fn rollback_transfer_queue(&self, to_zone_id: &str, to: &Arc<Zone>, prev: PrevTargetState) {
        let (q_ev, pb_ev) = {
            let mut zi = to.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.queue = prev.queue;
            zi.original_queue = prev.original_queue;
            zi.current_index = prev.current_index;
            zi.shuffle = prev.shuffle;
            zi.repeat = prev.repeat;
            zi.native_queue_dirty = true;
            zi.external_track = prev.external_track;
            zi.external_artwork_url = prev.external_artwork_url;
            zi.restored_unplayed = prev.restored_unplayed;
            zi.next_preloaded = prev.next_preloaded;
            zi.next_uri = prev.next_uri;
            zi.next_index = prev.next_index;
            zi.current_uri = prev.current_uri;
            zi.status = prev.status;
            zi.position_updated_at = prev.position_updated_at;
            zi.revision += 1;
            (
                Self::make_items_event(to_zone_id, &zi),
                self.make_playback_event(to_zone_id, &zi),
            )
        };
        self.emit("zone.queue", to_zone_id, &q_ev);
        self.emit("zone.playback", to_zone_id, &pb_ev);
    }

    /// After the target starts: jump to the source position when seekable and mirror a
    /// paused source. Must be called with the target's `op_mu` held.
    async fn resume_transferred_target(
        &self,
        to_zone_id: &str,
        to: &Arc<Zone>,
        ctrl: &Arc<dyn Controller>,
        captured: &TransferCapture,
    ) {
        // Resolve seekability in its own scope: no std MutexGuard may be alive across the
        // seek RPC await (it would block pollers and make the handler future non-Send).
        let seekable = {
            let zi = to.inner.lock().unwrap_or_else(|e| e.into_inner());
            ctrl.info().supports_seek && is_stream_seekable(&zi)
        };
        // Resume at the source position when the target can seek the loaded stream.
        let mut seeked = false;
        if captured.position > Duration::ZERO
            && seekable
            && ctrl.seek(captured.position).await.is_ok()
        {
            seeked = true;
            let pb = {
                let mut zi = to.inner.lock().unwrap_or_else(|e| e.into_inner());
                zi.status.position = captured.position;
                zi.position_updated_at = Utc::now();
                let now = Instant::now();
                zi.last_command_at = now;
                zi.last_seek_at = now;
                zi.revision += 1;
                self.make_playback_event(to_zone_id, &zi)
            };
            self.emit("zone.playback", to_zone_id, &pb);
        }

        // Mirror a paused source. Protocols here have no "start paused" primitive, so the
        // target plays briefly during load → seek → pause. If the pause itself fails, the
        // target truthfully stays playing: tearing down playback that already moved would
        // be worse than an unapplied pause, so surface it as a retryable zone error.
        if !captured.resume_playing {
            let pos = if seeked {
                captured.position
            } else {
                Duration::ZERO
            };
            if ctrl.pause().await.is_ok() {
                let pb = {
                    let mut zi = to.inner.lock().unwrap_or_else(|e| e.into_inner());
                    zi.status.state = "PAUSED_PLAYBACK".into();
                    zi.status.position = pos;
                    zi.position_updated_at = Utc::now();
                    zi.last_command_at = Instant::now();
                    zi.revision += 1;
                    let _ = sync_active_listen(&mut zi, to_zone_id, PlaybackState::Paused);
                    self.make_playback_event(to_zone_id, &zi)
                };
                self.emit("zone.playback", to_zone_id, &pb);
            } else {
                tracing::warn!("transfer: failed to pause target zone {to_zone_id}");
                self.emit_zone_error(
                    to_zone_id,
                    "TRANSFER_PAUSE_FAILED",
                    "playback moved, but the target could not be paused".into(),
                    true,
                );
            }
        }
    }

    pub async fn set_volume(&self, zone_id: &str, volume: i32) -> Result<ZoneSnapshot> {
        if !(0..=100).contains(&volume) {
            return Err(QueueError::InvalidArgument(
                "volume must be between 0 and 100".into(),
            ));
        }
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        if !ctrl.info().has_volume {
            return Err(QueueError::CapabilityUnsupported(
                "renderer does not support volume control".into(),
            ));
        }
        ctrl.set_volume(volume)
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))?;
        let vol_ev = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.status.volume = volume;
            zi.status.has_vol_value = true;
            zi.revision += 1;
            VolumeEvent {
                zone_id: zone_id.into(),
                revision: zi.revision,
                volume: zi.status.volume,
                muted: zi.status.muted,
            }
        };
        self.emit("zone.volume", zone_id, &vol_ev);
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn set_mute(&self, zone_id: &str, muted: bool) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let ctrl = Arc::clone(&z.inner.lock().unwrap_or_else(|e| e.into_inner()).ctrl);
        if !ctrl.info().has_volume {
            return Err(QueueError::CapabilityUnsupported(
                "renderer does not support mute control".into(),
            ));
        }
        ctrl.set_mute(muted)
            .await
            .map_err(|e| QueueError::Renderer(e.to_string()))?;
        let vol_ev = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.status.muted = muted;
            zi.status.has_mute_val = true;
            zi.revision += 1;
            VolumeEvent {
                zone_id: zone_id.into(),
                revision: zi.revision,
                volume: zi.status.volume,
                muted: zi.status.muted,
            }
        };
        self.emit("zone.volume", zone_id, &vol_ev);
        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn set_shuffle(&self, zone_id: &str, enabled: bool) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let now_unix = Utc::now().timestamp();
        let recency = self.load_shuffle_recency(enabled, now_unix);
        let mut clear_next = None;
        let (changed, prev_len, old_cur_idx, tail_items, q_ev, pb_ev) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let prev_len = zi.queue.len();
            let old_cur_idx = zi.current_index;
            let changed = zi.shuffle != enabled;
            if changed {
                zi.shuffle = enabled;
                let cur_id = usize::try_from(zi.current_index)
                    .ok()
                    .and_then(|idx| zi.queue.get(idx))
                    .map(|it| it.item_id.clone())
                    .unwrap_or_default();
                if enabled {
                    zi.original_queue = zi.queue.clone();
                    let cur_item = zi.queue.iter().find(|it| it.item_id == cur_id).cloned();
                    let cur_artist = cur_item.as_ref().map(|it| it.track.artist.as_str());
                    let rest: Vec<Item> = zi
                        .queue
                        .iter()
                        .filter(|it| it.item_id != cur_id)
                        .cloned()
                        .collect();
                    let mut rng = rand::rng();
                    let shuffled = fresh_shuffle(rest, cur_artist, &recency, now_unix, &mut rng);
                    let mut next_q = Vec::with_capacity(zi.queue.len());
                    if let Some(cur) = cur_item {
                        next_q.push(cur);
                        zi.current_index = 0;
                    }
                    next_q.extend(shuffled);
                    zi.queue = next_q;
                } else {
                    let mut restored = zi.original_queue.clone();
                    let seen: std::collections::HashSet<String> =
                        restored.iter().map(|it| it.item_id.clone()).collect();
                    for it in &zi.queue {
                        if !seen.contains(&it.item_id) {
                            restored.push(it.clone());
                        }
                    }
                    zi.queue = restored;
                    zi.current_index = zi
                        .queue
                        .iter()
                        .position(|it| it.item_id == cur_id)
                        .map(|i| i as i32)
                        .unwrap_or(if zi.queue.is_empty() { -1 } else { 0 });
                }
                clear_next = invalidate_preload(&mut zi);
                zi.revision += 1;
            }
            let tail_items: Vec<Item> = if changed
                && zi.external_track.is_none()
                && zi.current_index >= 0
                && (zi.current_index as usize) < zi.queue.len()
            {
                zi.queue
                    .iter()
                    .skip(zi.current_index as usize + 1)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            (
                changed,
                prev_len,
                old_cur_idx,
                tail_items,
                Self::make_items_event(zone_id, &zi),
                self.make_playback_event(zone_id, &zi),
            )
        };
        self.emit("zone.queue", zone_id, &q_ev);
        self.emit("zone.playback", zone_id, &pb_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        if changed
            && prev_len > 1
            && old_cur_idx >= 0
            && (old_cur_idx as usize) < prev_len
            && !tail_items.is_empty()
        {
            self.sync_native_shuffle_tail(zone_id, &z, prev_len, old_cur_idx as usize, &tail_items)
                .await;
        }
        Ok(self.snapshot_zone(zone_id, &z))
    }

    async fn sync_native_shuffle_tail(
        &self,
        zone_id: &str,
        z: &Zone,
        prev_len: usize,
        old_cur_idx: usize,
        tail_items: &[Item],
    ) {
        let (ctrl, quality) = {
            let zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            (Arc::clone(&zi.ctrl), zi.audio_quality)
        };
        let Some(qc) = ctrl.as_queue_controller() else {
            return;
        };
        let Some((media, qualities)) = self.build_native_items(tail_items, &ctrl, quality).await
        else {
            z.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty = true;
            return;
        };
        // Remove items after old_cur_idx, then items before old_cur_idx, leaving ONLY the
        // currently playing track untouched at native index 0 before appending the shuffled tail.
        let mut ok = true;
        if old_cur_idx + 1 < prev_len {
            ok = qc
                .remove_queue_range(old_cur_idx + 1, prev_len - 1)
                .await
                .is_ok();
        }
        if ok && old_cur_idx > 0 {
            ok = qc.remove_queue_range(0, old_cur_idx - 1).await.is_ok();
        }
        if ok {
            ok = qc.append_queue(&media).await.is_ok();
        }
        if ok {
            remember_native_media(z, tail_items, media, qualities);
        } else {
            tracing::warn!(zone = %zone_id, "native shuffle tail sync failed");
            z.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .native_queue_dirty = true;
        }
    }

    async fn build_native_items(
        &self,
        items: &[Item],
        ctrl: &Arc<dyn Controller>,
        quality: AudioQuality,
    ) -> Option<(Vec<MediaItem>, Vec<AudioQuality>)> {
        let mut media = Vec::with_capacity(items.len());
        let mut qualities = Vec::with_capacity(items.len());
        for item in items {
            let (mi, eff_q) = self
                .build_media_item(&item.track, ctrl, quality)
                .await
                .ok()?;
            media.push(mi);
            qualities.push(eff_q);
        }
        Some((media, qualities))
    }

    fn load_shuffle_recency(&self, enabled: bool, now_unix: i64) -> RecentPlayRecency {
        if !enabled {
            return RecentPlayRecency::default();
        }
        self.catalog
            .recent_play_recency(now_unix - FRESH_SHUFFLE_WINDOW_SECS)
            .unwrap_or_else(|err| {
                tracing::warn!(
                    error = %err,
                    "recent_play_recency lookup failed; falling back to unweighted shuffle"
                );
                RecentPlayRecency::default()
            })
    }

    pub async fn set_repeat(&self, zone_id: &str, mode: RepeatMode) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let clear_next;
        let (ctrl, pb_ev) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.repeat = mode;
            clear_next = if super::compute_next_index(&zi) == Some(zi.next_index) {
                None
            } else {
                invalidate_preload(&mut zi)
            };
            zi.revision += 1;
            (Arc::clone(&zi.ctrl), self.make_playback_event(zone_id, &zi))
        };
        if let Some(qc) = ctrl.as_queue_controller() {
            // Tacet owns shuffle order; never enable device-side shuffle.
            let _ = qc.set_loop_mode(mode.as_str(), false).await;
        }
        self.emit("zone.playback", zone_id, &pb_ev);
        self.persist_zone_queues();
        clear_renderer_preload(clear_next).await;

        Ok(self.snapshot_zone(zone_id, &z))
    }

    pub async fn set_audio_quality(
        &self,
        zone_id: &str,
        quality: AudioQuality,
    ) -> Result<ZoneSnapshot> {
        let z = self
            .get_zone(zone_id)
            .ok_or_else(|| QueueError::ZoneNotFound(zone_id.into()))?;
        let _op = z.op_mu.lock().await;
        let clear_next;
        let (ctrl, need_reload, pb_ev, device_id) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            let changed = zi.audio_quality != quality;
            zi.audio_quality = quality;
            clear_next = if changed {
                invalidate_preload(&mut zi)
            } else {
                None
            };
            zi.revision += 1;
            let has_native_q = zi.ctrl.as_queue_controller().is_some()
                && zi.external_track.is_none()
                && zi.current_index >= 0;
            let live = is_live_playback(&zi);
            if changed && has_native_q && live {
                zi.native_quality_changed = true;
            }
            (
                Arc::clone(&zi.ctrl),
                has_native_q && !live && zi.queue.iter().any(|it| !it.track.is_live()),
                self.make_playback_event(zone_id, &zi),
                Self::device_identity(&zi.ctrl.info()),
            )
        };
        // Persist per-device quality (keyed by stable identity, not zone id) so it
        // survives a UPnP->OpenHome / protocol-projection swap and reboots. Read the
        // existing row first to preserve hidden/private/name/icon — and hold the
        // settings write lock across the whole read-modify-write, so a concurrent
        // writer (device PATCH) can't have its flags reverted by this stale full-row
        // upsert. The lock is released before any await below.
        {
            let _settings_guard = self.settings_write_lock();
            let mut settings = self
                .get_device_settings(&device_id)
                .unwrap_or_else(|| DeviceSettings::new(device_id.clone()));
            settings.audio_quality = Some(quality.as_str().to_string());
            if let Err(e) = self.upsert_device_settings(&settings) {
                // Live quality is already applied; only persistence failed (surfaces on restart).
                tracing::warn!(zone_id, %device_id, error = %e, "failed to persist device audio quality");
            }
        }
        self.emit("zone.playback", zone_id, &pb_ev);

        clear_renderer_preload(clear_next).await;
        if need_reload && ctrl.as_queue_controller().is_some() {
            let _ = self.start_current_locked(zone_id, &z, &ctrl, true).await;
        }
        Ok(self.snapshot_zone(zone_id, &z))
    }

    async fn start_current_locked(
        &self,
        zone_id: &str,
        z: &Zone,
        ctrl: &Arc<dyn Controller>,
        use_native_queue: bool,
    ) -> Result<()> {
        let (queue_items, cur_idx, requested_q, repeat_mode) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            // Bump last_command_at before multi-RPC native queue load so concurrent
            // status polls don't mistake post-DeleteAll Stopped for a natural track end.
            zi.last_command_at = Instant::now();
            (
                zi.queue.clone(),
                zi.current_index,
                zi.audio_quality,
                zi.repeat,
            )
        };
        if cur_idx < 0 || (cur_idx as usize) >= queue_items.len() {
            return Err(QueueError::EmptyQueue);
        }
        let cur_item = &queue_items[cur_idx as usize];
        let (media_item, eff_q) = self
            .build_media_item(&cur_item.track, ctrl, requested_q)
            .await?;

        if use_native_queue && let Some(qc) = ctrl.as_queue_controller() {
            let mut all_media = Vec::with_capacity(queue_items.len());
            let mut installed = std::collections::HashMap::new();
            let mut native_cur_idx = 0usize;
            for (i, it) in queue_items.iter().enumerate() {
                let built = if i == cur_idx as usize {
                    native_cur_idx = all_media.len();
                    Ok((media_item.clone(), eff_q))
                } else {
                    self.build_media_item(&it.track, ctrl, requested_q).await
                };
                if let Ok((mi, quality)) = built {
                    installed.insert(it.item_id.clone(), (mi.url.clone(), quality));
                    all_media.push(mi);
                }
            }
            if !all_media.is_empty() && qc.replace_queue(&all_media, native_cur_idx).await.is_ok() {
                // Ensure persisted repeat mode is synced and device-side shuffle is off.
                let _ = qc.set_loop_mode(repeat_mode.as_str(), false).await;
                {
                    let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
                    zi.native_queue_dirty = installed.len() != queue_items.len();
                    zi.native_index_override =
                        zi.native_queue_dirty.then_some(native_cur_idx as i32);
                    zi.native_quality_changed = false;
                    zi.native_media = installed;
                }
                self.finish_start_locked(zone_id, z, cur_item, &media_item, eff_q, false);
                return Ok(());
            }
        }

        ctrl.set_uri(&media_item)
            .await
            .map_err(QueueError::playback)?;
        ctrl.play().await.map_err(QueueError::playback)?;

        if ctrl.as_queue_controller().is_some() {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.native_media.clear();
            zi.native_index_override = Some(0);
            zi.native_queue_dirty = true;
        }
        self.finish_start_locked(zone_id, z, cur_item, &media_item, eff_q, true);
        Ok(())
    }

    fn finish_start_locked(
        &self,
        zone_id: &str,
        z: &Zone,
        cur_item: &Item,
        media: &crate::upnp::MediaItem,
        eff_q: AudioQuality,
        clear_preloaded: bool,
    ) {
        let (pb, flushed) = {
            let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
            zi.current_uri = media.url.clone();
            zi.external_track = None;
            zi.external_artwork_url = None;
            zi.restored_unplayed = false;
            zi.engine_dirty = false;
            zi.active_quality = Some(eff_q);
            zi.user_stopped = false;
            zi.loaded_at = Instant::now();
            zi.status.state = "PLAYING".into();
            zi.status.position = Duration::ZERO;
            zi.status.duration = media.duration;
            zi.position_updated_at = Utc::now();
            zi.last_command_at = Instant::now();
            if clear_preloaded {
                zi.next_preloaded = false;
                zi.next_uri.clear();
                zi.next_index = -1;
            }
            zi.revision += 1;
            let _ = cur_item;
            let flushed = sync_active_listen(&mut zi, zone_id, PlaybackState::Playing);
            (self.make_playback_event(zone_id, &zi), flushed)
        };
        if let Some(rec) = flushed {
            self.record_play_event_async(rec);
        }
        self.emit("zone.playback", zone_id, &pb);
    }
}

/// Snapshot of the source zone's playback context captured for a zone transfer.
struct TransferCapture {
    queue: Vec<Item>,
    original_queue: Vec<Item>,
    current_index: i32,
    current_item_id: String,
    shuffle: bool,
    repeat: RepeatMode,
    position: Duration,
    resume_playing: bool,
}

/// Target zone state saved before a transfer install, for rollback on start failure.
struct PrevTargetState {
    queue: Vec<Item>,
    original_queue: Vec<Item>,
    current_index: i32,
    shuffle: bool,
    repeat: RepeatMode,
    external_track: Option<Track>,
    external_artwork_url: Option<String>,
    restored_unplayed: bool,
    next_preloaded: bool,
    next_uri: String,
    next_index: i32,
    current_uri: String,
    status: crate::upnp::TransportStatus,
    position_updated_at: chrono::DateTime<chrono::Utc>,
}

impl TransferCapture {
    async fn prepare_radio_transfer<F: Future<Output = Option<u32>>>(
        &mut self,
        target: &Zone,
        probe: impl Fn(String, String) -> F,
    ) {
        let (info, quality) = {
            let zi = target.inner.lock().unwrap_or_else(|e| e.into_inner());
            (zi.ctrl.info(), zi.audio_quality)
        };
        for item in self.queue.iter_mut().filter(|item| item.track.is_live()) {
            let track = &mut item.track;
            if track.radio_bitrate_kbps.is_some()
                || check_radio_mime(&info, &track.mime).is_ok()
                || !radio_lossy_container(&info, quality).is_some_and(radio_transcode_available)
            {
                continue;
            }
            let rate = probe(track.external_id.clone(), normalize_mime(&track.mime)).await;
            track.radio_bitrate_kbps = rate;
            if let Some(original) = self
                .original_queue
                .iter_mut()
                .find(|i| i.item_id == item.item_id)
            {
                original.track.radio_bitrate_kbps = rate;
            }
        }
    }
}

fn check_transfer_radio(target: &Zone, queue: &[Item]) -> Result<()> {
    let (info, quality) = {
        let zi = target.inner.lock().unwrap_or_else(|e| e.into_inner());
        (zi.ctrl.info(), zi.audio_quality)
    };
    for item in queue.iter().filter(|item| item.track.is_live()) {
        resolve_radio_quality(&item.track, &info, quality, radio_transcode_available)?;
    }
    Ok(())
}

fn remember_native_media(
    z: &Zone,
    items: &[Item],
    media: Vec<MediaItem>,
    qualities: Vec<AudioQuality>,
) {
    let mut zi = z.inner.lock().unwrap_or_else(|e| e.into_inner());
    zi.native_media.extend(
        items
            .iter()
            .zip(media.into_iter().zip(qualities))
            .map(|(item, (media, quality))| (item.item_id.clone(), (media.url, quality))),
    );
}

fn is_stream_seekable(zi: &super::ZoneInner) -> bool {
    let info = zi.ctrl.info();
    if !info.supports_seek || is_live_playback(zi) {
        return false;
    }
    if info.kind == "player" || zi.external_track.is_some() {
        return true;
    }
    let cur_track = current_item_pair(zi).1;
    !zi.active_quality.is_some_and(|q| {
        q.is_opus()
            || (q == AudioQuality::Wav
                && cur_track
                    .as_ref()
                    .is_none_or(|t| t.source != SOURCE_LOCAL || is_dsd_track(t)))
    })
}

#[cfg(test)]
mod quality_identity_tests {
    use super::*;
    use crate::library::Catalog;
    use crate::queue::StreamMode;
    use crate::upnp::{MediaItem, RendererInfo, TransportStatus};
    use std::sync::Arc;

    struct StubDevice {
        info: RendererInfo,
    }

    #[async_trait::async_trait]
    impl Controller for StubDevice {
        fn info(&self) -> RendererInfo {
            self.info.clone()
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
    }

    fn dev(id: &str, kind: &str, loc: &str) -> Arc<StubDevice> {
        Arc::new(StubDevice {
            info: RendererInfo {
                id: id.into(),
                kind: kind.into(),
                name: "Studio".into(),
                location: loc.into(),
                host: "192.168.1.5".into(),
                ..Default::default()
            },
        })
    }

    #[tokio::test]
    async fn quality_survives_upnp_to_openhome_swap() {
        let cat = Catalog::new_in_memory(vec![]);
        let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
        let loc = "http://192.168.1.5:8080/desc.xml";

        // Plain UPnP projection of one physical device.
        mgr.register_renderer(dev("uuid:DEV1", "upnp", loc));
        assert!(mgr.zone_snapshot("uuid:DEV1").is_ok());

        // User picks WAV.
        let snap = mgr
            .set_audio_quality("uuid:DEV1", AudioQuality::Wav)
            .await
            .unwrap();
        assert_eq!(snap.audio_quality, AudioQuality::Wav);
        // Persisted under the stable identity (base UDN), not the transient zone id.
        let ds = mgr
            .get_device_settings("DEV1")
            .expect("device settings by identity");
        assert_eq!(ds.audio_quality.as_deref(), Some("wav"));

        // Same physical device reappears as an OpenHome projection: dedup replaces the
        // zone with a new id, but the quality follows the stable device identity.
        mgr.register_renderer(dev("openhome:uuid:DEV1", "openhome", loc));
        let snap2 = mgr
            .zone_snapshot("openhome:uuid:DEV1")
            .expect("openhome projection zone exists");
        assert_eq!(snap2.device_identity, "DEV1");
        assert_eq!(
            snap2.audio_quality,
            AudioQuality::Wav,
            "per-device quality survives a protocol-projection swap"
        );
    }
}
