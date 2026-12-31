use super::*;
use crate::library::{Catalog, DeviceSettings, SOURCE_LOCAL, Track};
use crate::player::{RegisterRequest, Registry, StateReport};
use std::sync::Arc;

#[tokio::test]
async fn zone_queue_and_transport_lifecycle() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);

    let mgr_reg = Arc::clone(&mgr);
    let reg = Registry::new(
        Some(Arc::new(move |c| mgr_reg.register_renderer(c))),
        None,
        None,
    );
    let r = reg
        .register(
            RegisterRequest {
                player_id: "test".into(),
                name: "Test Player".into(),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    let rp = reg.get(&r.zone_id, &r.token).unwrap();
    let mut stream = rp.attach_stream();

    // Auto-ack commands in background
    let rp_bg = Arc::clone(&rp);
    tokio::spawn(async move {
        while let Some(cmd) = stream.commands.recv().await {
            rp_bg.report_state(StateReport {
                stream_id: stream.id,
                cmd_id: cmd.id,
                ok: Some(true),
                state: if cmd.cmd_type == "pause" {
                    "PAUSED_PLAYBACK".into()
                } else {
                    "PLAYING".into()
                },
                ..Default::default()
            });
        }
    });

    let tr = Track {
        id: "local:1".into(),
        source: SOURCE_LOCAL.into(),
        title: "So What".into(),
        artist: "Miles Davis".into(),
        mime: "audio/flac".into(),
        ext: ".flac".into(),
        duration_sec: 560,
        ..Default::default()
    };

    let snap = mgr.set_queue(&r.zone_id, vec![tr], 0, true).await.unwrap();
    assert_eq!(snap.queue.len(), 1);
    assert_eq!(snap.current_index, 0);
    assert_eq!(snap.state, PlaybackState::Playing);

    let snap = mgr.pause(&r.zone_id).await.unwrap();
    assert_eq!(snap.state, PlaybackState::Paused);

    let snap = mgr.set_volume(&r.zone_id, 65).await.unwrap();
    assert_eq!(snap.volume, 65);

    mgr.close();
}

struct TestPlayerHarness {
    cat: Arc<Catalog>,
    mgr: Arc<Manager>,
    zone_id: String,
    rp: Arc<crate::player::RemotePlayer>,
    stream_id: u64,
    played_urls: Arc<std::sync::Mutex<Vec<String>>>,
    next_urls: Arc<std::sync::Mutex<Vec<String>>>,
    preload_count: Arc<std::sync::atomic::AtomicUsize>,
}

fn test_track(n: i32) -> Track {
    Track {
        id: format!("local:{n}"),
        source: SOURCE_LOCAL.into(),
        title: format!("Track {n}"),
        artist: "Artist".into(),
        mime: "audio/flac".into(),
        ext: ".flac".into(),
        duration_sec: 120,
        ..Default::default()
    }
}

fn setup_player_harness(player_id: &str) -> TestPlayerHarness {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mgr_reg = Arc::clone(&mgr);
    let mgr_push = Arc::clone(&mgr);
    let reg = Registry::new(
        Some(Arc::new(move |c| mgr_reg.register_renderer(c))),
        None,
        Some(Arc::new(move |ev| mgr_push.apply_device_event(ev))),
    );
    let r = reg
        .register(
            RegisterRequest {
                player_id: player_id.into(),
                name: "Queue Player".into(),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    let rp = reg.get(&r.zone_id, &r.token).unwrap();
    let mut stream = rp.attach_stream();

    let rp_bg = Arc::clone(&rp);
    let played_urls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let played_urls_bg = Arc::clone(&played_urls);
    let preload_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let preload_count_bg = Arc::clone(&preload_count);
    let next_urls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let next_urls_bg = Arc::clone(&next_urls);
    tokio::spawn(async move {
        while let Some(cmd) = stream.commands.recv().await {
            let url = cmd
                .media
                .as_ref()
                .map(|m| m.url.clone())
                .unwrap_or_default();
            if cmd.cmd_type == "set_next_uri" {
                preload_count_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if !url.is_empty() {
                    next_urls_bg.lock().unwrap().push(url.clone());
                }
            } else if !url.is_empty() {
                played_urls_bg.lock().unwrap().push(url.clone());
            }
            rp_bg.report_state(StateReport {
                stream_id: stream.id,
                cmd_id: cmd.id,
                ok: Some(true),
                state: "PLAYING".into(),
                track_uri: url,
                ..Default::default()
            });
        }
    });
    TestPlayerHarness {
        cat,
        mgr,
        zone_id: r.zone_id,
        rp,
        stream_id: stream.id,
        played_urls,
        next_urls,
        preload_count,
    }
}

#[tokio::test]
async fn by_id_queue_ops_repeat_and_shuffle() {
    let h = setup_player_harness("qtest");
    let snap = h
        .mgr
        .set_queue(
            &h.zone_id,
            vec![test_track(1), test_track(2), test_track(3)],
            0,
            true,
        )
        .await
        .unwrap();
    assert_eq!(snap.queue.len(), 3);
    let id0 = snap.queue[0].item_id.clone();
    let id2 = snap.queue[2].item_id.clone();

    let snap = h.mgr.move_item_by_id(&h.zone_id, &id2, 1).await.unwrap();
    assert_eq!(snap.queue[1].item_id, id2);
    let snap = h.mgr.play_index(&h.zone_id, 1).await.unwrap();
    assert_eq!(snap.current_index, 1);

    assert!(matches!(
        h.mgr.remove_item_by_id(&h.zone_id, "missing_id").await,
        Err(QueueError::InvalidIndex)
    ));
    let snap = h.mgr.remove_item_by_id(&h.zone_id, &id0).await.unwrap();
    assert_eq!(snap.queue.len(), 2);
    assert_eq!(snap.current_index, 0);

    // Repeat All wraps next() from last to 0
    h.mgr.set_repeat(&h.zone_id, RepeatMode::All).await.unwrap();
    assert_eq!(h.mgr.next(&h.zone_id).await.unwrap().current_index, 1);
    let snap = h.mgr.next(&h.zone_id).await.unwrap();
    assert_eq!(snap.current_index, 0);

    // Shuffle toggle preserves current track
    let cur_before = snap.queue[snap.current_index as usize].track.id.clone();
    let snap = h.mgr.set_shuffle(&h.zone_id, true).await.unwrap();
    assert!(snap.shuffle);
    assert_eq!(snap.queue[snap.current_index as usize].track.id, cur_before);
    assert!(!h.mgr.set_shuffle(&h.zone_id, false).await.unwrap().shuffle);
    h.mgr.close();
}

fn report_near_end(h: &TestPlayerHarness, seconds: f64) {
    let url = h.played_urls.lock().unwrap().last().unwrap().clone();
    h.rp.report_state(StateReport {
        stream_id: h.stream_id,
        state: "PLAYING".into(),
        track_uri: url,
        position_sec: Some(seconds),
        duration_sec: Some(120.),
        ..Default::default()
    });
}

async fn wait_for_preload(h: &TestPlayerHarness) {
    let zone = h.mgr.get_zone(&h.zone_id).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while zone.inner.lock().unwrap().next_uri.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("preload not acknowledged");
}

#[tokio::test]
async fn gapless_duplicate_waits_for_natural_stop() {
    let h = setup_player_harness("duplicate");
    h.mgr
        .set_queue(&h.zone_id, vec![test_track(1), test_track(1)], 0, true)
        .await
        .unwrap();
    for sec in [105., 106.] {
        report_near_end(&h, sec);
        let snap = h.mgr.zone_snapshot(&h.zone_id).unwrap();
        assert_eq!(snap.current_index, 0);
        assert!(!snap.gapless_armed);
    }
    let zone = h.mgr.get_zone(&h.zone_id).unwrap();
    {
        let mut zi = zone.inner.lock().unwrap();
        zi.loaded_at -= std::time::Duration::from_secs(120);
        zi.last_command_at = zi.loaded_at;
    }
    h.rp.report_state(StateReport {
        stream_id: h.stream_id,
        state: "STOPPED".into(),
        ..Default::default()
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while h.played_urls.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("duplicate did not start after natural end");
    assert_eq!(h.mgr.zone_snapshot(&h.zone_id).unwrap().current_index, 1);
    assert!(h.next_urls.lock().unwrap().is_empty());
    h.mgr.close();
}

#[tokio::test]
async fn gapless_removal_and_repeat_one_clear_renderer_standby() {
    for remove in [true, false] {
        let h = setup_player_harness("clear-next");
        h.mgr
            .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], 0, true)
            .await
            .unwrap();
        report_near_end(&h, 105.);
        wait_for_preload(&h).await;
        let snap = if remove {
            h.mgr.remove_item(&h.zone_id, 1).await.unwrap()
        } else {
            h.mgr.set_repeat(&h.zone_id, RepeatMode::One).await.unwrap()
        };
        assert!(!snap.gapless_armed);
        // Two set_next_uri commands, only the first carrying media.
        assert_eq!(h.preload_count.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(h.next_urls.lock().unwrap().len(), 1);
        h.mgr.close();
    }
}

#[tokio::test]
async fn gapless_append_only_clears_a_wrapping_successor() {
    for start in [0, 1] {
        let h = setup_player_harness("wrap");
        h.mgr
            .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], start, true)
            .await
            .unwrap();
        h.mgr.set_repeat(&h.zone_id, RepeatMode::All).await.unwrap();
        report_near_end(&h, 105.);
        wait_for_preload(&h).await;
        h.mgr
            .enqueue(&h.zone_id, vec![test_track(3)])
            .await
            .unwrap();
        let expected = if start == 0 { 1 } else { 2 };
        assert_eq!(
            h.preload_count.load(std::sync::atomic::Ordering::SeqCst),
            expected
        );
        assert_eq!(h.next_urls.lock().unwrap().len(), 1);
        h.mgr.close();
    }
}

#[tokio::test]
async fn gapless_pending_preload_cannot_target_reused_indices() {
    let h = setup_player_harness("replace-next");
    h.mgr
        .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    // On the current-thread runtime both builds are queued before either gets to run.
    report_near_end(&h, 105.);
    h.mgr
        .play_next(&h.zone_id, vec![test_track(3)])
        .await
        .unwrap();
    report_near_end(&h, 106.);
    wait_for_preload(&h).await;
    let next = h.next_urls.lock().unwrap().clone();
    assert_eq!(next.len(), 1);
    assert!(next[0].ends_with("local:3.flac"), "{next:?}");
    h.mgr.close();
}

#[tokio::test]
async fn gapless_preload_fires_once_and_advances_on_uri_change() {
    let h = setup_player_harness("qgapless");
    h.mgr
        .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    let cur_url = h
        .played_urls
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap_or_default();
    h.preload_count
        .store(0, std::sync::atomic::Ordering::SeqCst);
    for sec in [105.0, 106.0, 107.0, 108.0, 109.0] {
        h.rp.report_state(StateReport {
            stream_id: h.stream_id,
            state: "PLAYING".into(),
            track_uri: cur_url.clone(),
            position_sec: Some(sec),
            duration_sec: Some(120.0),
            ..Default::default()
        });
    }
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        h.preload_count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "gapless preload must fire once, not on every position tick"
    );

    let next_url = h
        .next_urls
        .lock()
        .unwrap()
        .last()
        .cloned()
        .unwrap_or_default();
    assert!(!next_url.is_empty());
    h.rp.report_state(StateReport {
        stream_id: h.stream_id,
        state: "PLAYING".into(),
        track_uri: next_url,
        position_sec: Some(0.5),
        duration_sec: Some(120.0),
        ..Default::default()
    });
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let after = h.mgr.zone_snapshot(&h.zone_id).unwrap();
        if after.current_index == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for gapless advance to index 1 (got {})",
            after.current_index
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    h.mgr.close();
}

struct MockNative {
    info: crate::upnp::RendererInfo,
    fail_native: std::sync::atomic::AtomicBool,
    native_calls: std::sync::atomic::AtomicUsize,
    set_uri_calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl crate::upnp::Controller for MockNative {
    fn info(&self) -> crate::upnp::RendererInfo {
        self.info.clone()
    }
    fn local_ip(&self) -> String {
        "127.0.0.1".into()
    }
    async fn set_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
        self.set_uri_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    async fn set_next_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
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
    async fn seek(&self, _pos: std::time::Duration) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_volume(&self, _v: i32) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_mute(&self, _m: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn status(&self) -> crate::upnp::Result<crate::upnp::TransportStatus> {
        Ok(crate::upnp::TransportStatus {
            has_queue_index: true,
            queue_index: 0,
            state: "PLAYING".into(),
            ..Default::default()
        })
    }
    fn as_queue_controller(&self) -> Option<&dyn crate::upnp::QueueController> {
        Some(self)
    }
}

#[async_trait::async_trait]
impl crate::upnp::QueueController for MockNative {
    async fn replace_queue(
        &self,
        _items: &[crate::upnp::MediaItem],
        _start_index: usize,
    ) -> crate::upnp::Result<()> {
        self.native_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail_native.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::upnp::UpnpError::Other(
                "native queue unsupported".into(),
            ));
        }
        Ok(())
    }
    async fn append_queue(&self, _items: &[crate::upnp::MediaItem]) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn remove_queue_range(&self, _s: usize, _e: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn move_queue_item(&self, _from: usize, _to: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn play_index(&self, _idx: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn next(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn previous(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_loop_mode(&self, _repeat: &str, _shuffle: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn native_queue_controller_routing_and_fallback() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:mock_native".into(),
            name: "Mock Native".into(),
            kind: "linkplay".into(),
            ..Default::default()
        },
        fail_native: AtomicBool::new(false),
        native_calls: AtomicUsize::new(0),
        set_uri_calls: AtomicUsize::new(0),
    });
    mgr.register_renderer(mock.clone());

    let tr = test_track(1);
    mgr.set_queue("upnp:mock_native", vec![tr.clone()], 0, true)
        .await
        .unwrap();
    assert_eq!(mock.native_calls.load(Ordering::SeqCst), 1);
    assert_eq!(mock.set_uri_calls.load(Ordering::SeqCst), 0);

    mock.fail_native.store(true, Ordering::SeqCst);
    mgr.set_queue(
        "upnp:mock_native",
        vec![tr, test_track(2), test_track(3)],
        1,
        true,
    )
    .await
    .unwrap();
    assert_eq!(mock.native_calls.load(Ordering::SeqCst), 2);
    assert_eq!(mock.set_uri_calls.load(Ordering::SeqCst), 1);

    // Single-item fallback reports device index zero even when playing server item 1.
    mgr.test_advance_listen("upnp:mock_native", std::time::Duration::from_secs(10));
    mgr.test_poll_zone("upnp:mock_native").await;
    assert_eq!(
        mgr.zone_snapshot("upnp:mock_native").unwrap().current_index,
        1
    );
    assert_eq!(mock.set_uri_calls.load(Ordering::SeqCst), 1);
    mgr.close();
}

struct RecordingNative {
    info: crate::upnp::RendererInfo,
    replaced: std::sync::Mutex<Vec<(Vec<String>, usize)>>,
    played_indices: std::sync::Mutex<Vec<usize>>,
}
#[async_trait::async_trait]
impl crate::upnp::Controller for RecordingNative {
    fn info(&self) -> crate::upnp::RendererInfo {
        self.info.clone()
    }
    fn local_ip(&self) -> String {
        "127.0.0.1".into()
    }
    async fn set_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_next_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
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
    async fn seek(&self, _pos: std::time::Duration) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn status(&self) -> crate::upnp::Result<crate::upnp::TransportStatus> {
        Ok(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            ..Default::default()
        })
    }
    async fn set_volume(&self, _vol: i32) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_mute(&self, _muted: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
    fn as_queue_controller(&self) -> Option<&dyn crate::upnp::QueueController> {
        Some(self)
    }
}
#[async_trait::async_trait]
impl crate::upnp::QueueController for RecordingNative {
    async fn replace_queue(
        &self,
        items: &[crate::upnp::MediaItem],
        start_index: usize,
    ) -> crate::upnp::Result<()> {
        self.replaced
            .lock()
            .unwrap()
            .push((items.iter().map(|m| m.id.clone()).collect(), start_index));
        Ok(())
    }
    async fn append_queue(&self, _items: &[crate::upnp::MediaItem]) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn remove_queue_range(&self, _s: usize, _e: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn move_queue_item(&self, _from: usize, _to: usize) -> crate::upnp::Result<()> {
        Err(crate::upnp::UpnpError::ActionUnsupported)
    }
    async fn play_index(&self, idx: usize) -> crate::upnp::Result<()> {
        self.played_indices.lock().unwrap().push(idx);
        Ok(())
    }
    async fn next(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn previous(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_loop_mode(&self, _repeat: &str, _shuffle: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn play_next_reloads_native_queue_on_next_when_move_fails() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let mock = Arc::new(RecordingNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:wiim".into(),
            name: "Living Room Wiim".into(),
            kind: "linkplay".into(),
            ..Default::default()
        },
        replaced: std::sync::Mutex::new(Vec::new()),
        played_indices: std::sync::Mutex::new(Vec::new()),
    });
    mgr.register_renderer(mock.clone());

    // Start a 3-track album, insert track 99 as Play Next (native move_queue_item fails), then press Next.
    mgr.set_queue(
        "upnp:wiim",
        vec![test_track(1), test_track(2), test_track(3)],
        0,
        true,
    )
    .await
    .unwrap();
    mgr.play_next("upnp:wiim", vec![test_track(99)])
        .await
        .unwrap();
    let snap = mgr.next("upnp:wiim").await.unwrap();

    assert_eq!(snap.current_index, 1);
    assert_eq!(snap.current_track.unwrap().id, "local:99");
    // Must NOT call play_index(1) on the stale device queue; must reload via replace_queue starting at index 1.
    assert!(mock.played_indices.lock().unwrap().is_empty());
    {
        let replaced = mock.replaced.lock().unwrap();
        assert_eq!(replaced.len(), 2);
        assert_eq!(
            replaced[1],
            (
                vec![
                    "local:1".to_string(),
                    "local:99".to_string(),
                    "local:2".to_string(),
                    "local:3".to_string(),
                ],
                1,
            )
        );
    }

    // Once reloaded, subsequent next() uses native play_index cleanly.
    mgr.next("upnp:wiim").await.unwrap();
    assert_eq!(*mock.played_indices.lock().unwrap(), vec![2]);

    mgr.close();
}

#[tokio::test]
async fn event_log_writes_jsonl_for_sse_and_gena() {
    struct SharedBuf(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    mgr.set_event_log(Some(Box::new(SharedBuf(Arc::clone(&buf)))));

    mgr.broadcast("settings.updated", &serde_json::json!({"ok": true}));
    mgr.apply_device_event(crate::upnp::DeviceEvent {
        renderer_id: "zone:test".into(),
        service: "AVTransport".into(),
        has_state: true,
        state: "PLAYING".into(),
        ..Default::default()
    });
    mgr.close();

    let text = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["src"], "sse");
    assert!(lines[0]["ts"].as_str().unwrap().ends_with('Z'));
    assert_eq!(lines[1]["src"], "gena");
    assert_eq!(lines[1]["zoneId"], "zone:test");
}

#[tokio::test]
async fn zone_persistence_and_repeat_one_no_self_preload() {
    use crate::upnp::{Controller, MediaItem, RendererInfo, TransportStatus, UpnpError};
    use async_trait::async_trait;
    use std::time::Duration;

    struct StubUpnp(RendererInfo);
    #[async_trait]
    impl Controller for StubUpnp {
        fn info(&self) -> RendererInfo {
            self.0.clone()
        }
        fn local_ip(&self) -> String {
            "127.0.0.1".into()
        }
        async fn set_uri(&self, _: &MediaItem) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn set_next_uri(&self, _: &MediaItem) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn play(&self) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn pause(&self) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn stop(&self) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn seek(&self, _: Duration) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn set_volume(&self, _: i32) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn set_mute(&self, _: bool) -> std::result::Result<(), UpnpError> {
            Ok(())
        }
        async fn status(&self) -> std::result::Result<TransportStatus, UpnpError> {
            Ok(TransportStatus::default())
        }
    }

    // Repeat=One must NOT self-preload the same track as next_uri.
    let h = setup_player_harness("qrep1");
    h.mgr
        .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    h.mgr.set_repeat(&h.zone_id, RepeatMode::One).await.unwrap();
    h.preload_count
        .store(0, std::sync::atomic::Ordering::SeqCst);
    h.rp.report_state(StateReport {
        stream_id: h.stream_id,
        state: "PLAYING".into(),
        position_sec: Some(110.0),
        duration_sec: Some(120.0),
        ..Default::default()
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(h.preload_count.load(std::sync::atomic::Ordering::SeqCst), 0);
    h.mgr.close();

    // Persisted UPnP zone queue + repeat mode must restore across Manager restarts.
    let cat = Catalog::new_in_memory(vec![]);
    let mk_info = || RendererInfo {
        id: "upnp:persist1".into(),
        name: "Persist Zone".into(),
        kind: "upnp".into(),
        ..Default::default()
    };
    let mgr1 = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    mgr1.register_renderer(Arc::new(StubUpnp(mk_info())));
    let t1 = test_track(1);
    let t2 = test_track(2);
    mgr1.set_queue("upnp:persist1", vec![t1.clone(), t2], 0, true)
        .await
        .unwrap();
    mgr1.set_repeat("upnp:persist1", RepeatMode::All)
        .await
        .unwrap();
    mgr1.close();

    let mgr2 = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    mgr2.load_persisted_zones();
    mgr2.register_renderer(Arc::new(StubUpnp(mk_info())));
    let snap = mgr2.zone_snapshot("upnp:persist1").unwrap();
    assert_eq!(snap.queue.len(), 2);
    assert_eq!(snap.queue[0].track.id, t1.id);
    assert_eq!(snap.repeat, RepeatMode::All);
    mgr2.close();
}

#[test]
fn opus_container_negotiation_and_endpoint_mime_check() {
    let mk_player = |protos: &[&str]| crate::upnp::RendererInfo {
        id: "player:1".into(),
        kind: "player".into(),
        name: "Browser".into(),
        sink_protocols: protos.iter().map(|s| (*s).to_string()).collect(),
        ..Default::default()
    };

    // Chrome / Firefox -> ogg
    let chrome = mk_player(&["audio/ogg; codecs=\"opus\"", "audio/webm; codecs=\"opus\""]);
    assert_eq!(negotiate_opus_container(&chrome), "ogg");

    // Safari 17.4+ -> webm
    let safari_new = mk_player(&["audio/webm; codecs=\"opus\"", "audio/mp4; codecs=\"opus\""]);
    assert_eq!(negotiate_opus_container(&safari_new), "webm");

    // Older Safari / iOS -> mp4
    let safari_old = mk_player(&["audio/mp4; codecs=\"opus\"", "audio/aac"]);
    assert_eq!(negotiate_opus_container(&safari_old), "mp4");

    // Endpoint MIME capability check
    assert!(check_endpoint_mime(&safari_old, "audio/mp4").is_ok());
    assert!(matches!(
        check_endpoint_mime(&safari_old, "audio/flac"),
        Err(QueueError::CapabilityUnsupported(_))
    ));
}

#[test]
fn endpoint_mime_check_matches_radio_aliases_in_player_reports() {
    let player = crate::upnp::RendererInfo {
        kind: "player".into(),
        sink_protocols: [
            "http-get:*:audio/aacp:*",
            "http-get:*:application/ogg; codecs=opus:*",
            "http-get:*:audio/mp3:*",
            "http-get:*:application/x-mpegURL:*",
        ]
        .map(String::from)
        .to_vec(),
        ..Default::default()
    };
    for mime in [
        "audio/aac",
        "audio/ogg",
        "audio/mpeg; charset=UTF-8",
        "application/vnd.apple.mpegurl",
    ] {
        assert!(check_endpoint_mime(&player, mime).is_ok(), "{mime}");
    }
    assert!(check_endpoint_mime(&player, "audio/mpeg4").is_err());
}

async fn wait_history_count(cat: &Catalog, expected: i64) -> Vec<crate::library::PlayHistoryEntry> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let (items, total) = cat.play_history(50, 0, None, None).unwrap();
        if total >= expected {
            return items;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {expected} history rows (got {total})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn active_listen_skips_stops_gapless_and_foreign_takeover() {
    let h = setup_player_harness("qlisten");
    let mut t1 = test_track(1);
    t1.duration_sec = 180;
    let mut t2 = test_track(2);
    t2.duration_sec = 300;
    let mut t3 = test_track(3);
    t3.duration_sec = 200;

    h.mgr
        .set_queue(&h.zone_id, vec![t1, t2, t3], 0, true)
        .await
        .unwrap();

    // 1. Explicit next() after 10s -> Skipped
    h.mgr
        .test_advance_listen(&h.zone_id, std::time::Duration::from_secs(10));
    h.mgr.next(&h.zone_id).await.unwrap();
    let rows = wait_history_count(&h.cat, 1).await;
    assert_eq!(rows[0].track_id, "local:1");
    assert_eq!(rows[0].outcome, crate::library::PlayOutcome::Skipped);
    assert_eq!(rows[0].duration_sec, 180);

    // 2. Gapless transition after 160s on t2 (dur 300s) -> Completed once with t2's duration,
    //    and t3 must NOT be recorded at 0s.
    let t2_url = h.played_urls.lock().unwrap().last().cloned().unwrap();
    h.mgr
        .test_advance_listen(&h.zone_id, std::time::Duration::from_secs(160));
    h.rp.report_state(StateReport {
        stream_id: h.stream_id,
        state: "PLAYING".into(),
        track_uri: t2_url,
        position_sec: Some(290.0),
        duration_sec: Some(300.0),
        ..Default::default()
    });
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    let t3_url = h.next_urls.lock().unwrap().last().cloned().unwrap();
    h.rp.report_state(StateReport {
        stream_id: h.stream_id,
        state: "PLAYING".into(),
        track_uri: t3_url,
        position_sec: Some(0.5),
        duration_sec: Some(200.0),
        ..Default::default()
    });
    let rows = wait_history_count(&h.cat, 2).await;
    assert_eq!(rows.len(), 2, "t3 must not be recorded prematurely at 0s");
    assert_eq!(rows[0].track_id, "local:2");
    assert_eq!(rows[0].outcome, crate::library::PlayOutcome::Completed);
    assert_eq!(rows[0].duration_sec, 300);

    // 3. User stop() after 12s on t3 -> Partial (Interrupted, NOT Skipped)
    h.mgr
        .test_advance_listen(&h.zone_id, std::time::Duration::from_secs(12));
    h.mgr.stop(&h.zone_id).await.unwrap();
    let rows = wait_history_count(&h.cat, 3).await;
    assert_eq!(rows[0].track_id, "local:3");
    assert_eq!(rows[0].outcome, crate::library::PlayOutcome::Partial);

    h.mgr.close();
}

struct MockPollNative {
    info: crate::upnp::RendererInfo,
    status: std::sync::Mutex<crate::upnp::TransportStatus>,
}

#[async_trait::async_trait]
impl crate::upnp::Controller for MockPollNative {
    fn info(&self) -> crate::upnp::RendererInfo {
        self.info.clone()
    }
    fn local_ip(&self) -> String {
        "127.0.0.1".into()
    }
    async fn set_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_next_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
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
    async fn seek(&self, _pos: std::time::Duration) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn status(&self) -> crate::upnp::Result<crate::upnp::TransportStatus> {
        Ok(self.status.lock().unwrap().clone())
    }
    async fn set_volume(&self, _v: i32) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_mute(&self, _m: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
    fn as_queue_controller(&self) -> Option<&dyn crate::upnp::QueueController> {
        Some(self)
    }
}

#[async_trait::async_trait]
impl crate::upnp::QueueController for MockPollNative {
    async fn replace_queue(
        &self,
        _items: &[crate::upnp::MediaItem],
        _start_index: usize,
    ) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn append_queue(&self, _items: &[crate::upnp::MediaItem]) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn remove_queue_range(&self, _from: usize, _to: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn move_queue_item(&self, _from: usize, _to: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn play_index(&self, _index: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn next(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn previous(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_loop_mode(&self, _repeat: &str, _shuffle: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn native_queue_partial_load_advances_only_when_device_index_changes() {
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Direct,
    );
    let zone = "cast:partial";
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: zone.into(),
            kind: "cast".into(),
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            has_queue_index: true,
            queue_index: 0,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());
    let unresolved = Track {
        id: "radio:missing".into(),
        external_id: String::new(),
        ..test_station()
    };
    let loaded = mgr
        .set_queue(
            zone,
            vec![unresolved, test_track(2), test_station()],
            1,
            true,
        )
        .await
        .unwrap();
    let z = mgr.get_zone(zone).unwrap();
    let station_uri = {
        let zi = z.inner.lock().unwrap();
        assert!(zi.native_queue_dirty);
        assert_eq!(zi.native_media.len(), 2);
        zi.native_media[&loaded.queue[2].item_id].0.clone()
    };
    mgr.test_advance_listen(zone, std::time::Duration::from_secs(10));
    mgr.test_poll_zone(zone).await;
    assert_eq!(mgr.zone_snapshot(zone).unwrap().current_index, 1);

    // Device index 1 now means the station, not the server's current item.
    {
        let mut status = mock.status.lock().unwrap();
        status.queue_index = 1;
        status.track_uri = station_uri;
    }
    mgr.test_poll_zone(zone).await;
    assert_eq!(mgr.zone_snapshot(zone).unwrap().current_index, 2);
    mgr.close();
}

#[tokio::test]
async fn native_queue_transition_end_of_queue_and_repeat_one_accounting() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: "cast:acct".into(),
            kind: "cast".into(),
            name: "Cast".into(),
            has_volume: true,
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            has_queue_index: true,
            queue_index: 0,
            has_position: true,
            position: std::time::Duration::from_secs(0),
            duration: std::time::Duration::from_secs(180),
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());

    let mut t1 = test_track(1);
    t1.duration_sec = 180;
    let mut t2 = test_track(2);
    t2.duration_sec = 300;
    mgr.set_queue("cast:acct", vec![t1, t2], 0, true)
        .await
        .unwrap();

    // play_index must NOT record prematurely at 0s
    mgr.play_index("cast:acct", 0).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(cat.play_history(10, 0, None, None).unwrap().1, 0);

    // 1. Native transition queue_index 0 -> 1 with renderer already reporting t2's 300s duration:
    //    t1 must flush as Completed with t1's own 180s duration.
    mgr.test_advance_listen("cast:acct", std::time::Duration::from_secs(100));
    {
        let mut st = mock.status.lock().unwrap();
        st.queue_index = 1;
        st.position = std::time::Duration::from_secs(2);
        st.duration = std::time::Duration::from_secs(300);
    }
    mgr.test_poll_zone("cast:acct").await;
    let rows = wait_history_count(&cat, 1).await;
    assert_eq!(rows[0].track_id, "local:1");
    assert_eq!(rows[0].outcome, crate::library::PlayOutcome::Completed);
    assert_eq!(rows[0].duration_sec, 180);

    // 2. Native RepeatMode::One position wraparound (200s -> 3s) emits Completed for repeat #1
    mgr.set_repeat("cast:acct", RepeatMode::One).await.unwrap();
    {
        let mut st = mock.status.lock().unwrap();
        st.position = std::time::Duration::from_secs(200);
    }
    mgr.test_poll_zone("cast:acct").await;
    mgr.test_advance_listen("cast:acct", std::time::Duration::from_secs(160));
    {
        let mut st = mock.status.lock().unwrap();
        st.position = std::time::Duration::from_secs(3);
    }
    mgr.test_poll_zone("cast:acct").await;
    let rows = wait_history_count(&cat, 2).await;
    assert_eq!(rows[0].track_id, "local:2");
    assert_eq!(rows[0].outcome, crate::library::PlayOutcome::Completed);
    assert_eq!(rows[0].duration_sec, 300);

    // 3. End-of-queue PLAYING -> STOPPED flushes repeat #2 immediately as Completed
    mgr.set_repeat("cast:acct", RepeatMode::Off).await.unwrap();
    mgr.test_advance_listen("cast:acct", std::time::Duration::from_secs(170));
    {
        let mut st = mock.status.lock().unwrap();
        st.state = "STOPPED".into();
    }
    mgr.test_poll_zone("cast:acct").await;
    let rows = wait_history_count(&cat, 3).await;
    assert_eq!(rows[0].track_id, "local:2");
    assert_eq!(rows[0].outcome, crate::library::PlayOutcome::Completed);

    mgr.close();
}

#[tokio::test]
async fn paused_zone_at_zero_does_not_emit_playback_events_every_poll() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:paused0".into(),
            kind: "upnp".into(),
            name: "Paused".into(),
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PAUSED".into(),
            position: std::time::Duration::ZERO,
            has_position: true,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());
    mgr.test_poll_zone("upnp:paused0").await;
    let first = mgr.zone_snapshot("upnp:paused0").unwrap();
    mgr.test_poll_zone("upnp:paused0").await;
    let second = mgr.zone_snapshot("upnp:paused0").unwrap();
    // A paused zone sitting at 00:00 must not bump revision / emit on every poll.
    assert_eq!(second.revision, first.revision);
    assert_eq!(second.position_sec, 0);
    mgr.close();
}

#[tokio::test]
async fn never_started_queue_still_detects_foreign_matching_title() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:neverstart".into(),
            kind: "upnp".into(),
            name: "Never Started".into(),
            host: "192.168.68.58".into(),
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            track_uri: "http://192.168.68.10:8080/media/qobuz/999.flac".into(),
            track_meta: Some(crate::upnp::TransportTrackMeta {
                title: "Track 1".into(),
                artist: "Artist".into(),
                album: String::new(),
                artwork_url: String::new(),
            }),
            position: std::time::Duration::from_secs(5),
            duration: std::time::Duration::from_secs(120),
            has_position: true,
            queue_index: 0,
            has_queue_index: true,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());
    // Queued but never started: current_uri empty, active_quality None, restored_unplayed false.
    mgr.set_queue(
        "upnp:neverstart",
        vec![test_track(1), test_track(2)],
        0,
        false,
    )
    .await
    .unwrap();
    mgr.test_poll_zone("upnp:neverstart").await;
    let snap = mgr.zone_snapshot("upnp:neverstart").unwrap();
    // A foreign source playing a matching title must surface as external, not adopt the queue.
    assert!(snap.current_item_id.is_empty());
    assert_eq!(snap.current_track.unwrap().id, "");
    mgr.close();
}

#[tokio::test]
async fn restored_native_queue_playing_tacet_track_is_not_external() {
    let cat = Catalog::new_in_memory(vec![]);
    let mk_info = || crate::upnp::RendererInfo {
        id: "upnp:restore1".into(),
        kind: "upnp".into(),
        name: "Restore Wiim".into(),
        host: "192.168.68.58".into(),
        ..Default::default()
    };
    // Persist a queue, then "restart" the manager (active_quality/current_uri are not restored).
    let mgr1 = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    mgr1.register_renderer(Arc::new(MockPollNative {
        info: mk_info(),
        status: std::sync::Mutex::new(crate::upnp::TransportStatus::default()),
    }));
    mgr1.set_queue("upnp:restore1", vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    mgr1.close();

    let mgr2 = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    mgr2.load_persisted_zones();
    // The renderer is still playing Tacet's own queued track after the restart.
    let mock = Arc::new(MockPollNative {
        info: mk_info(),
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            track_uri: "http://127.0.0.1:4320/media/local/1.flac".into(),
            track_meta: Some(crate::upnp::TransportTrackMeta {
                title: "Track 1".into(),
                artist: "Artist".into(),
                album: String::new(),
                artwork_url: String::new(),
            }),
            position: std::time::Duration::from_secs(5),
            duration: std::time::Duration::from_secs(120),
            has_position: true,
            queue_index: 0,
            has_queue_index: true,
            ..Default::default()
        }),
    });
    mgr2.register_renderer(mock.clone());
    mgr2.test_poll_zone("upnp:restore1").await;
    let snap = mgr2.zone_snapshot("upnp:restore1").unwrap();
    // The queued track must be adopted, not surfaced as an external track (empty id/item_id).
    assert_eq!(snap.current_track.unwrap().id, "local:1");
    assert!(!snap.current_item_id.is_empty());
    assert!(mgr2.external_artwork_url("upnp:restore1").is_none());
    mgr2.close();
}

fn gena_event(renderer_id: &str) -> crate::upnp::DeviceEvent {
    crate::upnp::DeviceEvent {
        renderer_id: renderer_id.into(),
        service: "AVTransport".into(),
        ..Default::default()
    }
}

async fn setup_external_zone(mgr: &Arc<Manager>, id: &str) -> Arc<MockPollNative> {
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: id.into(),
            kind: "upnp".into(),
            name: "Gena Wiim".into(),
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            track_uri: "http://192.168.68.10:8080/media/qobuz/1.flac".into(),
            track_meta: Some(crate::upnp::TransportTrackMeta {
                title: "First".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                artwork_url: String::new(),
            }),
            position: std::time::Duration::from_secs(71),
            duration: std::time::Duration::from_secs(251),
            has_position: true,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());
    mgr.test_poll_zone(id).await;
    mock
}

#[tokio::test]
async fn gena_track_change_without_duration_does_not_inherit_previous_length() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let _mock = setup_external_zone(&mgr, "upnp:gena1").await;
    assert_eq!(mgr.zone_snapshot("upnp:gena1").unwrap().duration_sec, 251);

    // Track change carrying metadata but NO duration must report unknown, not 251.
    let mut ev = gena_event("upnp:gena1");
    ev.has_state = true;
    ev.state = "PLAYING".into();
    ev.has_position = true;
    ev.position = std::time::Duration::ZERO;
    ev.track_meta = Some(crate::upnp::TransportTrackMeta {
        title: "Second".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        artwork_url: String::new(),
    });
    mgr.apply_device_event(ev);
    let snap = mgr.zone_snapshot("upnp:gena1").unwrap();
    assert_eq!(snap.current_track.unwrap().title, "Second");
    assert_eq!(snap.duration_sec, 0);

    // A later event that does carry a duration fills it in.
    let mut ev2 = gena_event("upnp:gena1");
    ev2.has_duration = true;
    ev2.duration = std::time::Duration::from_secs(300);
    ev2.track_meta = Some(crate::upnp::TransportTrackMeta {
        title: "Second".into(),
        artist: "Artist".into(),
        album: "Album".into(),
        artwork_url: String::new(),
    });
    mgr.apply_device_event(ev2);
    assert_eq!(mgr.zone_snapshot("upnp:gena1").unwrap().duration_sec, 300);
    mgr.close();
}

#[tokio::test]
async fn gena_volume_and_mute_events_update_zone() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let _mock = setup_external_zone(&mgr, "upnp:gena2").await;
    let mut ev = gena_event("upnp:gena2");
    ev.has_volume = true;
    ev.volume = 30;
    ev.has_mute = true;
    ev.muted = true;
    mgr.apply_device_event(ev);
    let snap = mgr.zone_snapshot("upnp:gena2").unwrap();
    assert_eq!(snap.volume, 30);
    assert!(snap.muted);
    mgr.close();
}

#[tokio::test]
async fn gena_stop_clears_external_track() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let _mock = setup_external_zone(&mgr, "upnp:gena3").await;
    assert!(
        mgr.zone_snapshot("upnp:gena3")
            .unwrap()
            .current_track
            .is_some()
    );
    let mut ev = gena_event("upnp:gena3");
    ev.has_state = true;
    ev.state = "STOPPED".into();
    mgr.apply_device_event(ev);
    let snap = mgr.zone_snapshot("upnp:gena3").unwrap();
    assert_eq!(snap.state, PlaybackState::Stopped);
    assert!(snap.current_track.is_none());
    mgr.close();
}

#[tokio::test]
async fn external_playback_surfaces_renderer_metadata_and_proxies_lan_https_art() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:wiim".into(),
            kind: "upnp".into(),
            name: "Office Wiim".into(),
            host: "192.168.68.58".into(),
            has_volume: true,
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            track_uri: "http://192.168.68.10:8080/media/qobuz/999.flac".into(),
            track_meta: Some(crate::upnp::TransportTrackMeta {
                title: "Clash".into(),
                artist: "Dave".into(),
                album: "We're All Alone In This Together".into(),
                artwork_url: "https://192.168.68.58/data/lmp_cover.jpeg".into(),
            }),
            position: std::time::Duration::from_secs(71),
            duration: std::time::Duration::from_secs(251),
            has_position: true,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());

    // Zone has a persisted queue item, but Tacet never loaded it; renderer is already playing.
    mgr.test_poll_zone("upnp:wiim").await;
    let snap = mgr.zone_snapshot("upnp:wiim").unwrap();
    assert_eq!(snap.state, PlaybackState::Playing);
    let cur = snap.current_track.expect("external track surfaced");
    assert_eq!(cur.title, "Clash");
    assert_eq!(cur.artist, "Dave");
    assert_eq!(cur.album, "We're All Alone In This Together");
    assert!(
        cur.artwork_url
            .starts_with("/api/v2/zones/upnp%3Awiim/external-art?v="),
        "LAN HTTPS art should be proxied: {}",
        cur.artwork_url
    );
    assert_eq!(
        mgr.external_artwork_url("upnp:wiim").as_deref(),
        Some("https://192.168.68.58/data/lmp_cover.jpeg")
    );

    // Renderer rewriting its cached cover filename for the same track must not thrash
    // display artworkUrl, while refreshing the upstream LAN URL in case the old file rotated.
    let prev_art = cur.artwork_url.clone();
    let prev_rev = snap.revision;
    {
        let mut st = mock.status.lock().unwrap();
        st.track_meta.as_mut().unwrap().artwork_url =
            "https://192.168.68.58/data/lmp_cover_2.jpeg".into();
    }
    mgr.test_poll_zone("upnp:wiim").await;
    let snap_same = mgr.zone_snapshot("upnp:wiim").unwrap();
    assert_eq!(snap_same.current_track.unwrap().artwork_url, prev_art);
    assert_eq!(snap_same.revision, prev_rev);
    assert_eq!(
        mgr.external_artwork_url("upnp:wiim").as_deref(),
        Some("https://192.168.68.58/data/lmp_cover_2.jpeg")
    );

    // Case/whitespace jitter in reported metadata for the same track must not rebuild it
    // (which would churn revision/SSE on every poll).
    let prev_rev_jitter = snap_same.revision;
    {
        let mut st = mock.status.lock().unwrap();
        let meta = st.track_meta.as_mut().unwrap();
        meta.title = "  CLASH ".into();
        meta.artist = "dave".into();
    }
    mgr.test_poll_zone("upnp:wiim").await;
    let snap_jitter = mgr.zone_snapshot("upnp:wiim").unwrap();
    assert_eq!(snap_jitter.revision, prev_rev_jitter);
    assert_eq!(snap_jitter.current_track.unwrap().title, "Clash");

    // Pausing then resuming an external track works even with an empty Tacet queue,
    // and stop() clears external_track immediately.
    mgr.pause("upnp:wiim").await.unwrap();
    mgr.play("upnp:wiim").await.unwrap();
    assert_eq!(
        mgr.zone_snapshot("upnp:wiim").unwrap().state,
        PlaybackState::Playing
    );
    mgr.stop("upnp:wiim").await.unwrap();
    let snap2 = mgr.zone_snapshot("upnp:wiim").unwrap();
    assert_eq!(snap2.state, PlaybackState::Stopped);
    assert!(snap2.current_track.is_none());
    assert!(mgr.external_artwork_url("upnp:wiim").is_none());

    mgr.close();
}

#[tokio::test]
async fn native_queue_auto_advance_and_external_empty_uri_takeover() {
    let mk = |id: &str, title: &str| crate::library::Track {
        id: id.into(),
        source: "local".into(),
        title: title.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_sec: 180,
        mime: "audio/flac".into(),
        available: true,
        ..Default::default()
    };
    let t0 = mk("local:t0", "Track Zero");
    let t1 = mk("local:t1", "Track One");
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:native".into(),
            kind: "upnp".into(),
            name: "Office Wiim".into(),
            host: "192.168.68.58".into(),
            has_volume: true,
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            has_queue_index: true,
            queue_index: 0,
            track_uri: "http://192.168.68.10:4320/media/local/t0.flac".into(),
            track_meta: Some(crate::upnp::TransportTrackMeta {
                title: "Track Zero".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                artwork_url: String::new(),
            }),
            position: std::time::Duration::from_secs(5),
            duration: std::time::Duration::from_secs(180),
            has_position: true,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());
    mgr.set_queue("upnp:native", vec![t0, t1], 0, true)
        .await
        .unwrap();

    // Simulate >3s elapsed since load/command, then device natively advances to Track One.
    {
        let z = mgr.get_zone("upnp:native").unwrap();
        let mut zi = z.inner.lock().unwrap();
        let old = std::time::Instant::now() - std::time::Duration::from_secs(10);
        zi.loaded_at = old;
        zi.last_command_at = old;
    }
    {
        let mut st = mock.status.lock().unwrap();
        st.queue_index = 1;
        st.track_uri = "https://streaming-qobuz.cdn/track1.flac".into();
        st.track_meta = Some(crate::upnp::TransportTrackMeta {
            title: "Track One".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            artwork_url: String::new(),
        });
        st.position = std::time::Duration::from_secs(2);
    }
    mgr.test_poll_zone("upnp:native").await;
    let snap = mgr.zone_snapshot("upnp:native").unwrap();
    assert_eq!(snap.current_index, 1, "must advance to Track One");
    assert_eq!(
        snap.current_track.as_ref().map(|t| t.id.as_str()),
        Some("local:t1"),
        "native auto-advance must keep Tacet's Track, not downgrade to external_track"
    );

    // Now an external source (e.g. Spotify Connect / AirPlay) takes over with empty TrackURI
    // and reports queue_index = 0: must surface external_track WITHOUT mutating current_index.
    {
        let mut st = mock.status.lock().unwrap();
        st.queue_index = 0;
        st.track_uri.clear();
        st.track_meta = Some(crate::upnp::TransportTrackMeta {
            title: "Spotify Song".into(),
            artist: "Other Artist".into(),
            album: "Other Album".into(),
            artwork_url: "https://192.168.68.99/evil.jpg".into(),
        });
        st.position = std::time::Duration::from_secs(12);
    }
    mgr.test_poll_zone("upnp:native").await;
    let snap_ext = mgr.zone_snapshot("upnp:native").unwrap();
    assert_eq!(
        snap_ext.current_index, 1,
        "external playback must NOT overwrite Tacet's current_index"
    );
    let ext = snap_ext.current_track.expect("external track surfaced");
    assert_eq!(ext.id, "");
    assert_eq!(ext.title, "Spotify Song");
    assert!(
        mgr.external_artwork_url("upnp:native").is_none(),
        "LAN HTTPS artwork from a different IP than the renderer must not be proxied"
    );

    mgr.close();
}

#[tokio::test]
async fn stale_poll_position_after_seek_is_ignored_while_settling() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:seek".into(),
            kind: "upnp".into(),
            name: "Seek Test".into(),
            has_volume: true,
            supports_seek: true,
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            position: std::time::Duration::from_secs(10),
            duration: std::time::Duration::from_secs(240),
            has_position: true,
            ..Default::default()
        }),
    });
    mgr.register_renderer(mock.clone());
    mgr.seek("upnp:seek", 120).await.unwrap();

    // In-flight poll returns the stale pre-seek position (10s) right after seek(120): ignored.
    mgr.test_poll_zone("upnp:seek").await;
    assert_eq!(mgr.zone_snapshot("upnp:seek").unwrap().position_sec, 120);

    // Once the renderer catches up near the seek target (121s), accept immediately.
    {
        let mut st = mock.status.lock().unwrap();
        st.position = std::time::Duration::from_secs(121);
    }
    mgr.test_poll_zone("upnp:seek").await;
    assert_eq!(mgr.zone_snapshot("upnp:seek").unwrap().position_sec, 121);

    mgr.close();
}

