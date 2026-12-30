//! Only typed provider reads can mint public art references. A persisted row,
//! including one submitted with a playlist, may look up a reference, never
//! supply a URL to register. The KV carries descriptors, not image bytes.
use std::sync::Arc;

use super::Client;
use crate::cache::Ttl;
use crate::library::{Album, Track};
use crate::media::MediaHandler;
use crate::qobuz::types::Artist;

const PREFIX: &str = "/media/art/qobuz/";

impl Client {
    pub(crate) fn attach_artwork(&self, media: &Arc<MediaHandler>) {
        *self.artwork.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(media));
    }

    pub(super) fn public_art(&self, url: String) -> String {
        if url.is_empty() {
            return url;
        }
        let handler = self
            .artwork
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(handler) = handler else {
            return String::new();
        };
        let Some(path) = handler.upgrade().and_then(|m| m.register_qobuz_art(&url)) else {
            return String::new();
        };
        let stable = path.split('?').next().unwrap_or_default();
        if let Some(kv) = &self.kv {
            let key = format!("public-art:v1:{stable}");
            if matches!(kv.get(&key), Ok(None)) {
                let _ = kv.set(&key, url.as_bytes(), Ttl::Never);
            }
        }
        stable.to_owned()
    }

    pub(crate) fn current_art(&self, path: &str) -> Option<String> {
        let stable = path.split('?').next()?;
        let id = stable.strip_prefix(PREFIX)?;
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let media = self
            .artwork
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()?
            .upgrade()?;
        media.current_qobuz_art(id).or_else(|| {
            // Recover an evicted/lost index entry only from a vetted descriptor.
            let raw = self
                .kv
                .as_ref()?
                .get(&format!("public-art:v1:{stable}"))
                .ok()??;
            let restored = media.register_qobuz_art(std::str::from_utf8(&raw).ok()?)?;
            (restored.split('?').next()? == stable).then_some(restored)
        })
    }

    pub(in crate::qobuz) fn public_track(&self, mut track: Track) -> Track {
        track.artwork_url = self.public_art(track.artwork_url);
        track
    }

    pub(in crate::qobuz) fn public_artist(&self, mut artist: Artist) -> Artist {
        artist.artwork_url = self.public_art(artist.artwork_url);
        artist
    }

    pub(in crate::qobuz) fn public_album(&self, mut album: Album) -> Album {
        let source = album.artwork_url;
        album.artwork_url = self.public_art(source.clone());
        for track in &mut album.tracks {
            track.artwork_url = if track.artwork_url == source {
                album.artwork_url.clone()
            } else {
                self.public_art(std::mem::take(&mut track.artwork_url))
            };
        }
        album
    }
}
