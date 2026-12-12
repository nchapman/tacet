use super::*;

fn slots() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(1))
}

#[tokio::test]
async fn direct_audio_is_unchanged() {
    let chunks = [
        Bytes::from_static(b"ID3\0\xff"),
        Bytes::from_static(b"\xff\xfb\0"),
    ];
    let expected = chunks.concat();
    let input = stream::iter(
        [Ok(Bytes::new())]
            .into_iter()
            .chain(chunks.into_iter().map(Ok)),
    );
    let slots = slots();
    let body = start_relay(
        None,
        Box::pin(input),
        slots.clone().try_acquire_owned().unwrap(),
        Instant::now() + STARTUP_TIMEOUT,
        IDLE_TIMEOUT,
    )
    .await
    .unwrap();
    let audio = axum::body::to_bytes(body, 1024).await.unwrap();
    assert_eq!(audio.as_ref(), expected);
    assert_released(slots).await;
}

#[tokio::test]
async fn direct_audio_reports_startup_failure() {
    let slots = slots();
    let error = start_relay(
        None,
        Box::pin(stream::once(future::ready(Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "upstream audio read failed",
        ))))),
        slots.clone().try_acquire_owned().unwrap(),
        Instant::now() + STARTUP_TIMEOUT,
        IDLE_TIMEOUT,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "upstream audio read failed");
    assert_released(slots).await;
}

#[tokio::test]
async fn direct_audio_applies_backpressure_and_drops_input_with_body() {
    let (polled, mut polls) = mpsc::unbounded_channel();
    let input = stream::repeat_with(move || {
        polled.send(()).unwrap();
        Ok(Bytes::from_static(b"audio"))
    });
    let slots = slots();
    let body = start_relay(
        None,
        Box::pin(input),
        slots.clone().try_acquire_owned().unwrap(),
        Instant::now() + STARTUP_TIMEOUT,
        IDLE_TIMEOUT,
    )
    .await
    .unwrap();
    assert!(slots.clone().try_acquire_owned().is_err());
    // Only the pre-read chunk and the one-slot buffer can be read ahead.
    for _ in 0..2 {
        assert_eq!(
            timeout(Duration::from_secs(3), polls.recv()).await.unwrap(),
            Some(())
        );
    }
    assert!(
        timeout(Duration::from_millis(50), polls.recv())
            .await
            .is_err()
    );
    drop(body);
    assert_released(slots).await;
    assert_eq!(polls.recv().await, None);
}

#[tokio::test]
async fn direct_audio_idle_timeout_releases_listener() {
    let slots = slots();
    let input = stream::iter([Ok(Bytes::from_static(b"audio"))]).chain(stream::pending());
    let body = start_relay(
        None,
        Box::pin(input),
        slots.clone().try_acquire_owned().unwrap(),
        Instant::now() + STARTUP_TIMEOUT,
        Duration::from_millis(50),
    )
    .await
    .unwrap();
    let mut audio = body.into_data_stream();
    assert_eq!(audio.next().await.unwrap().unwrap(), "audio");
    let err = timeout(Duration::from_secs(3), audio.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("stopped producing audio"));
    assert_released(slots).await;
}