#[expect(clippy::too_many_lines)]
#[tokio::test]
async fn start_radio_queue_trims_native_tail_with_inclusive_end_without_restarting() {
    struct StrictRangeNative {
        info: crate::upnp::RendererInfo,
        replace_calls: std::sync::atomic::AtomicUsize,
        removed_ranges: std::sync::Mutex<Vec<(usize, usize)>>,
        queue_len: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl crate::upnp::Controller for StrictRangeNative {
        fn info(&self) -> crate::upnp::RendererInfo {
            self.info.clone()
        }
        fn local_ip(&self) -> String {
            "127.0.0.1".into()
        }
        fn as_queue_controller(&self) -> Option<&dyn crate::upnp::QueueController> {
            Some(self)
        }
        async fn set_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_next_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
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
        async fn seek(&self, _pos: std::time::Duration) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn status(&self) -> crate::upnp::Result<crate::upnp::TransportStatus> {
            Ok(crate::upnp::TransportStatus {
                state: "PLAYING".into(),
                ..Default::default()
            })
        }
        async fn set_volume(&self, _v: i32) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_mute(&self, _m: bool) -> crate::upnp::Result<()> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl crate::upnp::QueueController for StrictRangeNative {
        async fn replace_queue(
            &self,
            items: &[crate::upnp::MediaItem],
            _start_index: usize,
        ) -> crate::upnp::Result<()> {
            self.replace_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.queue_len
                .store(items.len(), std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn append_queue(&self, items: &[crate::upnp::MediaItem]) -> crate::upnp::Result<()> {
            self.queue_len
                .fetch_add(items.len(), std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn remove_queue_range(&self, start: usize, end: usize) -> crate::upnp::Result<()> {
            let len = self.queue_len.load(std::sync::atomic::Ordering::SeqCst);
            if end >= len {
                return Err(crate::upnp::UpnpError::SoapFault {
                    code: 701,
                    desc: format!("end {end} out of bounds for len {len}"),
                });
            }
            self.removed_ranges.lock().unwrap().push((start, end));
            self.queue_len
                .store(start, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
        async fn move_queue_item(&self, _from: usize, _to: usize) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn play_index(&self, _index: usize) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn next(&self) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn previous(&self) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_loop_mode(&self, _r: &str, _s: bool) -> crate::upnp::Result<()> {
            Ok(())
        }
    }

    let mk = |id: &str, title: &str| crate::library::Track {
        id: id.into(),
        source: "local".into(),
        title: title.into(),
        artist: "Artist".into(),
        album: "Album".into(),
        duration_sec: 180,
        mime: "audio/flac".into(),
        available: true,
        ..Default::default()
    };
    let tracks = [
        mk("local:1", "Seed Song"),
        mk("local:2", "Old Upcoming"),
        mk("local:3", "Radio Followup"),
    ];
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mock = Arc::new(StrictRangeNative {
        info: crate::upnp::RendererInfo {
            id: "upnp:lp".into(),
            kind: "upnp".into(),
            name: "Office Wiim".into(),
            has_volume: true,
            ..Default::default()
        },
        replace_calls: std::sync::atomic::AtomicUsize::new(0),
        removed_ranges: std::sync::Mutex::new(Vec::new()),
        queue_len: std::sync::atomic::AtomicUsize::new(0),
    });
    mgr.register_renderer(mock.clone());

    // Start playing a 2-track album queue on track 0 ("local:1").
    mgr.set_queue(
        "upnp:lp",
        vec![tracks[0].clone(), tracks[1].clone()],
        0,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        mock.replace_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // Starting radio seeded on the currently playing track must trim index 1..=1 (inclusive)
    // and append the radio tail WITHOUT calling replace_queue again.
    let snap = mgr
        .start_radio_queue(
            "upnp:lp",
            Some("local:1"),
            vec![tracks[0].clone(), tracks[2].clone()],
            crate::library::PlayContext::Radio,
        )
        .await
        .unwrap();
    assert_eq!(
        mock.replace_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "must keep current track playing instead of calling replace_queue"
    );
    assert_eq!(*mock.removed_ranges.lock().unwrap(), vec![(1, 1)]);
    assert_eq!(snap.queue.len(), 2);
    assert_eq!(snap.queue[0].track.id, "local:1");
    assert_eq!(snap.queue[1].track.id, "local:3");

    mgr.close();
}

/// Recorder controller for transfer tests: tracks seek/stop/play/pause commands and
/// native queue loads; `fail_set_uri` simulates a target device that cannot start.
struct ProbeCtrl {
    info: crate::upnp::RendererInfo,
    native: bool,
    fails_load: std::sync::atomic::AtomicBool,
    fails_pause: std::sync::atomic::AtomicBool,
    fails_stop: std::sync::atomic::AtomicBool,
    seeks: std::sync::Mutex<Vec<std::time::Duration>>,
    stops: std::sync::atomic::AtomicUsize,
    pauses: std::sync::atomic::AtomicUsize,
    replaced: std::sync::Mutex<Vec<(usize, usize)>>,
    /// Optional hook awaited when the device queue is replaced — lets a test
    /// interleave source-zone mutations into the middle of a transfer.
    on_replace_queue: std::sync::Mutex<Option<ReplaceQueueHook>>,
}

type ReplaceQueueHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

impl ProbeCtrl {
    fn probe(id: &str, native: bool) -> Arc<Self> {
        Arc::new(Self {
            info: crate::upnp::RendererInfo {
                id: id.into(),
                kind: "upnp".into(),
                name: id.into(),
                supports_seek: true,
                ..Default::default()
            },
            native,
            fails_load: std::sync::atomic::AtomicBool::new(false),
            fails_pause: std::sync::atomic::AtomicBool::new(false),
            fails_stop: std::sync::atomic::AtomicBool::new(false),
            seeks: std::sync::Mutex::new(Vec::new()),
            stops: std::sync::atomic::AtomicUsize::new(0),
            pauses: std::sync::atomic::AtomicUsize::new(0),
            replaced: std::sync::Mutex::new(Vec::new()),
            on_replace_queue: std::sync::Mutex::new(None),
        })
    }

    /// Build a probe with a fully custom info (for dedup/registration tests that
    /// depend on location/host/UDN matching rather than controller behaviour).
    fn with_info(info: crate::upnp::RendererInfo) -> Arc<Self> {
        Arc::new(Self {
            info,
            native: false,
            fails_load: std::sync::atomic::AtomicBool::new(false),
            fails_pause: std::sync::atomic::AtomicBool::new(false),
            fails_stop: std::sync::atomic::AtomicBool::new(false),
            seeks: std::sync::Mutex::new(Vec::new()),
            stops: std::sync::atomic::AtomicUsize::new(0),
            pauses: std::sync::atomic::AtomicUsize::new(0),
            replaced: std::sync::Mutex::new(Vec::new()),
            on_replace_queue: std::sync::Mutex::new(None),
        })
    }
}

#[async_trait::async_trait]
impl crate::upnp::Controller for ProbeCtrl {
    fn info(&self) -> crate::upnp::RendererInfo {
        self.info.clone()
    }
    fn local_ip(&self) -> String {
        "127.0.0.1".into()
    }
    async fn set_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
        if self.fails_load.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::upnp::UpnpError::Other("device unreachable".into()));
        }
        Ok(())
    }
    async fn set_next_uri(&self, _item: &crate::upnp::MediaItem) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn play(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn pause(&self) -> crate::upnp::Result<()> {
        self.pauses
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fails_pause.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::upnp::UpnpError::Other("pause rejected".into()));
        }
        Ok(())
    }
    async fn stop(&self) -> crate::upnp::Result<()> {
        self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fails_stop.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::upnp::UpnpError::Other("stop rejected".into()));
        }
        Ok(())
    }
    async fn seek(&self, pos: std::time::Duration) -> crate::upnp::Result<()> {
        self.seeks.lock().unwrap().push(pos);
        Ok(())
    }
    async fn status(&self) -> crate::upnp::Result<crate::upnp::TransportStatus> {
        Ok(crate::upnp::TransportStatus::default())
    }
    async fn set_volume(&self, _v: i32) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_mute(&self, _m: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
    fn as_queue_controller(&self) -> Option<&dyn crate::upnp::QueueController> {
        self.native
            .then_some(self as &dyn crate::upnp::QueueController)
    }
}

#[async_trait::async_trait]
impl crate::upnp::QueueController for ProbeCtrl {
    async fn replace_queue(
        &self,
        items: &[crate::upnp::MediaItem],
        start_index: usize,
    ) -> crate::upnp::Result<()> {
        if self.fails_load.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::upnp::UpnpError::Other("device unreachable".into()));
        }
        // Clone the hook so the mutex guard is not held across the await.
        let hook = self.on_replace_queue.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook().await;
        }
        self.replaced
            .lock()
            .unwrap()
            .push((items.len(), start_index));
        Ok(())
    }
    async fn append_queue(&self, _items: &[crate::upnp::MediaItem]) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn remove_queue_range(&self, _s: usize, _e: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn move_queue_item(&self, _from: usize, _to: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn play_index(&self, _index: usize) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn next(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn previous(&self) -> crate::upnp::Result<()> {
        Ok(())
    }
    async fn set_loop_mode(&self, _repeat: &str, _shuffle: bool) -> crate::upnp::Result<()> {
        Ok(())
    }
}

fn test_station() -> Track {
    Track {
        id: "radio:test-fm".into(),
        source: crate::library::SOURCE_RADIO.into(),
        title: "Test FM".into(),
        mime: "audio/mpeg".into(),
        external_id: "test-fm".into(),
        available: true,
        ..Default::default()
    }
}

async fn wait_for_radio_recent(cat: &Catalog, expected: &[&str]) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if cat.radio_library(&Default::default(), None).unwrap().recent == expected {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("radio start should be recorded");
}

#[tokio::test]
async fn radio_recent_requires_renderer_confirmation_and_ignores_duplicate_reports() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    let zone = "upnp:test";
    mgr.register_renderer(ProbeCtrl::probe(zone, false));
    mgr.set_queue(zone, vec![test_station()], 0, true)
        .await
        .unwrap();
    let uri = mgr
        .get_zone(zone)
        .unwrap()
        .inner
        .lock()
        .unwrap()
        .current_uri
        .clone();
    let report = |state: &str, uri: &str| {
        mgr.apply_device_event(crate::upnp::DeviceEvent {
            renderer_id: zone.into(),
            state: state.into(),
            has_state: true,
            has_track_uri: true,
            track_uri: uri.into(),
            ..Default::default()
        })
    };
    report("BUFFERING", &uri);
    report("PLAYING", "http://somewhere.example/other");
    assert!(
        cat.radio_library(&Default::default(), None)
            .unwrap()
            .recent
            .is_empty()
    );
    report("PLAYING", &uri);
    wait_for_radio_recent(&cat, &["test-fm"]).await;
    cat.record_radio_start("other", None, chrono::Utc::now().timestamp_micros(), None)
        .unwrap();
    report("PLAYING", &uri);
    report("PAUSED", &uri);
    report("PLAYING", &uri);
    assert_eq!(
        cat.radio_library(&Default::default(), None).unwrap().recent,
        ["other", "test-fm"]
    );
    report("STOPPED", &uri);
    report("PLAYING", &uri);
    wait_for_radio_recent(&cat, &["test-fm", "other"]).await;
    assert_eq!(cat.play_history(10, 0, None, None).unwrap().1, 0);
    mgr.close();
}

#[tokio::test]
async fn radio_stream_trace_follows_the_queue_entry_and_zone() {
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    let src = "upnp:first";
    let dst = "upnp:second";
    for id in [src, dst] {
        mgr.register_renderer(ProbeCtrl::probe(id, false));
    }
    let mut events = mgr.subscribe();
    let tune = mgr
        .set_queue(src, vec![test_station()], 0, true)
        .await
        .unwrap();
    let json = serde_json::to_value(&tune).unwrap();
    let trace = json["radioStreamTrace"].as_str().expect("trace for radio");
    let uri = |zone: &str| {
        mgr.get_zone(zone)
            .unwrap()
            .inner
            .lock()
            .unwrap()
            .current_uri
            .clone()
    };
    assert!(uri(src).ends_with(&format!("&trace={trace}")));
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|ev| ev.event_type == "zone.playback" && ev.data["radioStreamTrace"] == trace)
    );

    let (transferred, _, _) = mgr.transfer(src, dst).await.unwrap();
    let json = serde_json::to_value(transferred).unwrap();
    let destination = json["radioStreamTrace"].as_str().unwrap();
    assert_ne!(destination, trace);
    assert!(uri(dst).ends_with(&format!("&trace={destination}")));
    let tuned_again = mgr
        .set_queue(src, vec![test_station()], 0, true)
        .await
        .unwrap();
    let json = serde_json::to_value(tuned_again).unwrap();
    assert_ne!(json["radioStreamTrace"].as_str().unwrap(), trace);
    let song = mgr
        .set_queue(src, vec![test_track(1)], 0, true)
        .await
        .unwrap();
    assert!(
        serde_json::to_value(song)
            .unwrap()
            .get("radioStreamTrace")
            .is_none()
    );
    mgr.close();
}

#[tokio::test]
async fn failed_station_load_is_not_reported_as_playing() {
    use std::sync::atomic::Ordering;

    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    let ctrl = ProbeCtrl::probe("upnp:output", false);
    mgr.register_renderer(ctrl.clone());
    mgr.set_queue("upnp:output", vec![test_track(1)], 0, true)
        .await
        .unwrap();
    ctrl.fails_load.store(true, Ordering::SeqCst);
    assert!(
        mgr.set_queue("upnp:output", vec![test_station()], 0, true)
            .await
            .is_err()
    );
    assert_eq!(
        mgr.zone_snapshot("upnp:output").unwrap().state,
        PlaybackState::Stopped
    );
    ctrl.fails_load.store(false, Ordering::SeqCst);
    assert!(
        mgr.set_queue("upnp:output", vec![test_station()], 0, true)
            .await
            .is_ok()
    );
    mgr.close();
}

#[tokio::test]
async fn live_station_transfer_never_seeks_and_persistence_keeps_song_index() {
    use std::time::Duration;

    let catalog = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&catalog), None, 4320, StreamMode::Relay);
    let src = ProbeCtrl::probe("upnp:source", true);
    let dst = ProbeCtrl::probe("upnp:target", true);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    mgr.set_queue(
        "upnp:source",
        vec![test_track(1), test_station(), test_track(2)],
        1,
        true,
    )
    .await
    .unwrap();
    mgr.apply_device_event(crate::upnp::DeviceEvent {
        renderer_id: "upnp:source".into(),
        has_position: true,
        position: Duration::from_secs(45),
        has_duration: true,
        duration: Duration::from_secs(600),
        ..Default::default()
    });
    let snap = mgr.zone_snapshot("upnp:source").unwrap();
    assert_eq!(snap.position_sec, 45);
    assert_eq!(snap.duration_sec, 0);
    assert!(!snap.renderer.supports_seek);
    assert!(matches!(
        mgr.seek("upnp:source", 10).await,
        Err(QueueError::CapabilityUnsupported(_))
    ));
    assert!(src.seeks.lock().unwrap().is_empty());

    let (snap, stopped, moved_on) = mgr.transfer("upnp:source", "upnp:target").await.unwrap();
    assert!(stopped && !moved_on);
    assert_eq!(snap.position_sec, 0);
    assert_eq!(snap.duration_sec, 0);
    assert_eq!(snap.current_track.unwrap().id, "radio:test-fm");
    assert!(dst.seeks.lock().unwrap().is_empty());
    let changed = mgr
        .set_audio_quality("upnp:target", AudioQuality::Opus96)
        .await
        .unwrap();
    assert_eq!(changed.audio_quality, AudioQuality::Opus96);
    assert_eq!(changed.active_quality, Some(AudioQuality::Original));
    assert_eq!(
        *dst.replaced.lock().unwrap(),
        vec![(3, 1)],
        "changing the song preset must not restart radio"
    );
    mgr.close();

    let raw = catalog
        .get_pref(crate::library::PREF_ZONE_QUEUES)
        .unwrap()
        .unwrap();
    assert!(!raw.contains("radio:test-fm"));
    assert!(!raw.contains("live.mp3"));
    let restored = Manager::new(catalog, None, 4320, StreamMode::Relay);
    restored.load_persisted_zones();
    restored.register_renderer(ProbeCtrl::probe("upnp:target", true));
    let snap = restored.zone_snapshot("upnp:target").unwrap();
    assert_eq!(snap.queue.len(), 2);
    assert_eq!(snap.current_index, 1);
    assert_eq!(snap.current_track.unwrap().id, "local:2");
    restored.close();
}

