use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    extract::{Query, State},
};
use serde_json::{Value, json};

use super::AppState;
use crate::home_warmup::HOME_SHELF_LIMIT;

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
    if state.daily_picks().is_some() {
        add(
            "daily-picks",
            "Daily picks",
            "albums",
            &format!("/api/v2/daily-picks?limit={limit}"),
        );
    }
    if state.mixes().is_some() {
        add("mixes", "Today's mixes", "mixes", "/api/v2/mixes");
    }
    if connected && state.releases().is_some() {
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
    Json(json!({
        "libraryEmpty": status.albums == 0 && status.tracks == 0,
        "sections": sections
    }))
}
