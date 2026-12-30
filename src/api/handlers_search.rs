use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::Serialize;

use super::AppState;
use super::errors::{ApiError, ApiResult};
use super::handlers_library::{check_keys, parse_page};
use crate::library::{Catalog, UnifiedSearchResult, normalize_isrc};
use crate::qobuz::{Client, SearchResult};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    library: UnifiedSearchResult,
    remote: Option<SearchResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_error: Option<String>,
}

pub async fn search(
    State(st): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> ApiResult<Json<SearchResponse>> {
    check_keys(&params, &["q", "tier", "limit"])?;
    let tier = params.get("tier").map(String::as_str).unwrap_or("all");
    if !matches!(tier, "library" | "all") {
        return Err(ApiError::bad_request("tier must be library or all"));
    }
    let query = params.get("q").map(|s| s.trim()).unwrap_or_default();
    let (limit, _) = parse_page(&params, 8, 50)?;
    let mut response = SearchResponse {
        library: st.catalog.unified_search(query, limit)?,
        remote: None,
        remote_error: None,
    };
    if tier == "all"
        && !query.is_empty()
        && let Some(qb) = st.qobuz.as_ref().filter(|qb| qb.is_connected())
    {
        match additional_results(&st.catalog, qb, query, limit as usize).await {
            Ok(remote) => response.remote = Some(remote),
            Err(err) => response.remote_error = Some(err.message),
        }
    }
    Ok(Json(response))
}

async fn additional_results(
    catalog: &Catalog,
    qb: &Client,
    query: &str,
    limit: usize,
) -> ApiResult<SearchResult> {
    // Use the provider's candidate windows rather than asking for just the
    // display limit. A failed secondary playlist search is non-fatal.
    let (result, playlists) = tokio::join!(
        qb.search(query, 100, 0),
        qb.search_public_playlists(query, 50)
    );
    let mut remote = result?;
    let index = catalog.search_identity()?;
    let mut artists = HashSet::new();
    remote
        .artists
        .retain(|a| artists.insert(a.id) && !index.artist(a.id, &a.name));
    remote.artists.truncate(limit);
    index.additional_albums(&mut remote.albums, limit);
    let mut tracks = HashSet::new();
    let mut isrcs = HashSet::new();
    remote.tracks.retain(|t| {
        let isrc = normalize_isrc(&t.isrc);
        t.available
            && tracks.insert(t.id.clone())
            && !index.track(t, &isrc)
            && (isrc.is_empty() || isrcs.insert(isrc))
    });
    remote.tracks.truncate(limit);
    if let Ok(mut playlists) = playlists {
        let mut ids = catalog.qobuz_playlist_ids()?;
        playlists.retain(|p| ids.insert(p.playlist_id));
        playlists.truncate(limit);
        remote.playlists = playlists;
    }
    Ok(remote)
}
