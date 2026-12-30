use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    extract::{Query, State},
};
use serde_json::{Value, json};

use super::AppState;
use crate::home_warmup::HOME_SHELF_LIMIT;
use chrono::Local;
use sha2::{Digest, Sha256};

/// A process-specific client namespace, not the durable server cache key.
/// Capture before reading a shelf: never label a late result with a new scope.
#[derive(PartialEq, Eq)]
pub(super) struct Edition {
    scope: String,
    enabled: bool,
    pub date: String,
    expires_at: String,
}

impl Edition {
    pub fn capture(st: &AppState) -> Self {
        let now = Local::now();
        let mut hash = Sha256::new().chain_update(st.home_nonce);
        if let Some(qb) = &st.qobuz {
            let status = qb.status();
            hash.update(status.cache_epoch);
            hash.update(status.auth_gen.to_be_bytes());
            hash.update([u8::from(status.authenticated)]);
        }
        let mut enabled = false;
        if let Some(rec) = st.recommend() {
            let (active, variant, engine) = rec.home_model();
            enabled = active;
            hash.update([u8::from(active)]);
            hash.update(variant.as_str());
            if let Some(engine) = engine {
                hash.update(&engine.model_version);
            }
        }
        Self {
            scope: hex::encode(hash.finalize()),
            enabled,
            date: now.date_naive().to_string(),
            expires_at: crate::warmup::next_midnight(now).to_rfc3339(),
        }
    }

    pub fn stamp(self, mut row: Value) -> Json<Value> {
        row["homeDate"] = self.date.into();
        row["homeScope"] = self.scope.into();
        row["homeExpiresAt"] = self.expires_at.into();
        Json(row)
    }
}

/// Only consult local status here. Each eligible section loads independently,
/// even while the recommendation model or a remote provider is warming up.
pub(super) async fn home(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let requested = |id: &str| {
        query
            .get("include")
            .is_some_and(|list| list.split(',').any(|item| item.trim() == id))
    };
    let edition = Edition::capture(&state);
    let enabled = edition.enabled;
    let status = state.catalog.status();
    let connected = state.qobuz.as_ref().is_some_and(|qb| qb.is_connected());
    let limit = HOME_SHELF_LIMIT;
    let mut sections = Vec::new();
    let mut add = |id: &str, title: &str, kind: &str, path: &str| {
        sections.push(json!({"id": id, "title": title, "kind": kind, "path": path}));
    };
    add(
        "recently-played",
        "Recently Played",
        "albums",
        &format!("/api/v2/library/recently-played?limit={limit}"),
    );
    add(
        "recently-added",
        "Recently Added",
        "albums",
        &format!("/api/v2/library/albums?sort=added&groupVersions=true&limit={limit}"),
    );
    if enabled && state.daily_picks().is_some() {
        add(
            "daily-picks",
            "Daily picks",
            "albums",
            &format!("/api/v2/daily-picks?limit={limit}"),
        );
    }
    if enabled && state.mixes().is_some() {
        add("mixes", "Today's mixes", "mixes", "/api/v2/mixes");
    }
    if enabled && connected && state.releases().is_some() {
        add(
            "new-releases",
            "New releases for you",
            "albums",
            &format!("/api/v2/releases/for-you?limit={limit}"),
        );
        add(
            "popular",
            "Popular picks for you",
            "albums",
            &format!("/api/v2/releases/popular?limit={limit}"),
        );
    }
    if requested("heavy-rotation") {
        add(
            "heavy-rotation",
            "Heavy Rotation",
            "albums",
            &format!("/api/v2/library/heavy-rotation?days=90&limit={limit}"),
        );
    }
    if connected && requested("discover") {
        add("discover", "Discover", "discover", "/api/v2/discover");
    }
    edition.stamp(json!({
        "libraryEmpty": status.albums == 0 && status.tracks == 0,
        "sections": sections
    }))
}
