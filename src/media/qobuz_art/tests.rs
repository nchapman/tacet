use super::*;
use std::collections::VecDeque;
use std::fs;
use std::sync::{Mutex, atomic::AtomicI64};
use tempfile::TempDir;
use url::Url;

const COVER: &str = "https://static.qobuz.com/images/covers/album.jpg";
const PORTRAIT: &str = "https://static.qobuz.com/images/artists/artist.jpg";

#[derive(Default)]
struct Fake {
    replies: Mutex<VecDeque<Option<Download>>>,
    calls: Mutex<Vec<Validators>>,
    now: AtomicI64,
}

#[async_trait::async_trait]
impl Downloader for Fake {
    async fn fetch(&self, _: Url, validators: Validators) -> Option<Download> {
        self.calls.lock().unwrap().push(validators);
        tokio::task::yield_now().await;
        self.replies.lock().unwrap().pop_front().flatten()
    }
}

impl Fake {
    fn open(self: &Arc<Self>, dir: &TempDir) -> Arc<Service> {
        let fake = self.clone();
        let clock = Arc::new(move || fake.now.load(Relaxed));
        Service::new(
            Store::open(
                dir.path(),
                Limits {
                    disk: 1 << 20,
                    ram: 1 << 16,
                    mappings: 10,
                },
                clock(),
            )
            .unwrap(),
            self.clone(),
            clock,
        )
    }
    fn reply(&self, d: Download) {
        self.replies.lock().unwrap().push_back(Some(d));
    }
    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

fn image(red: u8) -> Download {
    let img = image::RgbImage::from_pixel(500, 10, image::Rgb([red, 12, 240]));
    let mut data = std::io::Cursor::new(Vec::new());
    img.write_to(&mut data, image::ImageFormat::Png).unwrap();
    Download::Image(
        data.into_inner(),
        Validators {
            etag: Some("upstream".into()),
            modified: Some("yesterday".into()),
        },
    )
}

fn register(s: &Service, url: &str) -> String {
    s.register(url)
        .unwrap()
        .trim_start_matches("/media/art/qobuz/")
        .split('?')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn shares_source_and_variants_including_restart_and_variant_loss() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let id = register(&s, COVER);
    let jpeg = HeaderMap::new();
    let mut webp = HeaderMap::new();
    webp.insert(header::ACCEPT, "image/webp".parse().unwrap());
    fake.reply(image(100));
    let (a, b, c, d, e) = tokio::join!(
        s.serve(&id, 400, &jpeg),
        s.serve(&id, 1000, &jpeg),
        s.serve(&id, 400, &webp),
        s.serve(&id, 1000, &webp),
        s.serve(&id, 400, &jpeg)
    );
    assert_eq!(fake.count(), 1);
    assert_eq!(s.stats()["encodes"], 4);
    assert_eq!(a.headers()[header::ETAG], e.headers()[header::ETAG]);
    let tag = a.headers()[header::ETAG].clone();
    for (resp, width, mime) in [
        (a, 400, "image/jpeg"),
        (b, 500, "image/jpeg"),
        (c, 400, "image/webp"),
        (d, 500, "image/webp"),
    ] {
        assert_eq!(resp.headers()[header::CONTENT_TYPE], mime);
        let data = axum::body::to_bytes(resp.into_body(), MAX_BYTES)
            .await
            .unwrap();
        assert_eq!(image::load_from_memory(&data).unwrap().width(), width);
    }
    let revision = s.register(COVER).unwrap();
    assert!(revision.contains("?v="));
    assert_eq!(s.current(&id).unwrap(), revision);
    drop(s);
    let s = fake.open(&dir);
    assert_eq!(s.register(COVER).unwrap(), revision);
    assert_eq!(s.serve(&id, 400, &jpeg).await.headers()[header::ETAG], tag);
    assert_eq!(
        s.serve(&id, 1000, &webp).await.headers()[header::CONTENT_TYPE],
        "image/webp"
    );
    assert_eq!(s.stats()["encodes"], 0);
    drop(s);
    for entry in fs::read_dir(dir.path().join("variants")).unwrap() {
        fs::write(entry.unwrap().path(), b"corrupt").unwrap();
    }
    let s = fake.open(&dir);
    assert_eq!(s.serve(&id, 400, &jpeg).await.headers()[header::ETAG], tag);
    assert_eq!(s.stats()["encodes"], 1);
    assert_eq!(fake.count(), 1);
}

#[tokio::test]
async fn conditional_revalidation_stale_failure_and_hard_expiry() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let id = register(&s, PORTRAIT);
    fake.reply(image(42));
    let mut h = HeaderMap::new();
    let first = s.serve(&id, 400, &h).await;
    let tag = first.headers()[header::ETAG].to_str().unwrap();
    let revision = s.register(PORTRAIT);
    h.insert(
        header::IF_NONE_MATCH,
        format!("\"other\", W/{tag}").parse().unwrap(),
    );
    fake.now.store(7 * DAY - 10, Relaxed);
    let conditional = s.serve(&id, 400, &h).await;
    assert_eq!(conditional.status(), 304);
    assert_eq!(
        conditional.headers()[header::CACHE_CONTROL],
        "public, max-age=10"
    );
    assert_eq!(conditional.headers()[header::VARY], "Accept");
    assert_eq!(conditional.headers()[header::ETAG], tag);
    fake.now.store(7 * DAY, Relaxed);
    fake.reply(Download::Unchanged);
    assert_eq!(
        s.serve(&id, 400, &h).await.headers()[header::CACHE_CONTROL],
        "public, max-age=86400"
    );
    assert_eq!(
        fake.calls.lock().unwrap()[1].etag.as_deref(),
        Some("upstream")
    );
    fake.now.store(14 * DAY, Relaxed);
    let stale = s.serve(&id, 400, &h).await;
    assert_eq!(stale.status(), 304);
    assert_eq!(
        stale.headers()[header::CACHE_CONTROL],
        "no-cache, max-age=0, must-revalidate"
    );
    fake.reply(image(200));
    let changed = s.serve(&id, 400, &h).await;
    assert_eq!(changed.status(), 200);
    assert_ne!(changed.headers()[header::ETAG], tag);
    assert_ne!(s.register(PORTRAIT), revision);
    fake.now.fetch_add(MAX_AGE, Relaxed);
    h.insert(header::IF_NONE_MATCH, "*".parse().unwrap());
    assert_eq!(s.serve(&id, 400, &h).await.status(), 502);
}