#[tokio::test]
async fn live_transfer_rejects_destination_without_the_bound_mime() {
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    let src = ProbeCtrl::probe("upnp:source", false);
    let zone = "cast:ogg-only";
    mgr.register_renderer(src);
    mgr.register_renderer(Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: zone.into(),
            kind: "cast".into(),
            sink_protocols: vec!["http-get:*:application/ogg:*".into()],
            ..Default::default()
        },
        status: Default::default(),
    }));
    mgr.set_queue("upnp:source", vec![test_station()], 0, true)
        .await
        .unwrap();
    assert!(matches!(
        mgr.transfer("upnp:source", zone).await,
        Err(QueueError::CapabilityUnsupported(_))
    ));
    assert_eq!(
        mgr.zone_snapshot("upnp:source").unwrap().state,
        PlaybackState::Playing
    );
    assert!(mgr.zone_snapshot(zone).unwrap().queue.is_empty());
    mgr.close();
}

#[tokio::test]
async fn native_cast_keeps_radio_queue_ownership_with_server_url_and_no_metadata() {
    use std::time::{Duration, Instant};

    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Direct,
    );
    mgr.set_public_url("http://192.168.1.8:4320/");
    let zone_id = "cast:radio";
    let ctrl = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: zone_id.into(),
            kind: "cast".into(),
            supports_seek: true,
            ..Default::default()
        },
        status: std::sync::Mutex::new(crate::upnp::TransportStatus {
            state: "PLAYING".into(),
            has_queue_index: true,
            queue_index: 1,
            ..Default::default()
        }),
    });
    mgr.register_renderer(ctrl.clone());
    mgr.set_audio_quality(zone_id, AudioQuality::Opus96)
        .await
        .unwrap();
    let loaded = mgr
        .set_queue(zone_id, vec![test_track(1), test_station()], 0, true)
        .await
        .unwrap();
    let z = mgr.get_zone(zone_id).unwrap();
    let url = z.inner.lock().unwrap().native_media[&loaded.queue[1].item_id]
        .0
        .clone();
    ctrl.status.lock().unwrap().track_uri.clone_from(&url);
    {
        let mut zi = z.inner.lock().unwrap();
        zi.loaded_at = Instant::now() - Duration::from_secs(10);
        zi.last_command_at = zi.loaded_at;
    }
    // Cast can report only the new queue index and the content ID, without a title.
    mgr.test_poll_zone(zone_id).await;
    wait_for_radio_recent(&mgr.catalog, &["test-fm"]).await;
    let snap = mgr.zone_snapshot(zone_id).unwrap();
    assert_eq!(snap.current_index, 1);
    assert_eq!(
        url,
        format!(
            "http://192.168.1.8:4320/media/radio/test-fm?mime=audio%2Fmpeg&trace={}",
            snap.radio_stream_trace.unwrap()
        )
    );
    assert_eq!(snap.current_track.unwrap().id, "radio:test-fm");
    assert_eq!(snap.active_quality, Some(AudioQuality::Original));
    assert!(!snap.renderer.supports_seek);

    mgr.play_index(zone_id, 0).await.unwrap();
    mgr.play_index(zone_id, 1).await.unwrap();
    assert_eq!(z.inner.lock().unwrap().current_uri, url);
    mgr.close();
}

