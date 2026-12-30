use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use bytes::Bytes;

use super::qobuz_art::Service;
use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer, images::Image};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, Rgba};
use sha2::{Digest, Sha256};

pub const ART_SIZE_SMALL: u32 = 400;
pub const ART_SIZE_LARGE: u32 = 1000;
const ART_JPEG_QUALITY: u8 = 80;
const MAX_ART_DIMENSION: u32 = 8192;
const MAX_ART_PIXELS: u64 = 40_000_000;
pub(super) const DEFAULT_RAM_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtFormat {
    pub ext: &'static str,
    pub mime: &'static str,
}

pub const ART_FORMAT_JPEG: ArtFormat = ArtFormat {
    ext: "jpg",
    mime: "image/jpeg",
};
pub const ART_FORMAT_WEBP: ArtFormat = ArtFormat {
    ext: "webp",
    mime: "image/webp",
};

#[derive(Debug, Clone, Default)]
pub struct ArtEncoders {
    pub cwebp_path: Option<PathBuf>,
    pub cjpeg_path: Option<PathBuf>,
}

static ART_ENC: OnceLock<ArtEncoders> = OnceLock::new();

pub fn detect_art_encoders() -> &'static ArtEncoders {
    ART_ENC.get_or_init(|| {
        let cwebp_path = which_bin("cwebp");
        let mut cjpeg_path = None;
        for cand in [
            "/opt/homebrew/opt/mozjpeg/bin/cjpeg",
            "/usr/local/opt/mozjpeg/bin/cjpeg",
        ] {
            let p = PathBuf::from(cand);
            if p.is_file() {
                cjpeg_path = Some(p);
                break;
            }
        }
        if cjpeg_path.is_none() {
            cjpeg_path = which_bin("cjpeg");
        }
        ArtEncoders {
            cwebp_path,
            cjpeg_path,
        }
    })
}

fn which_bin(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(name);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

/// Reports whether an HTTP `Accept` header explicitly advertises `image/webp`
/// (never matching bare `*/*` so UPnP/DLNA renderers always receive JPEG).
pub fn accepts_webp(accept: &str) -> bool {
    for part in accept.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (media_type, params) = part
            .split_once(';')
            .map(|(m, p)| (m.trim(), p))
            .unwrap_or((part, ""));
        if !media_type.eq_ignore_ascii_case("image/webp") {
            continue;
        }
        let zero_q = params.split(';').any(|p| {
            p.trim().split_once('=').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("q")
                    && v.trim().parse::<f64>().is_ok_and(|q| q <= 0.0)
            })
        });
        return !zero_q;
    }
    false
}

pub fn parse_art_bucket(raw: Option<&str>) -> u32 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return ART_SIZE_LARGE;
    };
    match s.parse::<u32>() {
        Ok(w) if w > 0 && w <= 500 => ART_SIZE_SMALL,
        _ => ART_SIZE_LARGE,
    }
}

pub fn is_art_hash(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn hash_art_key(s: &str) -> String {
    let sum = Sha256::digest(s.as_bytes());
    hex::encode(&sum[..8])
}

/// Byte-budgeted LRU shared by local and remote variants, also usable when
/// disk persistence is unavailable. Cloned Bytes remain safe during eviction.
pub(super) struct HotCache {
    entries: HashMap<String, (Bytes, u64)>,
    pub used: u64,
    pub limit: u64,
    tick: u64,
}

impl HotCache {
    pub fn new(limit: u64) -> Self {
        Self {
            entries: HashMap::new(),
            used: 0,
            limit,
            tick: 0,
        }
    }

    pub fn get(&mut self, name: &str) -> Option<Bytes> {
        let (data, tick) = self.entries.get_mut(name)?;
        self.tick += 1;
        *tick = self.tick;
        Some(data.clone())
    }

    pub fn remove(&mut self, name: &str) {
        if let Some((data, _)) = self.entries.remove(name) {
            self.used -= data.len() as u64;
        }
    }

    pub fn put(&mut self, name: &str, data: Bytes) {
        let size = data.len() as u64;
        if size > self.limit {
            return;
        }
        self.remove(name);
        while self.used > self.limit - size {
            let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, tick))| tick)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.remove(&key);
        }
        self.tick += 1;
        self.used += size;
        self.entries.insert(name.to_owned(), (data, self.tick));
    }
}

pub struct ArtCache {
    dir: Option<PathBuf>,
    pub(super) service: Option<Arc<Service>>,
    fallback: Mutex<HotCache>,
}