#[tokio::test]
async fn unknown_missing_invalid_and_denied_never_validate() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let mut h = HeaderMap::new();
    h.insert(header::IF_NONE_MATCH, "*".parse().unwrap());
    assert_eq!(s.serve(&"a".repeat(64), 400, &h).await.status(), 404);
    assert_eq!(fake.count(), 0);
    let id = register(&s, COVER);
    fake.reply(Download::Image(
        b"bad image".to_vec(),
        Validators::default(),
    ));
    assert_eq!(s.serve(&id, 400, &h).await.status(), 502);
    fake.reply(Download::Missing);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(fake.count(), 2);
    fake.now.store(3600, Relaxed);
    fake.reply(image(1));
    assert_eq!(s.serve(&id, 400, &h).await.status(), 304);
    fake.now.fetch_add(30 * DAY, Relaxed);
    fake.reply(Download::Denied);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(fake.count(), 4);
    assert_eq!(s.current(&id).unwrap(), format!("/media/art/qobuz/{id}"));
    fake.now.fetch_add(300, Relaxed);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 502);
    assert_eq!(fake.count(), 5);
    let calls = fake.calls.lock().unwrap();
    assert!(calls[4].etag.is_none() && calls[4].modified.is_none());
}

#[tokio::test]
async fn denial_cooldown_survives_restart_and_only_blocks_the_same_source() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let id = register(&s, COVER);
    let h = HeaderMap::new();
    fake.reply(Download::Denied);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    drop(s);

    let s = fake.open(&dir);
    fake.now.store(299, Relaxed);
    assert_eq!(register(&s, COVER), id);
    assert_eq!(s.serve(&id, 1000, &h).await.status(), 404);
    assert_eq!(fake.count(), 1);
    let changed = register(&s, "https://static.qobuz.com/images/covers/new.jpg");
    fake.reply(image(42));
    assert_eq!(s.serve(&changed, 400, &h).await.status(), 200);

    fake.now.store(300, Relaxed);
    fake.reply(Download::Denied);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(fake.count(), 3);
    fake.now.store(600, Relaxed);
    fake.reply(image(73));
    let (a, b) = tokio::join!(s.serve(&id, 400, &h), s.serve(&id, 1000, &h));
    assert_eq!(a.status(), 200);
    assert_eq!(b.status(), 200);
    assert_eq!(fake.count(), 4);
}

#[test]
fn quota_recovery_and_egress_policy() {
    let dir = TempDir::new().unwrap();
    let limits = || Limits {
        disk: 10,
        ram: 5,
        mappings: 1,
    };
    let store = Store::open(dir.path(), limits(), 0).unwrap();
    let base = Url::parse(COVER).unwrap();
    for url in [
        "http://static.qobuz.com/x",
        "//127.0.0.1/x",
        "//evil.qobuz.com/x",
        "//secret@static.qobuz.com/x",
        "//static.qobuz.com:1234/x",
        "?sig=secret",
        "#fragment",
    ] {
        assert!(!download::trusted(&base.join(url).unwrap()));
    }
    assert!(
        crate::media::radio_input::checked_answers([
            "1.1.1.1:443".parse().unwrap(),
            "[::ffff:127.0.0.1]:443".parse().unwrap()
        ])
        .is_err()
    );
    let path = store.register(COVER, 0).unwrap();
    assert!(store.register(PORTRAIT, 0).is_none());
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        assert!(store.write(name, None, Bytes::from_static(b"aaaaa")));
    }
    assert!(store.read("a.jpg").is_none());
    assert_eq!(store.stats()["evictions"], 1);
    assert_eq!(store.stats()["diskBytes"], 10);
    assert_eq!(store.stats()["ramBytes"], 5);
    drop(store);
    let orphan = dir.path().join("variants/partial.tmp");
    fs::write(&orphan, b"bad").unwrap();
    let store = Store::open(dir.path(), limits(), 1).unwrap();
    assert!(!orphan.exists());
    assert_eq!(store.register(COVER, 1).unwrap(), path);
    assert!(store.register(PORTRAIT, MAX_AGE + 1).is_some());
}