#[tokio::test]
async fn native_radio_keeps_loaded_quality_when_paused_or_auto_advancing_after_preset_change() {
    use std::time::{Duration, Instant};

    if !crate::media::radio_transcode_available("ogg") {
        return;
    }
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    mgr.set_public_url("http://192.168.1.8:4320/");
    let zone_id = "cast:encoded-radio";
    let ctrl = Arc::new(MockPollNative {
        info: crate::upnp::RendererInfo {
            id: zone_id.into(),
            kind: "cast".into(),
            ..Default::default()
        },
        status: Default::default(),
    });
    mgr.register_renderer(ctrl.clone());
    mgr.set_audio_quality(zone_id, AudioQuality::Opus96)
        .await
        .unwrap();
    let first = Track {
        radio_bitrate_kbps: Some(160),
        ..test_station()
    };
    let second = Track {
        id: "radio:next-fm".into(),
        external_id: "next-fm".into(),
        ..first.clone()
    };
    let loaded = mgr
        .set_queue(zone_id, vec![first, second], 0, true)
        .await
        .unwrap();
    assert_eq!(loaded.active_quality, Some(AudioQuality::Opus96));
    let z = mgr.get_zone(zone_id).unwrap();
    let first_url = z.inner.lock().unwrap().current_uri.clone();
    assert!(first_url.ends_with(&format!(
        "test-fm?mime=audio%2Fmpeg&q=opus_96&c=ogg&trace={}",
        loaded.radio_stream_trace.unwrap()
    )));

    mgr.pause(zone_id).await.unwrap();
    let changed = mgr
        .set_audio_quality(zone_id, AudioQuality::Original)
        .await
        .unwrap();
    assert_eq!(changed.state, PlaybackState::Paused);
    assert_eq!(changed.active_quality, Some(AudioQuality::Opus96));
    assert_eq!(z.inner.lock().unwrap().current_uri, first_url);
    let resumed = mgr.play(zone_id).await.unwrap();
    assert_eq!(resumed.active_quality, Some(AudioQuality::Opus96));
    assert_eq!(z.inner.lock().unwrap().current_uri, first_url);

    let loaded_url = z.inner.lock().unwrap().native_media[&loaded.queue[1].item_id]
        .0
        .clone();
    *ctrl.status.lock().unwrap() = crate::upnp::TransportStatus {
        state: "PLAYING".into(),
        has_queue_index: true,
        queue_index: 1,
        track_uri: loaded_url.clone(),
        ..Default::default()
    };
    {
        let mut zi = z.inner.lock().unwrap();
        zi.loaded_at = Instant::now() - Duration::from_secs(10);
        zi.last_command_at = zi.loaded_at;
    }
    mgr.test_poll_zone(zone_id).await;
    let advanced = mgr.zone_snapshot(zone_id).unwrap();
    assert_eq!(advanced.current_index, 1);
    let trace = advanced.radio_stream_trace.unwrap();
    assert_eq!(
        loaded_url,
        format!(
            "http://192.168.1.8:4320/media/radio/next-fm?mime=audio%2Fmpeg&q=opus_96&c=ogg&trace={trace}"
        )
    );
    assert_eq!(advanced.active_quality, Some(AudioQuality::Opus96));
    assert_eq!(z.inner.lock().unwrap().current_uri, loaded_url);

    let reloaded = mgr.play_index(zone_id, 1).await.unwrap();
    assert_eq!(reloaded.active_quality, Some(AudioQuality::Original));
    assert!(
        z.inner
            .lock()
            .unwrap()
            .current_uri
            .ends_with(&format!("next-fm?mime=audio%2Fmpeg&trace={trace}"))
    );
    mgr.close();
}