#[tokio::test]
async fn ffmpeg_remuxes_live_hls_without_changing_aac() {
    let Ok(path) = radio_ffmpeg() else {
        eprintln!("skipping radio relay fixture: FFmpeg is unavailable");
        return;
    };
    let original = fixture(
        path,
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=48000",
            "-t",
            "3",
            "-c:a",
            "aac",
            "-f",
            "adts",
            "pipe:1",
        ],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("sample.aac");
    std::fs::write(&source, &original).unwrap();
    let mpegts = fixture(
        path,
        &[
            "-i",
            source.to_str().unwrap(),
            "-c:a",
            "copy",
            "-f",
            "mpegts",
            "pipe:1",
        ],
    )
    .await;

    // Each packed segment begins with a timed ID3 PRIV tag.
    let tag = b"ID3\x04\0\0\0\0\0\x3fPRIV\0\0\0\x35\0\0com.apple.streaming.transportStreamTimestamp\0\0\0\0\0\0\0\0\0";
    let tagged = [tag.as_slice(), &original, tag, &original].concat();
    let twice = original.repeat(2);
    for (format, segment, expected) in [
        ("MPEG-TS", &mpegts, &original),
        ("packed AAC with ID3", &tagged, &twice),
    ] {
        // Leave the input open until the body starts so FFmpeg cannot rely on EOF to flush.
        let (finish, eof) = oneshot::channel::<()>();
        let input = stream::iter(
            segment
                .chunks(997)
                .map(Bytes::copy_from_slice)
                .map(Ok)
                .collect::<Vec<_>>(),
        )
        .chain(stream::once(eof).filter_map(|_| future::ready(None)));
        let slots = slots();
        let body = start_relay(
            Some(radio_command(path)),
            Box::pin(input),
            slots.clone().try_acquire_owned().unwrap(),
            Instant::now() + Duration::from_secs(3),
            HLS_IDLE_TIMEOUT,
        )
        .await
        .unwrap_or_else(|err| panic!("{format}: {err}"));
        finish.send(()).unwrap();
        let audio = timeout(
            Duration::from_secs(3),
            axum::body::to_bytes(body, 64 * 1024),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(audio.as_ref(), expected, "{format}");
        assert_released(slots).await;
    }
}

#[tokio::test]
async fn ffmpeg_rejects_unusable_hls_before_returning_a_body() {
    let Ok(path) = radio_ffmpeg() else {
        eprintln!("skipping radio relay fixture: FFmpeg is unavailable");
        return;
    };
    let mp2 = fixture(
        path,
        &[
            "-f", "lavfi", "-i", "sine", "-t", "1", "-c:a", "mp2", "-f", "mpegts", "pipe:1",
        ],
    )
    .await;
    let video = fixture(
        path,
        &[
            "-f",
            "lavfi",
            "-i",
            "color=size=16x16",
            "-t",
            "1",
            "-c:v",
            "mpeg2video",
            "-f",
            "mpegts",
            "pipe:1",
        ],
    )
    .await;
    for (name, bytes) in [
        ("MP2 audio", mp2),
        ("video only", video),
        ("empty", vec![]),
        ("malformed", vec![0x47; 188 * 8]),
    ] {
        let slots = slots();
        let error = timeout(
            Duration::from_secs(5),
            start_relay(
                Some(radio_command(path)),
                Box::pin(stream::iter([Ok(Bytes::from(bytes))])),
                slots.clone().try_acquire_owned().unwrap(),
                Instant::now() + Duration::from_secs(3),
                HLS_IDLE_TIMEOUT,
            ),
        )
        .await
        .unwrap()
        .expect_err(name);
        assert_ne!(error.kind(), io::ErrorKind::TimedOut, "{name}");
        assert_released(slots).await;
    }
}

#[tokio::test]
async fn radio_transcode_rejects_non_lossy_quality_and_unknown_containers() {
    for (quality, container) in [
        (AudioQuality::Original, "ogg"),
        (AudioQuality::Wav, "ogg"),
        (AudioQuality::Opus96, "aac"),
        (AudioQuality::Opus96, "hls"),
    ] {
        let error = relay_radio_transcoded("not a URL", "audio/mpeg", quality, container)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}

#[tokio::test]
async fn ffmpeg_encodes_direct_radio_into_live_output_containers() {
    let info = detect_transcoder();
    if !info.available() {
        eprintln!("skipping radio transcode fixture: FFmpeg/libopus is unavailable");
        return;
    }
    let path = info.ffmpeg_path.as_deref().unwrap();
    let wav = fixture(
        path,
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=48000",
            "-t",
            "3",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "pipe:1",
        ],
    )
    .await;

    for (container, magic) in [
        ("ogg", b"OggS".as_slice()),
        ("webm", b"\x1a\x45\xdf\xa3".as_slice()),
        ("mp4", b"ftyp".as_slice()),
        ("adts", b"\xff\xf1".as_slice()),
    ] {
        let spec = build_lossy_spec("opus_96", 96, container, false, info);
        let (finish, eof) = oneshot::channel::<()>();
        let input = stream::iter(
            wav.chunks(4096)
                .map(Bytes::copy_from_slice)
                .map(Ok)
                .collect::<Vec<_>>(),
        )
        .chain(stream::once(eof).filter_map(|_| future::ready(None)));
        let slots = slots();
        let body = start_relay(
            Some(radio_transcode_command(path, "wav", container, &spec)),
            Box::pin(input),
            slots.clone().try_acquire_owned().unwrap(),
            Instant::now() + Duration::from_secs(3),
            IDLE_TIMEOUT,
        )
        .await
        .unwrap();
        let mut stream = body.into_data_stream();
        let mut prefix = Vec::new();
        // Require media, not just a muxer header, before simulating upstream EOF.
        timeout(Duration::from_secs(3), async {
            while prefix.len() < 4096 {
                prefix.extend_from_slice(&stream.next().await.unwrap().unwrap());
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no live audio in {container}"));
        let offset = if container == "mp4" { 4 } else { 0 };
        assert!(prefix[offset..].starts_with(magic), "{container}");
        finish.send(()).unwrap();
        timeout(Duration::from_secs(3), async {
            while let Some(chunk) = stream.next().await {
                chunk.unwrap();
            }
        })
        .await
        .unwrap();
        assert_released(slots).await;
    }
}

async fn fixture(path: &Path, args: &[&str]) -> Vec<u8> {
    let mut command = Command::new(path);
    command
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(args)
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(5), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn ffmpeg_limits_input_to_the_pipe_protocol() {
    let cmd = radio_command(Path::new("ffmpeg"));
    let args: Vec<_> = cmd.as_std().get_args().collect();
    let input = args.iter().position(|arg| *arg == "-i").unwrap();
    assert_eq!(args[input + 1], "pipe:0");
    let protocols = args[..input]
        .iter()
        .position(|arg| *arg == "-protocol_whitelist")
        .unwrap();
    assert_eq!(args[protocols + 1], "pipe");
    let formats = args[..input]
        .iter()
        .position(|arg| *arg == "-format_whitelist")
        .unwrap();
    assert_eq!(args[formats + 1], "aac,mpegts");
    assert!(
        args[..input]
            .windows(2)
            .any(|pair| pair == ["-codec_whitelist", "aac"])
    );
    let maps: Vec<_> = args.windows(2).filter(|pair| pair[0] == "-map").collect();
    assert_eq!(maps.len(), 1);
    assert_eq!(maps[0][1], "0:a:0");
    assert!(args[input + 2..].contains(&std::ffi::OsStr::new("-dn")));
    assert_eq!(
        &args[args.len() - 5..],
        ["-c:a", "copy", "-f", "adts", "pipe:1"]
    );
}

async fn assert_released(slots: Arc<Semaphore>) {
    let _permit = timeout(Duration::from_secs(3), slots.acquire_owned())
        .await
        .unwrap()
        .unwrap();
}

#[cfg(unix)]
mod lifecycle {
    use super::*;

    struct PendingInput(Option<oneshot::Sender<()>>);

    impl futures_util::Stream for PendingInput {
        type Item = io::Result<Bytes>;

        fn poll_next(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Pending
        }
    }

    impl Drop for PendingInput {
        fn drop(&mut self) {
            let _ = self.0.take().unwrap().send(());
        }
    }

    struct Process {
        cmd: Command,
        dir: tempfile::TempDir,
        input: RadioInput,
        dropped: oneshot::Receiver<()>,
        slots: Arc<Semaphore>,
    }

    impl Process {
        fn new(output: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            // The shell is the only process, blocked on the same pipe real FFmpeg would read.
            let mut cmd = Command::new("sh");
            cmd.current_dir(dir.path())
                .args(["-c", &format!("echo $$ > pid; {output}; IFS= read -r line")])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true);
            let (dropped_tx, dropped) = oneshot::channel();
            Self {
                cmd,
                dir,
                input: Box::pin(PendingInput(Some(dropped_tx))),
                dropped,
                slots: slots(),
            }
        }
    }

    async fn child_pid(dir: &tempfile::TempDir) -> String {
        timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(contents) = tokio::fs::read_to_string(dir.path().join("pid")).await
                    && let Ok(pid) = contents.trim().parse::<u32>()
                {
                    return pid.to_string();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    async fn assert_cleaned_up(pid: &str, dropped: oneshot::Receiver<()>, slots: Arc<Semaphore>) {
        timeout(Duration::from_secs(3), dropped)
            .await
            .unwrap()
            .unwrap();
        assert_released(slots).await;
        let status = Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .await
            .unwrap();
        assert!(!status.success(), "child {pid} was not reaped");
    }

    #[tokio::test]
    async fn dropping_the_body_cancels_input_and_reaps_the_child() {
        let Process {
            cmd,
            dir,
            input,
            dropped,
            slots,
        } = Process::new("printf audio");
        let body = start_relay(
            Some(cmd),
            input,
            slots.clone().try_acquire_owned().unwrap(),
            Instant::now() + STARTUP_TIMEOUT,
            IDLE_TIMEOUT,
        )
        .await
        .unwrap();
        let pid = child_pid(&dir).await;
        assert!(slots.clone().try_acquire_owned().is_err());
        drop(body);
        assert_cleaned_up(&pid, dropped, slots).await;
    }

    #[tokio::test]
    async fn dropping_the_request_before_output_also_reaps_the_child() {
        let Process {
            cmd,
            dir,
            input,
            dropped,
            slots,
        } = Process::new(":");
        let task = tokio::spawn(start_relay(
            Some(cmd),
            input,
            slots.clone().try_acquire_owned().unwrap(),
            Instant::now() + STARTUP_TIMEOUT,
            IDLE_TIMEOUT,
        ));
        let pid = child_pid(&dir).await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_cleaned_up(&pid, dropped, slots).await;
    }

    #[tokio::test]
    async fn startup_timeout_cancels_input_and_reaps_the_child() {
        let Process {
            cmd,
            dir,
            input,
            dropped,
            slots,
        } = Process::new(":");
        let result = start_relay(
            Some(cmd),
            input,
            slots.clone().try_acquire_owned().unwrap(),
            Instant::now() + Duration::from_millis(500),
            IDLE_TIMEOUT,
        )
        .await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        let pid = child_pid(&dir).await;
        assert_cleaned_up(&pid, dropped, slots).await;
    }

    #[tokio::test]
    async fn idle_output_ends_the_body_and_reaps_the_child() {
        let Process {
            cmd,
            dir,
            input,
            dropped,
            slots,
        } = Process::new("printf audio");
        let body = start_relay(
            Some(cmd),
            input,
            slots.clone().try_acquire_owned().unwrap(),
            Instant::now() + STARTUP_TIMEOUT,
            Duration::from_millis(100),
        )
        .await
        .unwrap();
        let pid = child_pid(&dir).await;
        let mut chunks = body.into_data_stream();
        assert_eq!(chunks.next().await.unwrap().unwrap(), "audio");
        let err = timeout(Duration::from_secs(3), chunks.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(err.to_string().contains("stopped producing audio"));
        assert!(chunks.next().await.is_none());
        assert_cleaned_up(&pid, dropped, slots).await;
    }
}
