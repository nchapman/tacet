//! Project only at the wire boundary. Persisted queues, histories, and cached
//! shelves carry stable IDs, not client origins or stale revision hints.
use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::QueueManager;

pub(super) fn project(manager: &QueueManager, data: &mut Value) {
    fn visit(manager: &QueueManager, data: &mut Value, known: &mut HashMap<String, String>) {
        let mut rewrite = |item: &mut Value| {
            if let Value::String(path) = item
                && !path.is_empty()
            {
                let projected = known
                    .entry(path.clone())
                    .or_insert_with(|| manager.project_artwork(path));
                path.clone_from(projected);
            }
        };
        match data {
            Value::Array(rows) => {
                for row in rows {
                    visit(manager, row, known);
                }
            }
            Value::Object(object) => {
                // Live station logos and an external renderer's unowned now
                // playing track aren't Qobuz catalog data.
                let external = object.get("source").is_some_and(|v| v == "radio")
                    || (object.get("id").is_some_and(|v| v == "")
                        && object.get("source").is_some_and(|v| v == ""));
                if !external && let Some(value) = object.get_mut("artworkUrl") {
                    rewrite(value);
                }
                if let Some(Value::Array(tiles)) = object.get_mut("mosaicArtworkUrls") {
                    for tile in tiles.iter_mut() {
                        rewrite(tile);
                    }
                    tiles.retain(|tile| tile.as_str().is_some_and(|v| !v.is_empty()));
                }
                for value in object
                    .values_mut()
                    .filter(|v| v.is_object() || v.is_array())
                {
                    visit(manager, value, known);
                }
            }
            _ => {}
        }
    }
    visit(manager, data, &mut HashMap::new());
}

// Axum's Json responses are already buffered. Leave streams, errors, player
// cookies and headers alone. Keep serde and index lookups off executor threads.
pub(super) async fn response(
    manager: Arc<QueueManager>,
    resp: Response,
    albums: bool,
    condition: Option<HeaderValue>,
) -> Response {
    let (mut parts, body) = resp.into_parts();
    let Ok(bytes) = to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let result = tokio::task::spawn_blocking(move || -> Result<_, serde_json::Error> {
        let mut bytes = bytes;
        if std::str::from_utf8(&bytes)
            .is_ok_and(|s| s.contains("\"artworkUrl\"") || s.contains("\"mosaicArtworkUrls\""))
        {
            let mut value = serde_json::from_slice(&bytes)?;
            project(&manager, &mut value);
            bytes = Bytes::from(serde_json::to_vec(&value)?);
        }
        let etag = albums.then(|| format!("\"{:x}\"", Sha256::digest(&bytes)));
        Ok((bytes, etag))
    })
    .await;
    let Ok(Ok((bytes, etag))) = result else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    if let Some(etag) = etag {
        parts
            .headers
            .insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
        if condition.is_some_and(|v| v == etag) {
            parts.status = StatusCode::NOT_MODIFIED;
            return Response::from_parts(parts, Body::empty());
        }
    }
    Response::from_parts(parts, Body::from(bytes))
}