#[tokio::test]
async fn paused_radio_transfers_to_transcode_only_target_using_target_preset() {
    if !crate::media::radio_transcode_available("adts") {
        return;
    }
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    let target = "upnp:aac-only";
    mgr.register_renderer(ProbeCtrl::probe("upnp:original", false));
    let ctrl = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: target.into(),
        kind: "upnp".into(),
        sink_protocols: vec!["http-get:*:audio/aac:*".into()],
        ..Default::default()
    });
    mgr.register_renderer(ctrl.clone());
    mgr.set_audio_quality(target, AudioQuality::Opus96)
        .await
        .unwrap();
    let station = Track {
        radio_bitrate_kbps: Some(160),
        ..test_station()
    };
    let renderer: Arc<dyn crate::upnp::Controller> = ctrl.clone();
    let (media, quality) = mgr
        .build_media_item(&station, &renderer, AudioQuality::Opus96)
        .await
        .unwrap();
    assert_eq!(quality, AudioQuality::Opus96);
    assert_eq!(media.mime, "audio/aac");
    assert_eq!(media.sample_rate, 0);
    assert!(media.live && media.transcoded && !media.seekable);
    assert!(
        media
            .url
            .ends_with("test-fm?mime=audio%2Fmpeg&q=opus_96&c=adts")
    );

    mgr.set_queue("upnp:original", vec![station], 0, true)
        .await
        .unwrap();
    mgr.pause("upnp:original").await.unwrap();
    let (snapshot, stopped, moved_on) = mgr.transfer("upnp:original", target).await.unwrap();
    assert!(stopped && !moved_on);
    assert_eq!(snapshot.state, PlaybackState::Paused);
    assert_eq!(snapshot.active_quality, Some(AudioQuality::Opus96));
    assert_eq!(snapshot.current_track.unwrap().mime, "audio/mpeg");
    assert!(ctrl.seeks.lock().unwrap().is_empty());
    mgr.close();
}