impl ArtCache {
    pub fn new(dir: Option<PathBuf>) -> Arc<Self> {
        let service = dir.as_deref().and_then(Service::open);
        Arc::new(Self {
            dir,
            service,
            fallback: Mutex::new(HotCache::new(DEFAULT_RAM_BYTES)),
        })
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn preferred_format(&self) -> ArtFormat {
        if detect_art_encoders().cwebp_path.is_some() {
            ART_FORMAT_WEBP
        } else {
            ART_FORMAT_JPEG
        }
    }

    fn local_key(key: &str, size: u32, fmt: ArtFormat) -> String {
        format!("local-{}-{size}-v1.{}", hash_art_key(key), fmt.ext)
    }

    pub fn exists_disk(&self, key: &str, size: u32, fmt: ArtFormat) -> bool {
        self.dir.as_ref().is_some_and(|d| {
            d.join("variants")
                .join(Self::local_key(key, size, fmt))
                .is_file()
        })
    }

    pub fn get_or_build<F>(
        &self,
        key: &str,
        size: u32,
        fmt: ArtFormat,
        loader: F,
    ) -> Option<(Vec<u8>, &'static str)>
    where
        F: FnOnce() -> Option<(Vec<u8>, String)>,
    {
        let cache_key = Self::local_key(key, size, fmt);
        let data = match &self.service {
            Some(service) => service.store.read(&cache_key),
            None => self
                .fallback
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&cache_key),
        };
        if let Some(data) = data {
            return Some((data.to_vec(), fmt.mime));
        }

        let (raw, _) = loader()?;
        let (encoded, out_mime) = resize_and_encode(&raw, size, fmt)?;
        let actual = if out_mime == ART_FORMAT_WEBP.mime {
            ART_FORMAT_WEBP
        } else {
            ART_FORMAT_JPEG
        };
        let actual_key = Self::local_key(key, size, actual);
        if let Some(service) = &self.service {
            service
                .store
                .write(&actual_key, None, encoded.clone().into());
        } else {
            self.fallback
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .put(&actual_key, encoded.clone().into());
        }
        Some((encoded, out_mime))
    }
}

pub(super) fn decode(raw: &[u8]) -> Option<DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ART_DIMENSION);
    limits.max_image_height = Some(MAX_ART_DIMENSION);
    limits.max_alloc = Some(192 << 20);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w as u64 * h as u64 > MAX_ART_PIXELS || decoder.total_bytes() > 192 << 20
    {
        return None;
    }
    DynamicImage::from_decoder(decoder).ok()
}

pub fn resize_and_encode(
    raw: &[u8],
    max_dim: u32,
    fmt: ArtFormat,
) -> Option<(Vec<u8>, &'static str)> {
    let img = decode(raw)?;
    let (w, h) = (img.width(), img.height());
    let (dst_w, dst_h) = fit_dimensions(w, h, max_dim);

    let resized_rgba = if dst_w != w || dst_h != h {
        let src_rgba = img.into_rgba8();
        let mut dst = Image::new(dst_w, dst_h, fast_image_resize::PixelType::U8x4);
        let mut resizer = Resizer::new();
        let opts = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
        resizer.resize(&src_rgba, &mut dst, &opts).ok()?;
        image::RgbaImage::from_raw(dst_w, dst_h, dst.into_vec())?
    } else {
        img.into_rgba8()
    };

    // Flatten alpha onto dark background (#09090b)
    let mut rgb = image::RgbImage::new(dst_w, dst_h);
    for (x, y, Rgba([r, g, b, a])) in resized_rgba.enumerate_pixels() {
        let alpha = (*a as u32) * 255 / 255;
        let inv = 255 - alpha;
        let out_r = ((*r as u32 * alpha + 9 * inv) / 255) as u8;
        let out_g = ((*g as u32 * alpha + 9 * inv) / 255) as u8;
        let out_b = ((*b as u32 * alpha + 11 * inv) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([out_r, out_g, out_b]));
    }

    let dyn_img = DynamicImage::ImageRgb8(rgb);
    if fmt == ART_FORMAT_WEBP {
        let mut out = Vec::new();
        if dyn_img
            .write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
            .is_ok()
            && !out.is_empty()
        {
            return Some((out, ART_FORMAT_WEBP.mime));
        }
    }

    let mut out = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut out, ART_JPEG_QUALITY);
    enc.encode_image(&dyn_img).ok()?;
    Some((out, ART_FORMAT_JPEG.mime))
}

fn fit_dimensions(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
    let max_side = w.max(h);
    if max_side <= max_dim {
        return (w, h);
    }
    let scale = max_dim as f64 / max_side as f64;
    let nw = ((w as f64 * scale).round() as u32).max(1);
    let nh = ((h as f64 * scale).round() as u32).max(1);
    (nw, nh)
}