#[tokio::test]
async fn shared_original_survives_portrait_replacement_and_jpeg_fallback_restarts() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let cover = register(&s, COVER);
    let artist = register(&s, PORTRAIT);
    let mut h = HeaderMap::new();
    fake.reply(image(10));
    fake.reply(image(10));
    let first = s.serve(&cover, 400, &h).await;
    let tag = first.headers()[header::ETAG].clone();
    assert_eq!(s.serve(&artist, 400, &h).await.headers()[header::ETAG], tag);
    assert_eq!(s.stats()["encodes"], 1);
    let hash = s.store.mapping(&cover, 0).unwrap().content.unwrap();
    let fallback = fallback_key(&variant_key(&hash, 400, ART_FORMAT_WEBP));
    let jpeg = axum::body::to_bytes(first.into_body(), MAX_BYTES)
        .await
        .unwrap();
    assert!(s.store.write(&fallback, Some(&hash), jpeg));
    fake.now.store(7 * DAY, Relaxed);
    fake.reply(image(45));
    assert_ne!(s.serve(&artist, 400, &h).await.headers()[header::ETAG], tag);
    drop(s);
    let s = fake.open(&dir);
    h.insert(header::ACCEPT, "image/webp".parse().unwrap());
    let response = s.serve(&cover, 400, &h).await;
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(response.headers()[header::ETAG], tag);
    assert_eq!(fake.count(), 3);
    assert_eq!(s.stats()["encodes"], 0);
}

#[tokio::test]
async fn missing_original_requires_unconditional_download_and_index_loss_fails_closed() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let id = register(&s, COVER);
    let mut h = HeaderMap::new();
    fake.reply(image(10));
    assert_eq!(s.serve(&id, 400, &h).await.status(), 200);
    let hash = s.store.mapping(&id, 0).unwrap().content.unwrap();
    drop(s);
    fs::remove_file(dir.path().join("originals").join(hash)).unwrap();
    let s = fake.open(&dir);
    h.insert(header::IF_NONE_MATCH, "*".parse().unwrap());
    assert_eq!(s.serve(&id, 400, &h).await.status(), 502);
    assert!(fake.calls.lock().unwrap()[1].etag.is_none());
    drop(s);
    fs::remove_file(dir.path().join("index.db")).unwrap();
    let s = fake.open(&dir);
    assert_eq!(s.serve(&id, 400, &h).await.status(), 404);
    assert_eq!(fake.count(), 2);
    assert_eq!(register(&s, COVER), id);
}

#[tokio::test]
async fn cancelling_the_first_waiter_does_not_cancel_the_download() {
    let dir = TempDir::new().unwrap();
    let fake = Arc::new(Fake::default());
    let s = fake.open(&dir);
    let id = register(&s, COVER);
    fake.reply(image(73));
    let held = s.network.acquire_many(4).await.unwrap();
    let h = HeaderMap::new();
    let mut first = Box::pin(s.serve(&id, 400, &h));
    assert!(futures_util::poll!(&mut first).is_pending());
    drop(first);
    let mut second = Box::pin(s.serve(&id, 1000, &h));
    assert!(futures_util::poll!(&mut second).is_pending());
    drop(held);
    assert_eq!(second.await.status(), 200);
    assert_eq!(fake.count(), 1);
    assert_eq!(s.stats()["joinedFlights"], 1);
}

#[test]
fn rejects_unsupported_and_oversized_sources_and_reuses_local_cache() {
    use crate::media::art::ArtCache;
    let mut data = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(8193, 1)
        .write_to(&mut data, image::ImageFormat::Png)
        .unwrap();
    assert!(!valid_image(data.get_ref()));
    assert!(!valid_image(&vec![0; MAX_BYTES + 1]));
    assert!(!valid_image(b"GIF89a"));
    let dir = TempDir::new().unwrap();
    let local = ArtCache::new(Some(dir.path().to_owned()));
    let Download::Image(raw, _) = image(42) else {
        unreachable!()
    };
    let encoded = local
        .get_or_build("local", 400, ART_FORMAT_JPEG, || {
            Some((raw, "image/png".into()))
        })
        .unwrap();
    assert!(local.exists_disk("local", 400, ART_FORMAT_JPEG));
    drop(local);
    let local = ArtCache::new(Some(dir.path().to_owned()));
    assert_eq!(
        local
            .get_or_build("local", 400, ART_FORMAT_JPEG, || None)
            .unwrap(),
        encoded
    );
}