#[tokio::test]
async fn live_station_loads_bound_mime_from_relay_without_transcoding() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Relay);
    let mgr_reg = Arc::clone(&mgr);
    let reg = Registry::new(
        Some(Arc::new(move |ctrl| mgr_reg.register_renderer(ctrl))),
        None,
        None,
    );
    let r = reg
        .register(
            RegisterRequest {
                player_id: "radio".into(),
                name: "Test Player".into(),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    let player = reg.get(&r.zone_id, &r.token).unwrap();
    let mut stream = player.attach_stream();
    let ack = tokio::spawn(async move {
        let mut media_url = None;
        while let Some(cmd) = stream.commands.recv().await {
            if let Some(media) = cmd.media {
                media_url = Some(media.url);
                assert_eq!(media.title, "Test FM");
                assert_eq!(media.mime, "audio/mpeg");
                assert_eq!(media.duration_sec, 0);
                assert_eq!(media.sample_rate, 0);
                assert_eq!(media.bit_depth, 0);
                assert!(!media.seekable);
                assert!(!media.transcoded);
            }
            player.report_state(StateReport {
                stream_id: stream.id,
                cmd_id: cmd.id,
                ok: Some(true),
                state: "PLAYING".into(),
                ..Default::default()
            });
            if cmd.cmd_type == "play" {
                break;
            }
        }
        media_url.expect("player did not receive a media load")
    });
    mgr.set_audio_quality(&r.zone_id, AudioQuality::Opus96)
        .await
        .unwrap();
    let station = Track {
        mime: "Audio/MP3; charset=UTF-8".into(),
        ..test_station()
    };
    let snap = mgr
        .set_queue(&r.zone_id, vec![station], 0, true)
        .await
        .unwrap();
    assert_eq!(
        ack.await.unwrap(),
        format!(
            "/media/radio/test-fm?mime=audio%2Fmpeg&trace={}",
            snap.radio_stream_trace.unwrap()
        )
    );
    assert_eq!(snap.active_quality, Some(AudioQuality::Original));
    mgr.close();
}

#[tokio::test]
async fn transfer_moving_playback_copies_queue_and_position_then_stops_source() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:phone", true);
    let dst = ProbeCtrl::probe("upnp:kitchen", true);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    mgr.set_queue(
        "upnp:phone",
        vec![test_track(1), test_track(2), test_track(3)],
        1,
        true,
    )
    .await
    .unwrap();
    mgr.seek("upnp:phone", 40).await.unwrap();

    let (snap, source_stopped, source_moved_on) =
        mgr.transfer("upnp:phone", "upnp:kitchen").await.unwrap();
    assert!(source_stopped);
    assert!(!source_moved_on);
    assert_eq!(snap.zone_id, "upnp:kitchen");
    assert_eq!(snap.queue.len(), 3);
    assert_eq!(snap.current_index, 1);
    assert_eq!(snap.current_track.unwrap().id, "local:2");
    assert_eq!(snap.state, PlaybackState::Playing);
    assert!(
        (40..=41).contains(&snap.position_sec),
        "position carried over: {}",
        snap.position_sec
    );
    // Native target must reload the full copied queue starting at the current track.
    assert_eq!(
        *dst.replaced.lock().unwrap(),
        vec![(3, 1)],
        "target must replace its device queue with the copied queue at the current index"
    );
    // Captured position carries sub-second extrapolation; assert the whole-second band.
    {
        let seeks = dst.seeks.lock().unwrap();
        assert_eq!(seeks.len(), 1);
        assert!(
            seeks[0] >= std::time::Duration::from_secs(40)
                && seeks[0] < std::time::Duration::from_secs(41),
            "target seek out of band: {:?}",
            seeks[0]
        );
    }

    // Source stopped, queue left intact (user can move back later).
    let src_snap = mgr.zone_snapshot("upnp:phone").unwrap();
    assert_eq!(src_snap.state, PlaybackState::Stopped);
    assert_eq!(src_snap.queue.len(), 3);
    assert_eq!(src.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    mgr.close();
}

#[tokio::test]
async fn transfer_paused_source_lands_paused_at_position_on_target() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:a", false);
    let dst = ProbeCtrl::probe("upnp:b", false);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    mgr.set_queue("upnp:a", vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    mgr.seek("upnp:a", 30).await.unwrap();
    mgr.pause("upnp:a").await.unwrap();

    let snap = mgr.transfer("upnp:a", "upnp:b").await.unwrap().0;
    assert_eq!(snap.state, PlaybackState::Paused);
    assert_eq!(snap.position_sec, 30);
    assert_eq!(snap.current_track.unwrap().id, "local:1");
    // Non-native target: plain load + play + seek + pause.
    assert_eq!(dst.replaced.lock().unwrap().len(), 0);
    {
        let seeks = dst.seeks.lock().unwrap();
        assert_eq!(seeks.len(), 1);
        assert!(
            seeks[0] >= std::time::Duration::from_secs(30)
                && seeks[0] < std::time::Duration::from_secs(31),
            "target seek out of band: {:?}",
            seeks[0]
        );
    }
    assert_eq!(dst.pauses.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(src.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    mgr.close();
}

#[tokio::test]
async fn transfer_stop_failure_reports_plain_failure_without_moved_on() {
    // A source that refused the stop command is a genuine failure: neither
    // stopped nor moved-on, so clients can surface it as an error.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:a", true);
    let dst = ProbeCtrl::probe("upnp:b", true);
    src.fails_stop
        .store(true, std::sync::atomic::Ordering::SeqCst);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    mgr.set_queue("upnp:a", vec![test_track(1)], 0, true)
        .await
        .unwrap();

    let (_snap, source_stopped, source_moved_on) = mgr.transfer("upnp:a", "upnp:b").await.unwrap();
    assert!(!source_stopped);
    assert!(!source_moved_on);
    // The stop was attempted; the failure is reported, not swallowed.
    assert_eq!(src.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    mgr.close();
}

#[tokio::test]
async fn transfer_source_moved_on_keeps_source_playing_without_stop_failure() {
    // If the user skips on the source device while the target queue is being
    // installed, the source has advanced to its own newer track and must NOT be
    // stopped. The transfer reports that deliberate keep-playing outcome
    // (`source_moved_on`) instead of leaving callers to mistake it for a stop
    // failure.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:phone", true);
    let dst = ProbeCtrl::probe("upnp:kitchen", true);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    mgr.set_queue(
        "upnp:phone",
        vec![test_track(1), test_track(2), test_track(3)],
        0,
        true,
    )
    .await
    .unwrap();

    // Skip on the source mid-transfer: the hook fires while the target's queue
    // install runs, i.e. after the source capture and before the stop decision.
    let m = Arc::clone(&mgr);
    *dst.on_replace_queue.lock().unwrap() = Some(Arc::new(move || {
        let m = Arc::clone(&m);
        Box::pin(async move {
            m.next("upnp:phone").await.ok();
        })
    }));

    let (snap, source_stopped, source_moved_on) =
        mgr.transfer("upnp:phone", "upnp:kitchen").await.unwrap();
    assert!(!source_stopped, "source must not be reported as stopped");
    assert!(source_moved_on, "moved-on outcome must be distinguished");
    // The target plays what was captured before the skip, not the source's new track.
    assert_eq!(snap.zone_id, "upnp:kitchen");
    assert_eq!(snap.current_track.unwrap().id, "local:1");

    // The source never received a stop and still plays its own newer track.
    assert_eq!(src.stops.load(std::sync::atomic::Ordering::SeqCst), 0);
    let src_snap = mgr.zone_snapshot("upnp:phone").unwrap();
    assert_eq!(src_snap.state, PlaybackState::Playing);
    assert_eq!(src_snap.current_index, 1);
    assert_eq!(src_snap.current_track.unwrap().id, "local:2");
    mgr.close();
}

#[tokio::test]
async fn transfer_pause_failure_keeps_moved_playback_alive() {
    // A paused source whose target rejects the follow-up pause must NOT have its
    // already-moved playback torn down: the transfer succeeds and the target
    // truthfully reports it is playing.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:a", false);
    let dst = ProbeCtrl::probe("upnp:b", false);
    dst.fails_pause
        .store(true, std::sync::atomic::Ordering::SeqCst);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    mgr.set_queue("upnp:a", vec![test_track(1)], 0, true)
        .await
        .unwrap();
    mgr.pause("upnp:a").await.unwrap();

    let (snap, source_stopped, _source_moved_on) = mgr.transfer("upnp:a", "upnp:b").await.unwrap();
    assert!(source_stopped);
    assert_eq!(snap.state, PlaybackState::Playing);
    assert_eq!(src.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    mgr.close();
}

#[tokio::test]
async fn transfer_future_is_send() {
    // The HTTP handler requires a Send future; this fails to compile if a std
    // MutexGuard ever leaks across an await in the transfer path.
    fn assert_send<T: Send>(_: T) {}
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    assert_send(mgr.transfer("upnp:x", "upnp:y"));
    mgr.close();
}

#[tokio::test]
async fn openhome_evicts_linkplay_upnp_duplicate_of_same_device() {
    // A WiiM with OpenHome enabled advertises both profiles from one description
    // doc; the OpenHome zone must replace the Linkplay-promoted UPnP zone instead
    // of leaving two fighting zones. This is the case the old `!supports_queue`
    // guard missed, since Linkplay devices report native queue support.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let loc = "http://192.168.68.51:49152/description.xml";
    let udn = "uuid:LINKPLAY-WIIM-UDN";

    let upnp = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: udn.into(),
        kind: "upnp".into(),
        name: "Living Room Wiim".into(),
        location: loc.into(),
        host: "192.168.68.51".into(),
        supports_queue: true,
        vendor_protocol: "linkplay".into(),
        ..Default::default()
    });
    mgr.register_renderer(upnp);
    assert!(
        mgr.get_zone(udn).is_some(),
        "UPnP zone should register first"
    );

    let oh = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: format!("openhome:{udn}"),
        kind: "openhome".into(),
        name: "Living Room Wiim (OpenHome)".into(),
        location: loc.into(),
        host: "192.168.68.51".into(),
        supports_queue: true,
        ..Default::default()
    });
    mgr.register_renderer(oh);

    assert!(
        mgr.get_zone(&format!("openhome:{udn}")).is_some(),
        "OpenHome zone should be present"
    );
    assert!(
        mgr.get_zone(udn).is_none(),
        "duplicate UPnP zone should have been evicted"
    );
    mgr.close();
}

#[tokio::test]
async fn openhome_defers_evicting_active_upnp_twin() {
    // Discovery must not tear down a session mid-playback: while the Linkplay UPnP
    // twin is playing, registering OpenHome adds its zone but leaves the twin alone;
    // a later sweep evicts it once idle.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let loc = "http://192.168.68.55:49152/description.xml";
    let udn = "uuid:WIIM-PLAYING";

    let upnp = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: udn.into(),
        kind: "upnp".into(),
        name: "Kitchen Wiim".into(),
        location: loc.into(),
        host: "192.168.68.55".into(),
        supports_queue: true,
        vendor_protocol: "linkplay".into(),
        ..Default::default()
    });
    mgr.register_renderer(upnp);
    mgr.test_set_state(udn, "PLAYING");

    let oh = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: format!("openhome:{udn}"),
        kind: "openhome".into(),
        name: "Kitchen Wiim (OpenHome)".into(),
        location: loc.into(),
        host: "192.168.68.55".into(),
        supports_queue: true,
        ..Default::default()
    });
    mgr.register_renderer(oh.clone());

    assert!(
        mgr.get_zone(udn).is_some(),
        "active UPnP twin must not be evicted mid-session"
    );
    assert!(mgr.get_zone(&format!("openhome:{udn}")).is_some());

    // Once the twin goes idle, the next sweep evicts it.
    mgr.test_set_state(udn, "STOPPED");
    mgr.register_renderer(oh);
    assert!(
        mgr.get_zone(udn).is_none(),
        "idle UPnP twin should be evicted on a later sweep"
    );
    mgr.close();
}

#[test]
fn device_identity_collapses_projections_and_keeps_native_ids() {
    // UPnP / Linkplay / OpenHome of the same box must share one settings key;
    // cast and player keep their own already-stable ids untouched.
    let upnp = crate::upnp::RendererInfo {
        id: "uuid:WIIM-1".into(),
        kind: "upnp".into(),
        ..Default::default()
    };
    let oh = crate::upnp::RendererInfo {
        id: "openhome:uuid:WIIM-1".into(),
        kind: "openhome".into(),
        ..Default::default()
    };
    assert_eq!(
        Manager::device_identity(&upnp),
        Manager::device_identity(&oh)
    );
    assert_eq!(Manager::device_identity(&upnp), "WIIM-1");

    let cast = crate::upnp::RendererInfo {
        id: "abcd1234cast".into(),
        kind: "cast".into(),
        ..Default::default()
    };
    let player = crate::upnp::RendererInfo {
        id: "macbook".into(),
        kind: "player".into(),
        ..Default::default()
    };
    assert_eq!(Manager::device_identity(&cast), "abcd1234cast");
    assert_eq!(Manager::device_identity(&player), "macbook");
}

#[tokio::test]
async fn device_flags_follow_identity_across_zone_swap() {
    // Hide/private attach to device identity, not the transient zone id: after dedup
    // swaps the live zone from plain UPnP to its OpenHome twin, the new zone is still
    // hidden/private because it resolves to the same settings key.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let loc = "http://192.168.68.55:49152/description.xml";
    let udn = "uuid:WIIM-FLAGS";

    mgr.register_renderer(ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: udn.into(),
        kind: "upnp".into(),
        name: "Wiim".into(),
        location: loc.into(),
        host: "192.168.68.55".into(),
        supports_queue: true,
        vendor_protocol: "linkplay".into(),
        ..Default::default()
    }));
    assert!(mgr.get_zone(udn).is_some());

    // Mark the device hidden + private by its stable identity.
    let dev = mgr
        .list_renderers()
        .into_iter()
        .find(|r| r.id == udn)
        .map(|r| Manager::device_identity(&r))
        .expect("upnp zone should be present");
    let mut s = DeviceSettings::new(dev);
    s.hidden = true;
    s.private = true;
    mgr.upsert_device_settings(&s).unwrap();

    assert!(mgr.is_zone_hidden(udn));
    assert!(mgr.is_zone_private(udn));

    // OpenHome sweep evicts the idle UPnP twin; the surviving OpenHome zone has a
    // different zone id but the SAME device identity, so the flags still apply.
    let oh_id = format!("openhome:{udn}");
    mgr.register_renderer(ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: oh_id.clone(),
        kind: "openhome".into(),
        name: "Wiim (OpenHome)".into(),
        location: loc.into(),
        host: "192.168.68.55".into(),
        supports_queue: true,
        ..Default::default()
    }));
    assert!(mgr.get_zone(udn).is_none(), "UPnP twin should be evicted");
    assert!(mgr.get_zone(&oh_id).is_some());
    assert!(
        mgr.is_zone_hidden(&oh_id),
        "hidden must follow the device across the zone swap"
    );
    assert!(mgr.is_zone_private(&oh_id));
    mgr.close();
}

#[tokio::test]
async fn openhome_first_suppresses_later_upnp_duplicate() {
    // Symmetric to the eviction case: registering OpenHome then UPnP for the same
    // physical device must skip the incoming plain/vendor UPnP renderer outright.
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let loc = "http://192.168.68.53:49152/description.xml";
    let udn = "uuid:LINKPLAY-WIIM-2";

    let oh = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: format!("openhome:{udn}"),
        kind: "openhome".into(),
        name: "Office Wiim (OpenHome)".into(),
        location: loc.into(),
        host: "192.168.68.53".into(),
        supports_queue: true,
        ..Default::default()
    });
    mgr.register_renderer(oh);

    let upnp = ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: udn.into(),
        kind: "upnp".into(),
        name: "Office Wiim".into(),
        location: loc.into(),
        host: "192.168.68.53".into(),
        supports_queue: true,
        vendor_protocol: "linkplay".into(),
        ..Default::default()
    });
    mgr.register_renderer(upnp);

    assert!(
        mgr.get_zone(udn).is_none(),
        "UPnP duplicate must be skipped"
    );
    assert!(mgr.get_zone(&format!("openhome:{udn}")).is_some());
    mgr.close();
}

#[tokio::test]
async fn transfer_target_failure_leaves_source_playing() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat, None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:a", false);
    let dst = ProbeCtrl::probe("upnp:b", false);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    // Give the target its own live queue first; a failed transfer must restore it.
    mgr.set_queue("upnp:b", vec![test_track(9)], 0, true)
        .await
        .unwrap();
    dst.fails_load
        .store(true, std::sync::atomic::Ordering::SeqCst);

    mgr.set_queue("upnp:a", vec![test_track(1)], 0, true)
        .await
        .unwrap();
    let err = mgr
        .transfer("upnp:a", "upnp:b")
        .await
        .expect_err("unreachable target must fail the transfer");
    assert!(matches!(err, QueueError::Renderer(_)));

    let src_snap = mgr.zone_snapshot("upnp:a").unwrap();
    assert_eq!(
        src_snap.state,
        PlaybackState::Playing,
        "failed transfer must not stop or silence the source"
    );
    assert_eq!(src.stops.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Target bookkeeping rolled back to its own queue, not left with the half-applied copy.
    let dst_snap = mgr.zone_snapshot("upnp:b").unwrap();
    assert_eq!(dst_snap.queue.len(), 1);
    assert_eq!(dst_snap.queue[0].track.id, "local:9");
    assert_eq!(dst_snap.current_index, 0);
    mgr.close();
}

#[tokio::test]
async fn transfer_validation_rejects_self_missing_and_external_source() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let src = ProbeCtrl::probe("upnp:a", false);
    let dst = ProbeCtrl::probe("upnp:b", false);
    mgr.register_renderer(src.clone());
    mgr.register_renderer(dst.clone());

    // Empty source queue has nothing to move.
    assert!(matches!(
        mgr.transfer("upnp:a", "upnp:b").await,
        Err(QueueError::EmptyQueue)
    ));
    // Same zone and unknown zones are invalid requests.
    assert!(matches!(
        mgr.transfer("upnp:a", "upnp:a").await,
        Err(QueueError::InvalidArgument(_))
    ));
    assert!(matches!(
        mgr.transfer("upnp:a", "upnp:missing").await,
        Err(QueueError::ZoneNotFound(_))
    ));

    // Foreign (device-started) playback has no resolvable Track to hand over.
    let _ext = setup_external_zone(&mgr, "upnp:ext").await;
    let e = mgr
        .transfer("upnp:ext", "upnp:b")
        .await
        .expect_err("external playback must not transfer");
    assert!(matches!(e, QueueError::CapabilityUnsupported(_)));

    // One device surfaced under two zone ids (e.g. UPnP + OpenHome duplicates): moving
    // between them would stop the just-started target on the same hardware.
    let mk_dup = |id: &str| {
        Arc::new(ProbeCtrl {
            info: crate::upnp::RendererInfo {
                id: id.into(),
                kind: "upnp".into(),
                name: id.into(),
                host: "10.0.0.9".into(),
                supports_seek: true,
                ..Default::default()
            },
            native: false,
            fails_load: std::sync::atomic::AtomicBool::new(false),
            fails_pause: std::sync::atomic::AtomicBool::new(false),
            fails_stop: std::sync::atomic::AtomicBool::new(false),
            seeks: std::sync::Mutex::new(Vec::new()),
            stops: std::sync::atomic::AtomicUsize::new(0),
            pauses: std::sync::atomic::AtomicUsize::new(0),
            replaced: std::sync::Mutex::new(Vec::new()),
            on_replace_queue: std::sync::Mutex::new(None),
        })
    };
    mgr.register_renderer(mk_dup("uuid:dup1"));
    mgr.register_renderer(mk_dup("openhome:uuid:dup1"));
    mgr.set_queue("uuid:dup1", vec![test_track(1)], 0, true)
        .await
        .unwrap();
    assert!(matches!(
        mgr.transfer("uuid:dup1", "openhome:uuid:dup1").await,
        Err(QueueError::InvalidArgument(_))
    ));
    mgr.close();
}

/// Mini harness for browser-player lifecycle tests: a real Registry +
/// RemotePlayer whose command stream auto-acks like the web engine does.
struct RefreshHarness {
    mgr: Arc<Manager>,
    reg: Arc<Registry>,
    zone_id: String,
    rp: Arc<crate::player::RemotePlayer>,
    /// URLs delivered via set_uri commands, in order.
    loads: Arc<std::sync::Mutex<Vec<String>>>,
}

fn setup_refresh_harness(player_id: &str) -> (RefreshHarness, tokio::task::JoinHandle<()>) {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Direct);
    let mgr_reg = Arc::clone(&mgr);
    let reg = Registry::new(
        Some(Arc::new(move |c| mgr_reg.register_renderer(c))),
        None,
        None,
    );
    let r = reg
        .register(
            RegisterRequest {
                player_id: player_id.into(),
                name: "Browser".into(),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    let rp = reg.get(&r.zone_id, &r.token).unwrap();
    let stream = rp.attach_stream();
    let loads = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let ack_loop = spawn_engine_ack_loop(Arc::clone(&rp), stream, Arc::clone(&loads));
    (
        RefreshHarness {
            mgr,
            reg,
            zone_id: r.zone_id,
            rp,
            loads,
        },
        ack_loop,
    )
}

fn spawn_engine_ack_loop(
    rp: Arc<crate::player::RemotePlayer>,
    mut stream: crate::player::CommandStream,
    loads: Arc<std::sync::Mutex<Vec<String>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(cmd) = stream.commands.recv().await {
            let url = cmd
                .media
                .as_ref()
                .map(|m| m.url.clone())
                .unwrap_or_default();
            if cmd.cmd_type == "set_uri" && !url.is_empty() {
                loads.lock().unwrap().push(url.clone());
            }
            let state = match cmd.cmd_type.as_str() {
                "pause" => "PAUSED_PLAYBACK",
                "stop" => "STOPPED",
                _ => "PLAYING",
            };
            rp.report_state(StateReport {
                stream_id: stream.id,
                cmd_id: cmd.id,
                ok: Some(true),
                state: state.into(),
                track_uri: url.clone(),
                ..Default::default()
            });
        }
    })
}

/// A refreshed tab means: old stream detaches (music pauses everywhere), a new
/// empty engine reattaches, and the next play must reload the current track
/// instead of sending a bare play the empty engine rejects with "no track loaded".
#[tokio::test]
async fn detached_stream_pauses_active_zone_and_next_play_reloads_track() {
    let (h, ack) = setup_refresh_harness("refresh1");
    h.mgr
        .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    assert_eq!(
        h.mgr.zone_snapshot(&h.zone_id).unwrap().state,
        PlaybackState::Playing
    );
    let loads_after_start = h.loads.lock().unwrap().len();
    assert_eq!(loads_after_start, 1);

    // Tab goes away: detach (like the SSE handler) and pause the zone.
    assert!(
        h.reg.detach_stream(&h.rp, 1),
        "fresh stream id should detach"
    );
    h.mgr.player_stream_detached(&h.zone_id).await;
    assert_eq!(
        h.mgr.zone_snapshot(&h.zone_id).unwrap().state,
        PlaybackState::Paused
    );

    // Refreshed tab reattaches with an empty engine.
    let stream = h.rp.attach_stream();
    drop(spawn_engine_ack_loop(
        Arc::clone(&h.rp),
        stream,
        Arc::clone(&h.loads),
    ));

    // Play must reload the track into the fresh engine, not just command it.
    h.mgr.play(&h.zone_id).await.unwrap();
    assert_eq!(
        h.mgr.zone_snapshot(&h.zone_id).unwrap().state,
        PlaybackState::Playing
    );
    assert_eq!(h.loads.lock().unwrap().len(), loads_after_start + 1);
    h.mgr.close();
    let _ = tokio::time::timeout(std::time::Duration::from_millis(10), ack).await;
}

#[tokio::test]
async fn resync_restores_paused_position_only_when_seek_succeeds() {
    for seek_ok in [true, false] {
        let h = setup_player_harness("resume");
        h.mgr
            .set_queue(&h.zone_id, vec![test_track(1)], 0, true)
            .await
            .unwrap();
        h.mgr.seek(&h.zone_id, 45).await.unwrap();
        h.mgr.pause(&h.zone_id).await.unwrap();
        let mut stream = h.rp.attach_stream();
        let engine = async {
            for expected in ["set_uri", "seek"] {
                let cmd = stream.commands.recv().await.unwrap();
                assert_eq!(cmd.cmd_type, expected);
                if expected == "seek" {
                    assert_eq!(cmd.position_sec, Some(45));
                }
                h.rp.report_state(StateReport {
                    stream_id: stream.id,
                    cmd_id: cmd.id,
                    ok: Some(expected != "seek" || seek_ok),
                    state: "PAUSED".into(),
                    position_sec: Some(0.),
                    ..Default::default()
                });
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(h.mgr.resync_player_controller(&h.zone_id), engine);
        })
        .await
        .expect("expected only set_uri and seek on reattach");
        let snap = h.mgr.zone_snapshot(&h.zone_id).unwrap();
        assert_eq!(snap.state, PlaybackState::Paused);
        assert_eq!(snap.position_sec, if seek_ok { 45 } else { 0 });
        h.mgr.close();
    }
}

/// Attaching a fresh engine to a paused zone reloads its current track parked
/// paused (so seeks work), while an actively playing zone is left untouched.
#[tokio::test]
async fn resync_reloads_paused_zone_and_skips_playing_one() {
    let (h, _ack) = setup_refresh_harness("resync1");
    h.mgr
        .set_queue(&h.zone_id, vec![test_track(1), test_track(2)], 0, true)
        .await
        .unwrap();
    h.mgr.pause(&h.zone_id).await.unwrap();
    assert_eq!(
        h.mgr.zone_snapshot(&h.zone_id).unwrap().state,
        PlaybackState::Paused
    );

    h.mgr.resync_player_controller(&h.zone_id).await;
    // One extra set_uri, no play: the track is parked paused.
    assert_eq!(h.loads.lock().unwrap().len(), 2);
    assert_eq!(
        h.mgr.zone_snapshot(&h.zone_id).unwrap().state,
        PlaybackState::Paused
    );

    // Resume, then verify resync skips an actively playing zone.
    h.mgr.play(&h.zone_id).await.unwrap();
    let n = h.loads.lock().unwrap().len();
    h.mgr.resync_player_controller(&h.zone_id).await;
    assert_eq!(h.loads.lock().unwrap().len(), n);
    h.mgr.close();
}

/// Browser player zones persist their queue like every other renderer kind,
/// so a reaped zone restores its queue when the tab comes back.
#[tokio::test]
async fn player_zone_queue_survives_restart() {
    use crate::upnp::{Controller, RendererInfo};
    let cat = Catalog::new_in_memory(vec![]);
    let mk = || RendererInfo {
        id: "player:persist1".into(),
        kind: "player".into(),
        name: "Browser".into(),
        ..Default::default()
    };
    struct StubPlayer(RendererInfo);
    #[async_trait::async_trait]
    impl Controller for StubPlayer {
        fn info(&self) -> RendererInfo {
            self.0.clone()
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
        async fn seek(&self, _: std::time::Duration) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn status(&self) -> crate::upnp::Result<crate::upnp::TransportStatus> {
            Ok(crate::upnp::TransportStatus::default())
        }
        async fn set_volume(&self, _: i32) -> crate::upnp::Result<()> {
            Ok(())
        }
        async fn set_mute(&self, _: bool) -> crate::upnp::Result<()> {
            Ok(())
        }
    }

    let mgr1 = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    mgr1.register_renderer(Arc::new(StubPlayer(mk())));
    let t1 = test_track(1);
    let t2 = test_track(2);
    mgr1.set_queue("player:persist1", vec![t1.clone(), t2], 0, false)
        .await
        .unwrap();
    mgr1.close();

    let mgr2 = Manager::new(Arc::clone(&cat), None, 4320, StreamMode::Relay);
    mgr2.load_persisted_zones();
    mgr2.register_renderer(Arc::new(StubPlayer(mk())));
    let snap = mgr2.zone_snapshot("player:persist1").unwrap();
    assert_eq!(snap.queue.len(), 2);
    assert_eq!(snap.queue[0].track.id, t1.id);
    assert_eq!(snap.current_index, 0);
    mgr2.close();
}

#[tokio::test]
async fn queue_correctness_shuffle_restores_duplicate_occurrence() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat.clone(), None, 4320, StreamMode::Relay);
    let zone = "upnp:duplicate";
    mgr.register_renderer(ProbeCtrl::probe(zone, false));
    mgr.set_queue(
        zone,
        vec![test_track(1), test_station(), test_track(2), test_track(1)],
        3,
        false,
    )
    .await
    .unwrap();
    mgr.set_shuffle(zone, true).await.unwrap();
    mgr.close();

    let mgr = Manager::new(cat, None, 4320, StreamMode::Relay);
    mgr.load_persisted_zones();
    mgr.register_renderer(ProbeCtrl::probe(zone, false));
    let shuffled = mgr.zone_snapshot(zone).unwrap();
    assert_eq!(shuffled.queue.len(), 3);
    let restored = mgr.set_shuffle(zone, false).await.unwrap();
    assert_eq!(restored.queue.len(), 3);
    assert_eq!(restored.current_index, 2);
    assert_eq!(restored.current_item_id, shuffled.current_item_id);
    assert_eq!(restored.queue[1].track.id, "local:2");
    assert_ne!(restored.queue[0].item_id, restored.queue[2].item_id);
    mgr.close();
}

#[tokio::test]
async fn queue_correctness_legacy_shuffle_only_restores_saved_occurrences() {
    let cat = Catalog::new_in_memory(vec![]);
    let saved = serde_json::json!({"legacy": {
        "queue": [test_track(2), test_track(1), test_track(1), test_track(3)],
        "originalQueue": [test_track(1), test_track(4), test_track(2), test_track(1)],
        "shuffle": true, "currentIndex": 0
    }});
    cat.set_pref(crate::library::PREF_ZONE_QUEUES, &saved.to_string())
        .unwrap();
    let mgr = Manager::new(cat, None, 4320, StreamMode::Relay);
    mgr.load_persisted_zones();
    mgr.register_renderer(ProbeCtrl::probe("legacy", false));
    let restored = mgr.set_shuffle("legacy", false).await.unwrap();
    assert_eq!(
        restored
            .queue
            .iter()
            .map(|i| i.track.id.as_str())
            .collect::<Vec<_>>(),
        ["local:1", "local:2", "local:1", "local:3"]
    );
    assert_eq!(restored.current_index, 1);
    mgr.close();
}

#[tokio::test]
async fn queue_correctness_postcommit_autoplay_errors() {
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    for zone in ["add", "next", "replace"] {
        let ctrl = ProbeCtrl::probe(zone, false);
        ctrl.fails_load
            .store(true, std::sync::atomic::Ordering::SeqCst);
        mgr.register_renderer(ctrl);
        let tracks = vec![test_track(1)];
        let result = match zone {
            "add" => mgr.enqueue(zone, tracks).await,
            "next" => mgr.play_next(zone, tracks).await,
            _ => mgr.set_queue(zone, tracks, 0, true).await,
        };
        let err = crate::api::errors::ApiError::from(result.unwrap_err());
        assert_eq!(mgr.zone_snapshot(zone).unwrap().queue.len(), 1);
        assert_eq!(err.code, "QUEUE_APPLIED_PLAYBACK_FAILED");
        assert!(!err.retryable);
        assert!(err.message.contains("device unreachable"));
        // Standalone play is still safe to retry.
        let play_err = crate::api::errors::ApiError::from(mgr.play(zone).await.unwrap_err());
        assert_eq!(play_err.code, "RENDERER_ERROR");
        assert!(play_err.retryable);
    }
    mgr.close();
}

#[tokio::test]
async fn queue_correctness_blocked_autoplay() {
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    let reg = Registry::new(None, None, None);
    let r = reg
        .register(
            RegisterRequest {
                player_id: "blocked".into(),
                name: "Blocked".into(),
                ..Default::default()
            },
            "",
        )
        .unwrap();
    let rp = reg.get(&r.zone_id, &r.token).unwrap();
    mgr.register_renderer(rp.clone());
    let mut stream = rp.attach_stream();
    tokio::spawn(async move {
        while let Some(cmd) = stream.commands.recv().await {
            let blocked = cmd.cmd_type == "play";
            rp.report_state(StateReport {
                stream_id: stream.id,
                cmd_id: cmd.id,
                ok: Some(!blocked),
                error_code: "PLAYBACK_BLOCKED".into(),
                ..Default::default()
            });
            if blocked {
                break;
            }
        }
    });
    let result = mgr.enqueue(&r.zone_id, vec![test_track(1)]).await;
    let err = crate::api::errors::ApiError::from(result.unwrap_err());
    assert_eq!(err.code, "PLAYBACK_BLOCKED");
    assert!(!err.retryable);
    mgr.close();
}

#[tokio::test]
async fn queue_correctness_late_partial_resyncs_after_volume_and_snapshot() {
    let mgr = Manager::new(
        Catalog::new_in_memory(vec![]),
        None,
        4320,
        StreamMode::Relay,
    );
    let zone = "upnp:late";
    mgr.register_renderer(ProbeCtrl::with_info(crate::upnp::RendererInfo {
        id: zone.into(),
        has_volume: true,
        ..Default::default()
    }));
    let z = mgr.get_zone(zone).unwrap();
    // Pause a queue writer immediately after it has released the zone lock.
    let (delayed, playback) = {
        let mut zi = z.inner.lock().unwrap();
        zi.queue = mgr.wrap_tracks(vec![test_track(1)]);
        zi.current_index = 0;
        zi.revision += 1;
        (
            Manager::make_items_event(zone, &zi),
            mgr.make_playback_event(zone, &zi),
        )
    };
    let mut rx = mgr.subscribe();
    let snap = mgr.set_volume(zone, 37).await.unwrap();
    assert_eq!(rx.try_recv().unwrap().event_type, "zone.volume");
    mgr.emit("zone.queue", zone, &delayed);
    let resync = rx.try_recv().unwrap();
    assert_eq!(resync.event_type, "zones.updated");
    assert_eq!(resync.data["zones"][0]["revision"], snap.revision);
    assert_eq!(resync.data["zones"][0]["volume"], 37);
    assert_eq!(
        resync.data["zones"][0]["queue"][0]["track"]["id"],
        "local:1"
    );
    // Equal-revision siblings from a single device report must both pass.
    mgr.apply_device_event(crate::upnp::DeviceEvent {
        renderer_id: zone.into(),
        has_volume: true,
        volume: 42,
        has_state: true,
        state: "PAUSED_PLAYBACK".into(),
        ..Default::default()
    });
    let volume = rx.try_recv().unwrap();
    let state = rx.try_recv().unwrap();
    assert_eq!(volume.event_type, "zone.volume");
    assert_eq!(state.event_type, "zone.playback");
    assert_eq!(state.data["revision"], volume.data["revision"]);
    mgr.refresh_zones();
    let snapshot = rx.try_recv().unwrap();
    mgr.emit("zone.playback", zone, &playback);
    let resync = rx.try_recv().unwrap();
    assert_eq!(resync.event_type, "zones.updated");
    assert_eq!(resync.data, snapshot.data);
    mgr.close();
}

#[tokio::test]
async fn queue_correctness_cap_preserves_current_and_original_order() {
    let cat = Catalog::new_in_memory(vec![]);
    let mgr = Manager::new(cat.clone(), None, 4320, StreamMode::Relay);
    let zone = "upnp:long";
    mgr.register_renderer(ProbeCtrl::probe(zone, false));
    mgr.set_queue(zone, (0..510).map(test_track).collect(), 509, false)
        .await
        .unwrap();
    mgr.set_shuffle(zone, true).await.unwrap();
    mgr.close();
    let mgr = Manager::new(cat, None, 4320, StreamMode::Relay);
    mgr.load_persisted_zones();
    mgr.register_renderer(ProbeCtrl::probe(zone, false));
    let snap = mgr.set_shuffle(zone, false).await.unwrap();
    assert_eq!(snap.queue.len(), 500);
    assert_eq!(snap.current_index, 499);
    assert_eq!(snap.queue[499].track.id, "local:509");
    let ids = snap
        .queue
        .iter()
        .map(|i| i.track.id[6..].parse::<usize>().unwrap());
    assert!(ids.is_sorted());
    mgr.close();
}
