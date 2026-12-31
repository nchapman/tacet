use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use rand::Rng;
use serde::Deserialize;

use crate::library::{AlbumFilter, FacetFilter, SOURCE_LOCAL, SOURCE_QOBUZ, TrackFilter};

use super::AppState;
use super::errors::{ApiError, ApiResult, parse_strict_json};
use super::handlers_home::Edition;
use crate::home_warmup::Shelf;
use crate::releases::Feed;

pub(super) fn parse_page(
    q: &HashMap<String, String>,
    default_limit: i32,
    max_limit: i32,
) -> ApiResult<(i32, i32)> {
    let limit = match q.get("limit") {
        None => default_limit,
        Some(raw) => raw
            .parse::<i32>()
            .ok()
            .filter(|n| (1..=max_limit).contains(n))
            .ok_or_else(|| {
                ApiError::bad_request(format!("limit must be between 1 and {max_limit}"))
            })?,
    };
    let offset = match q.get("offset") {
        None => 0,
        Some(raw) => raw
            .parse::<i32>()
            .ok()
            .filter(|&n| n >= 0)
            .ok_or_else(|| ApiError::bad_request("offset must be a nonnegative integer"))?,
    };
    Ok((limit, offset))
}

// A misspelled filter must not silently return the entire collection.
pub(super) fn check_keys(query: &HashMap<String, String>, allowed: &[&str]) -> ApiResult<()> {
    if let Some(key) = query.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(ApiError::bad_request(format!(
            "unknown query parameter: {key}"
        )));
    }
    Ok(())
}

fn check_choice(query: &HashMap<String, String>, key: &str, values: &[&str]) -> ApiResult<()> {
    if let Some(value) = query.get(key)
        && !values.contains(&value.as_str())
    {
        return Err(ApiError::bad_request(format!(
            "{key} must be one of: {}",
            values.join(", ")
        )));
    }
    Ok(())
}

fn check_library_filters(query: &HashMap<String, String>, extra: &[&str]) -> ApiResult<()> {
    let mut keys = vec![
        "q",
        "source",
        "provider",
        "includeUnavailable",
        "limit",
        "offset",
    ];
    keys.extend_from_slice(extra);
    check_keys(query, &keys)?;
    check_choice(query, "source", &["all", "local", "remote"])?;
    check_choice(query, "includeUnavailable", &["true", "false"])
}

fn parse_days(q: &HashMap<String, String>, default: i32, max: i32) -> ApiResult<i32> {
    match q.get("days") {
        None => Ok(default),
        Some(raw) => raw
            .parse::<i32>()
            .ok()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| ApiError::bad_request(format!("days must be between 1 and {max}"))),
    }
}

fn discover_filters(q: &HashMap<String, String>) -> ApiResult<(Vec<i64>, bool)> {
    check_choice(q, "personalized", &["true", "false"])?;
    let personalized = q.get("personalized").is_none_or(|v| v == "true");
    let ids = q
        .get("genreIds")
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(|s| {
            s.trim()
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or_else(|| ApiError::bad_request("genreIds must contain positive integers"))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    Ok((ids, personalized))
}

// --- Library ---

pub async fn library_status(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::to_value(st.catalog.status()).unwrap_or_default())
}

pub async fn library_albums(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    check_library_filters(&qv, &["artist", "genre", "sort", "groupVersions"])?;
    check_choice(&qv, "sort", &["artist", "title", "year", "added", "plays"])?;
    check_choice(&qv, "groupVersions", &["true", "false"])?;
    let (limit, offset) = parse_page(&qv, 200, 500)?;
    let q = qv
        .get("q")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let sort = qv
        .get("sort")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let source_type = qv
        .get("source")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let provider = qv
        .get("provider")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let artist = qv
        .get("artist")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let genre = qv
        .get("genre")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let group_versions = qv.get("groupVersions").is_some_and(|v| v == "true");
    let include_unavailable = qv.get("includeUnavailable").is_some_and(|v| v == "true");

    let (items, total) = st.catalog.query_albums(&AlbumFilter {
        query: q,
        source_type,
        provider,
        artist,
        genre,
        sort,
        group_versions,
        include_unavailable,
        limit,
        offset,
    })?;

    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    }))
    .into_response())
}

pub async fn library_album(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut alb = st
        .catalog
        .album(&id)
        .ok_or_else(|| ApiError::not_found("ALBUM_NOT_FOUND", format!("album {id:?} not found")))?;

    // Best-effort enrich with cached Qobuz editorial metadata
    if let Some(ref qb) = st.qobuz
        && qb.is_connected()
    {
        let q_res = if alb.source == SOURCE_QOBUZ && !alb.external_id.is_empty() {
            qb.get_album(&alb.external_id).await.ok()
        } else if alb.source == SOURCE_LOCAL && !alb.artist.is_empty() && !alb.title.is_empty() {
            tokio::time::timeout(
                Duration::from_secs(3),
                qb.match_album(&alb.artist, &alb.title),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
        } else {
            None
        };
        if let Some(qa) = q_res {
            if alb.label.is_empty() {
                alb.label = qa.label;
            }
            if alb.description.is_empty() {
                alb.description = qa.description;
            }
            if alb.copyright.is_empty() {
                alb.copyright = qa.copyright;
            }
            if alb.release_date.is_empty() {
                alb.release_date = qa.release_date;
            }
            if alb.awards.is_empty() {
                alb.awards = qa.awards;
            }
            if alb.booklet_url.is_empty() {
                alb.booklet_url = qa.booklet_url;
            }
            if alb.credits.is_empty() {
                alb.credits = qa.credits;
            }
            if !qa.tracks.is_empty() {
                let explicit_by_qobuz: HashMap<i64, bool> = qa
                    .tracks
                    .iter()
                    .filter(|t| t.qobuz_track_id > 0 && t.explicit)
                    .map(|t| (t.qobuz_track_id, true))
                    .collect();
                let explicit_by_pos: HashMap<(i32, i32), bool> = qa
                    .tracks
                    .iter()
                    .filter(|t| t.explicit)
                    .map(|t| ((t.disc_number.max(1), t.track_number), true))
                    .collect();
                for tr in &mut alb.tracks {
                    if !tr.explicit
                        && (explicit_by_qobuz.contains_key(&tr.qobuz_track_id)
                            || explicit_by_pos
                                .contains_key(&(tr.disc_number.max(1), tr.track_number)))
                    {
                        tr.explicit = true;
                    }
                }
            }
        }
    }

    Ok(Json(serde_json::to_value(alb).unwrap_or_default()))
}

pub async fn set_primary_version(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let alb = st.catalog.set_primary_version(&id)?;
    Ok(Json(serde_json::to_value(alb).unwrap_or_default()))
}

pub async fn ungroup_version(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let alb = st.catalog.ungroup_version(&id)?;
    Ok(Json(serde_json::to_value(alb).unwrap_or_default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GroupVersionsReq {
    album_ids: Vec<String>,
}

pub async fn group_versions(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: GroupVersionsReq = parse_strict_json(&body)?;
    let group_id = st.catalog.group_versions(&req.album_ids)?;
    Ok(Json(serde_json::json!({ "versionGroupId": group_id })))
}

pub async fn library_tracks(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_library_filters(&qv, &["artist", "album", "albumId", "genre", "sort", "dir"])?;
    check_choice(
        &qv,
        "sort",
        &[
            "album", "title", "artist", "year", "added", "plays", "duration", "quality",
        ],
    )?;
    check_choice(&qv, "dir", &["asc", "desc"])?;
    let (limit, offset) = parse_page(&qv, 200, 1000)?;
    let (items, total) = st.catalog.query_tracks(&TrackFilter {
        query: qv.get("q").cloned().unwrap_or_default(),
        source_type: qv.get("source").cloned().unwrap_or_default(),
        provider: qv.get("provider").cloned().unwrap_or_default(),
        artist: qv.get("artist").cloned().unwrap_or_default(),
        album: qv.get("album").cloned().unwrap_or_default(),
        album_id: qv.get("albumId").cloned().unwrap_or_default(),
        genre: qv.get("genre").cloned().unwrap_or_default(),
        sort: qv.get("sort").cloned().unwrap_or_default(),
        sort_dir: qv.get("dir").cloned().unwrap_or_default(),
        include_unavailable: qv.get("includeUnavailable").is_some_and(|v| v == "true"),
        limit,
        offset,
    })?;
    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    })))
}

pub async fn library_artists(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_library_filters(&qv, &["genre"])?;
    let (limit, offset) = parse_page(&qv, 500, 1000)?;
    let (mut items, total) = st.catalog.list_artists(&FacetFilter {
        query: qv.get("q").cloned().unwrap_or_default(),
        source_type: qv.get("source").cloned().unwrap_or_default(),
        provider: qv.get("provider").cloned().unwrap_or_default(),
        genre: qv.get("genre").cloned().unwrap_or_default(),
        include_unavailable: qv.get("includeUnavailable").is_some_and(|v| v == "true"),
        limit,
        offset,
    })?;
    if let Some(ref qb) = st.qobuz {
        for a in &mut items {
            let p = qb.cached_artist_portrait(&a.name);
            if !p.is_empty() {
                a.artwork_url = p;
            }
        }
    }
    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    })))
}

pub async fn library_genres(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_library_filters(&qv, &[])?;
    let (limit, offset) = parse_page(&qv, 200, 500)?;
    let (items, total) = st.catalog.list_genres(&FacetFilter {
        query: qv.get("q").cloned().unwrap_or_default(),
        source_type: qv.get("source").cloned().unwrap_or_default(),
        provider: qv.get("provider").cloned().unwrap_or_default(),
        genre: String::new(),
        include_unavailable: qv.get("includeUnavailable").is_some_and(|v| v == "true"),
        limit,
        offset,
    })?;
    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    })))
}

/// Only project current library state onto the immutable daily selection.
pub async fn daily_picks(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let (limit, _) = parse_page(
        &qv,
        crate::dailypicks::DAILY_PICKS_DEFAULT_LIMIT as i32,
        crate::dailypicks::DAILY_PICKS_MAX_LIMIT as i32,
    )?;
    let edition = Edition::capture(&st);
    if let Some(svc) = st.daily_picks()
        && let Some(mut row) = if st
            .recommend()
            .is_some_and(|r| r.enabled() && r.engine().is_none())
        {
            svc.preview(limit as usize).await
        } else {
            Shelf::Picks.read(&st, || svc.cached(limit as usize)).await
        }
    {
        let items = &mut Arc::make_mut(&mut row).items;
        st.catalog.refresh_album_membership(items);
        // A missing local file cannot be played. Do not fill its slot from
        // farther down the ranking or hide streamable non-favorites.
        items.retain(|album| {
            album.in_library || album.source_type != crate::library::SOURCE_TYPE_LOCAL
        });
        if edition == Edition::capture(&st) {
            return Ok(edition.stamp(serde_json::json!(&*row)));
        }
    }
    let current = Edition::capture(&st);
    let empty = serde_json::json!({"date": current.date, "items": [], "signals": []});
    Ok(current.stamp(empty))
}

pub async fn list_mixes(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let edition = Edition::capture(&st);
    if let Some(svc) = st.mixes()
        && let Some(row) = Shelf::Mixes.read(&st, || svc.cached()).await
        && edition == Edition::capture(&st)
    {
        return Ok(edition.stamp(serde_json::json!(&*row)));
    }
    let current = Edition::capture(&st);
    let empty = serde_json::json!({"date": current.date, "mixes": []});
    Ok(current.stamp(empty))
}

pub async fn recent_releases(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    releases_response(st, &qv, Feed::NewReleases).await
}

pub async fn popular_releases(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    releases_response(st, &qv, Feed::Popular).await
}

async fn releases_response(
    st: Arc<AppState>,
    qv: &HashMap<String, String>,
    feed: Feed,
) -> ApiResult<Json<serde_json::Value>> {
    let (limit, _) = parse_page(
        qv,
        crate::releases::RELEASES_DEFAULT_LIMIT,
        crate::releases::RELEASES_MAX_LIMIT,
    )?;
    let edition = Edition::capture(&st);
    if let Some(svc) = st.releases()
        && let Some(mut row) = Shelf::Releases(feed)
            .read(&st, || svc.cached(feed, limit as usize))
            .await
    {
        st.catalog
            .refresh_album_membership(&mut Arc::make_mut(&mut row).items);
        if edition == Edition::capture(&st) {
            return Ok(edition.stamp(serde_json::json!(&*row)));
        }
    }
    Ok(Edition::capture(&st).stamp(serde_json::json!({"items": [], "updatedAt": ""})))
}

/// GET /api/v2/mixes/:id — one mix materialized into its tracklist via the radio engine.
///
/// The tracklist is cached per mix id, so preview, playback, and save all see the same
/// tracks.
pub async fn mix_detail(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let Some(svc) = st.mixes() else {
        return Err(ApiError::not_found(
            "mix_not_found",
            format!("mix {id} not found"),
        ));
    };
    let radio = st.radio();
    match svc.detail(&id, &radio).await {
        Ok(mut detail) => {
            for track in &mut Arc::make_mut(&mut detail).tracks {
                st.catalog.refresh_track_membership(track);
            }
            Ok(Json(serde_json::to_value(&*detail).map_err(|e| {
                ApiError::internal("serialize_error", e.to_string())
            })?))
        }
        Err(crate::mixes::MixError::NotFound(_)) => Err(ApiError::not_found(
            "mix_not_found",
            format!("mix {id} not found"),
        )),
        Err(e) => Err(ApiError::internal("mix_unavailable", e.to_string())),
    }
}

pub async fn heavy_rotation(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_keys(&qv, &["days", "limit"])?;
    let days = parse_days(&qv, 30, 365)?;
    let (limit, _) = parse_page(&qv, 20, 100)?;
    let items = st.catalog.heavy_rotation(days, limit)?;
    Ok(Json(serde_json::json!({ "days": days, "items": items })))
}

pub async fn recently_played(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let (limit, _) = parse_page(&qv, crate::home_warmup::HOME_SHELF_LIMIT as i32, 100)?;
    let items = st.catalog.recently_played_albums(limit as usize)?;
    st.repair_history_art(
        items
            .iter()
            .map(|a| (a.id.as_str(), a.artwork_url.as_str())),
    );
    Ok(Json(serde_json::json!({ "items": items })))
}

pub async fn library_history(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_keys(&qv, &["zoneId", "outcome", "limit", "offset"])?;
    let (limit, offset) = parse_page(&qv, 50, 200)?;
    let outcome = match qv
        .get("outcome")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(crate::library::PlayOutcome::parse(raw).ok_or_else(|| {
            ApiError::bad_request("outcome must be one of: completed, skipped, partial")
        })?),
        None => None,
    };
    let zone_id = qv.get("zoneId").map(|s| s.trim()).filter(|s| !s.is_empty());
    let (items, total) = st.catalog.play_history(limit, offset, outcome, zone_id)?;
    st.repair_history_art(
        items
            .iter()
            .map(|t| (t.album_id.as_str(), t.artwork_url.as_str())),
    );
    Ok(Json(serde_json::json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    })))
}

pub async fn library_stats(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_keys(&qv, &["days", "limit"])?;
    let days = parse_days(&qv, 90, 3650)?;
    let (limit, _) = parse_page(&qv, 20, 100)?;
    let stats = st.catalog.listening_stats(days, limit)?;
    Ok(Json(serde_json::to_value(stats).unwrap_or_default()))
}

pub async fn library_search(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<crate::library::UnifiedSearchResult>> {
    check_keys(&qv, &["q", "limit"])?;
    let (limit, _) = parse_page(&qv, 8, 50)?;
    let q = qv.get("q").map(|s| s.trim()).unwrap_or("");
    Ok(Json(st.catalog.unified_search(q, limit)?))
}

pub async fn library_rescan(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let wait = qv.get("wait").is_some_and(|v| v == "true" || v == "1");
    if wait {
        st.catalog.scan().await?;
        st.media.prewarm_art();
        st.prewarm_artists();
        st.trigger_enrichment();
        if let Some(rec) = st.recommend() {
            rec.refresh_taste_profile_if_stale();
        }
        return Ok((
            StatusCode::OK,
            Json(serde_json::to_value(st.catalog.status()).unwrap_or_default()),
        )
            .into_response());
    }
    let st_bg = Arc::clone(&st);
    tokio::spawn(async move {
        if st_bg.catalog.scan().await.is_ok() {
            st_bg.media.prewarm_art();
            st_bg.prewarm_artists();
            st_bg.trigger_enrichment();
            if let Some(rec) = st_bg.recommend() {
                rec.refresh_taste_profile_if_stale();
            }
        }
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::to_value(st.catalog.status()).unwrap_or_default()),
    )
        .into_response())
}

pub async fn library_enrichment_status(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    if let Some(worker) = st.enrichment() {
        return Json(serde_json::to_value(worker.status()).unwrap_or_default());
    }
    let stats = st.catalog.enrichment_stats().unwrap_or_default();
    let status = crate::resolver::EnrichmentStatus {
        enabled: false,
        running: false,
        stats,
        last_run_at: None,
        last_error: None,
    };
    Json(serde_json::to_value(status).unwrap_or_default())
}

pub async fn library_enrichment_run(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let Some(worker) = st.enrichment() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "enrichment_unavailable",
            "metadata enrichment worker is not enabled",
            false,
        ));
    };
    if !worker.enabled() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "enrichment_disabled",
            "metadata enrichment worker is disabled",
            false,
        ));
    }
    let retry_failed = qv
        .get("retryFailed")
        .is_some_and(|v| v == "true" || v == "1");
    let retry_unmatched = qv
        .get("retryUnmatched")
        .is_some_and(|v| v == "true" || v == "1");
    if retry_failed || retry_unmatched {
        let _ = st.catalog.reset_enrichment_for_retry(retry_unmatched);
    }
    worker.trigger();
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::to_value(worker.status()).unwrap_or_default()),
    )
        .into_response())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncReq {
    #[serde(default)]
    provider: String,
}

pub async fn library_sync(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Response> {
    let req: SyncReq = if body.is_empty() {
        SyncReq::default()
    } else {
        parse_strict_json(&body)?
    };
    let prov_raw = qv
        .get("provider")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&req.provider);
    let prov = if prov_raw.trim().is_empty() {
        "all".to_string()
    } else {
        prov_raw.trim().to_ascii_lowercase()
    };
    let wait = qv.get("wait").is_some_and(|v| v == "true" || v == "1");
    if wait {
        run_sync_for_provider(&st, &prov).await?;
        return Ok((
            StatusCode::OK,
            Json(serde_json::to_value(st.catalog.status()).unwrap_or_default()),
        )
            .into_response());
    }
    let st_bg = Arc::clone(&st);
    let prov_bg = prov.clone();
    tokio::spawn(async move {
        let _ = run_sync_for_provider(&st_bg, &prov_bg).await;
    });
    let mut status = st.catalog.status();
    status.scanning = true;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::to_value(status).unwrap_or_default()),
    )
        .into_response())
}

// Reconciliation deletes provider_state when the old mirror can't be trusted.
// This also catches a restart after upgrading to v0.20.0 without syncing.
// A successful empty collection is authoritative, not a reason to fetch again.
fn needs_qobuz_recovery(st: &AppState) -> bool {
    st.catalog.status().providers.iter().any(|p| {
        p.provider == SOURCE_QOBUZ
            && p.connected
            && (p.last_sync_at.is_none() || !p.last_error.is_empty())
    })
}

pub(super) fn register_qobuz_recovery(st: &Arc<AppState>) {
    use crate::warmup::{Outcome, Schedule, WarmTask};

    let Some(qb) = &st.qobuz else { return };
    let generation = qb.auth_gen();
    if !needs_qobuz_recovery(st) {
        return;
    }

    let weak = Arc::downgrade(st);
    st.jobs.add(WarmTask::new(
        "qobuz.recover-library",
        Schedule::Startup,
        move || Some(generation.to_string()),
        move || {
            let state = weak.upgrade();
            Box::pin(async move {
                let Some(st) = state else {
                    return (Outcome::Cancelled, 0);
                };
                // A manual sync may have completed during retry backoff.
                if !needs_qobuz_recovery(&st) {
                    return (Outcome::Unchanged, 0);
                }
                let Ok(key) = st.catalog.remote_sync_key(SOURCE_QOBUZ) else {
                    return (Outcome::Cancelled, 0);
                };
                if key.generation != generation {
                    return (Outcome::Cancelled, 0);
                }
                match start_qobuz_sync(&st, key, true).await {
                    Ok(()) => (
                        Outcome::Published,
                        st.catalog.status().remote_tracks as usize,
                    ),
                    Err(e) => {
                        tracing::warn!(error = %e.code, "startup Qobuz sync failed");
                        (Outcome::Failed, 0)
                    }
                }
            })
        },
    ));
}

// Register before returning from login so a client reacting to the new
// session can join the work. The shared producer survives HTTP cancellation.
fn start_qobuz_sync(
    st: &Arc<AppState>,
    key: crate::library::scanner::RemoteSyncKey,
    session_start: bool,
) -> impl Future<Output = ApiResult<()>> {
    let state = Arc::clone(st);
    let (_, result) = st.qobuz_sync.start(key, async move {
        let favorites = state.catalog.sync_remote_at(SOURCE_QOBUZ, key).await;
        // Login historically populated the independent playlist mirror even
        // if favorites failed. A normal failed library sync stops immediately.
        if favorites.is_ok() || session_start {
            if let Err(e) =
                super::handlers_playlists::sync_qobuz_playlists_inner(&state, key.generation).await
            {
                tracing::warn!(error = %e.code, "Qobuz playlist sync failed; keeping the previous mirror");
            }
            if state
                .qobuz
                .as_ref()
                .is_some_and(|qb| qb.auth_gen() != key.generation)
            {
                return Err(crate::qobuz::QobuzError::Unauthenticated.into());
            }
            state.prewarm_artists();
        }
        favorites?;
        state.trigger_enrichment();
        Ok(())
    });
    result
}

async fn sync_qobuz(st: &Arc<AppState>) -> ApiResult<()> {
    let key = st.catalog.remote_sync_key(SOURCE_QOBUZ)?;
    start_qobuz_sync(st, key, false).await
}

async fn run_sync_for_provider(st: &Arc<AppState>, prov: &str) -> ApiResult<()> {
    match prov {
        "all" => {
            if !st.catalog.roots().is_empty() {
                st.catalog.scan().await?;
                st.media.prewarm_art();
            }
            if st.qobuz.as_ref().is_some_and(|q| q.is_connected()) {
                match sync_qobuz(st).await {
                    Ok(()) => return Ok(()),
                    Err(e) if st.catalog.roots().is_empty() => return Err(e),
                    Err(e) => {
                        tracing::warn!(error = %e.code, "qobuz sync failed during library sync")
                    }
                }
            }
        }
        "local" => {
            st.catalog.scan().await?;
            st.media.prewarm_art();
            st.prewarm_artists();
        }
        SOURCE_QOBUZ => return sync_qobuz(st).await,
        other => {
            st.catalog.sync_remote(other).await?;
            st.prewarm_artists();
        }
    }
    st.trigger_enrichment();
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoteIdReq {
    #[serde(default)]
    provider: String,
    #[serde(alias = "id")]
    external_id: String,
}

pub async fn add_remote_album(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: RemoteIdReq = parse_strict_json(&body)?;
    let prov = if req.provider.is_empty() {
        SOURCE_QOBUZ
    } else {
        &req.provider
    };
    let alb = st.catalog.add_remote_album(prov, &req.external_id).await?;
    Ok(Json(serde_json::to_value(alb).unwrap_or_default()))
}

pub async fn remove_remote_album(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    st.catalog.remove_remote_album(SOURCE_QOBUZ, &id).await?;
    Ok(Json(serde_json::json!({ "removed": true, "id": id })))
}

pub async fn add_remote_track(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: RemoteIdReq = parse_strict_json(&body)?;
    let prov = if req.provider.is_empty() {
        SOURCE_QOBUZ
    } else {
        &req.provider
    };
    let tr = st.catalog.add_remote_track(prov, &req.external_id).await?;
    Ok(Json(serde_json::to_value(tr).unwrap_or_default()))
}

pub async fn remove_remote_track(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    st.catalog.remove_remote_track(SOURCE_QOBUZ, &id).await?;
    Ok(Json(serde_json::json!({ "removed": true, "id": id })))
}

// --- Qobuz ---

pub async fn qobuz_status(State(st): State<Arc<AppState>>) -> Json<serde_json::Value> {
    match &st.qobuz {
        Some(qb) => Json(serde_json::to_value(qb.status()).unwrap_or_default()),
        None => Json(serde_json::json!({
            "configured": false,
            "authenticated": false,
            "cacheEpoch": "",
            "maxFormatId": 27,
            "maxQuality": "flac_24_192",
        })),
    }
}

const OAUTH_STATE_COOKIE: &str = "tacet_oauth_state";

fn is_local_oauth_host(raw_host: &str) -> bool {
    let host_only = raw_host
        .strip_prefix('[')
        .and_then(|s| s.split(']').next())
        .unwrap_or_else(|| raw_host.split(':').next().unwrap_or(""));
    let low = host_only.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    if low == "localhost"
        || low.ends_with(".localhost")
        || low.ends_with(".local")
        || low.ends_with(".lan")
        || low.ends_with(".home")
        || low.ends_with(".home.arpa")
        || low.ends_with(".ts.net")
    {
        return true;
    }
    if let Ok(ip) = low.parse::<std::net::IpAddr>() {
        return ip.is_loopback() || crate::upnp::is_allowed_renderer_ip(ip);
    }
    false
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(s) = val.to_str() else { continue };
        for part in s.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            if k.trim() == name {
                return Some(v.trim());
            }
        }
    }
    None
}

pub async fn qobuz_oauth_start(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let pub_url = st
        .public_url
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let callback_base = if !pub_url.is_empty() {
        pub_url.trim_end_matches('/').to_string()
    } else {
        let host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("localhost:4320")
            .trim();
        if host.is_empty()
            || host
                .contains(|c: char| c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#'))
            || !is_local_oauth_host(host)
        {
            return Err(ApiError::bad_request(
                "invalid or non-local Host header (set --public-url for external hosts)",
            ));
        }
        let scheme = match headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
        {
            Some(p) if p.eq_ignore_ascii_case("https") => "https",
            _ => "http",
        };
        format!("{scheme}://{host}")
    };
    let mut state_bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut state_bytes);
    let state_tok = hex::encode(state_bytes);
    {
        let mut g = st.oauth_state.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|_, t| t.elapsed() < Duration::from_secs(600));
        if g.len() >= 64
            && let Some(oldest) = g.iter().min_by_key(|(_, t)| *t).map(|(k, _)| k.clone())
        {
            g.remove(&oldest);
        }
        g.insert(state_tok.clone(), Instant::now());
    }
    let callback = format!("{callback_base}/api/v2/qobuz/oauth/callback?state={state_tok}");
    let url = qb.oauth_url(&callback).await?;
    let parsed = url::Url::parse(&url).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "QOBUZ_ERROR",
            "invalid Qobuz OAuth redirect URL",
            true,
        )
    })?;
    if parsed.scheme() != "https" || parsed.host_str() != Some("www.qobuz.com") {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "QOBUZ_ERROR",
            "unexpected Qobuz OAuth redirect host",
            true,
        ));
    }

    let secure_attr = if callback_base.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{OAUTH_STATE_COOKIE}={state_tok}; HttpOnly; SameSite=Lax; Path=/api/v2/qobuz/oauth/callback; Max-Age=600{secure_attr}"
    );
    let mut resp = Redirect::to(&url).into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().append(header::SET_COOKIE, hv);
    }
    Ok(resp)
}

pub async fn qobuz_oauth_callback(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let cookie_state = extract_cookie(&headers, OAUTH_STATE_COOKIE).map(str::to_string);
    let query_state = qv
        .get("state")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    // Require BOTH the HttpOnly cookie and matching query state (works in web browsers,
    // iOS ASWebAuthenticationSession, and Android Custom Tabs) to prevent login CSRF.
    let effective_state = match (cookie_state, query_state) {
        (Some(c), Some(q)) if c == q => c,
        _ => String::new(),
    };
    let valid = !effective_state.is_empty() && {
        let mut g = st.oauth_state.lock().unwrap_or_else(|e| e.into_inner());
        g.remove(&effective_state)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(600))
    };
    if !valid {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "OAUTH_STATE_INVALID",
            "invalid or expired OAuth state",
            false,
        ));
    }
    let code = qv
        .get("code_autorisation")
        .or_else(|| qv.get("code"))
        .cloned()
        .unwrap_or_default();
    if code.trim().is_empty() {
        return Err(ApiError::bad_request("missing authorization code"));
    }
    let _guard = st.qobuz_playlist_lock.lock().await;
    let login = qb.prepare_exchange_oauth_code(&code).await.map_err(|e| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "QOBUZ_AUTH_FAILED",
            e.to_string(),
            false,
        )
    })?;
    finish_qobuz_login(&st, qb, login)?;

    let clear_cookie = format!(
        "{OAUTH_STATE_COOKIE}=; HttpOnly; SameSite=Lax; Path=/api/v2/qobuz/oauth/callback; Max-Age=0"
    );
    let mut resp = Redirect::to("/qobuz").into_response();
    if let Ok(hv) = HeaderValue::from_str(&clear_cookie) {
        resp.headers_mut().append(header::SET_COOKIE, hv);
    }
    Ok(resp)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QobuzLoginReq {
    #[serde(default)]
    email: String,
    #[serde(default)]
    password: String,
    #[serde(default, alias = "token")]
    auth_token: String,
    #[serde(default)]
    app_id: String,
    #[serde(default)]
    app_secret: String,
}

pub async fn qobuz_login(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let req: QobuzLoginReq = parse_strict_json(&body)?;
    let _guard = st.qobuz_playlist_lock.lock().await;
    if !req.app_id.trim().is_empty() || !req.app_secret.trim().is_empty() {
        qb.set_credentials(req.app_id.trim(), req.app_secret.trim(), "");
    }
    let login = if !req.auth_token.trim().is_empty() {
        qb.prepare_login_with_token(&req.auth_token).await?
    } else {
        qb.prepare_login(&req.email, &req.password).await?
    };
    let status = finish_qobuz_login(&st, qb, login)?;
    Ok(Json(serde_json::to_value(status).unwrap_or_default()))
}

fn finish_qobuz_login(
    st: &Arc<AppState>,
    qb: &crate::qobuz::Client,
    login: crate::qobuz::PersistedCredentials,
) -> ApiResult<crate::qobuz::Status> {
    let status = qb.commit_library_session(&st.catalog, Some(login))?;
    st.manager.broadcast("qobuz.status", &status);
    crate::home_warmup::invalidate(st.as_ref());
    st.manager.broadcast(
        "playlists.updated",
        &serde_json::json!({ "playlistId": "" }),
    );
    if let Ok(key) = st.catalog.remote_sync_key(SOURCE_QOBUZ) {
        drop(start_qobuz_sync(st, key, true));
    }
    Ok(status)
}

pub async fn qobuz_logout(State(st): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let _guard = st.qobuz_playlist_lock.lock().await;
    let status = qb.commit_library_session(&st.catalog, None)?;
    st.manager.broadcast(
        "playlists.updated",
        &serde_json::json!({ "playlistId": "" }),
    );
    st.manager.broadcast("qobuz.status", &status);
    crate::home_warmup::invalidate(st.as_ref());
    Ok(Json(serde_json::to_value(status).unwrap_or_default()))
}

pub async fn qobuz_search(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_keys(&qv, &["q", "limit", "offset"])?;
    let (limit, offset) = parse_page(&qv, 30, 100)?;
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let q = qv.get("q").cloned().unwrap_or_default();
    let (search, playlist_search) = tokio::join!(
        qb.search(&q, limit, offset),
        qb.search_public_playlists(&q, 12),
    );
    let mut res = search?;
    res.albums = st.catalog.prefer_local_albums(res.albums);
    res.tracks = st.catalog.prefer_local_tracks(res.tracks);
    // Playlist search rides along: a failure there (or an endpoint the Qobuz
    // account cannot reach) must not take down the whole search page.
    match playlist_search {
        Ok(playlists) => res.playlists = playlists,
        Err(err) => tracing::debug!("qobuz playlist search failed: {err}"),
    }
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

pub async fn qobuz_artist(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let (limit, _) = parse_page(&qv, 50, 200)?;
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let additional = qv
        .get("additionalOnly")
        .is_some_and(|v| v == "true" || v == "1");
    let id = qv
        .get("id")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|id| *id > 0);
    let name = qv.get("name").map(|s| s.trim()).unwrap_or_default();
    if id.is_none() && name.is_empty() {
        return Err(ApiError::bad_request(
            "id or name query parameter is required",
        ));
    }
    // Plain provider browsing can proceed without the catalog. Never
    // silently drop the exclusion filter when it was requested.
    let identity = if additional {
        Some(st.catalog.search_identity().map_err(|err| {
            tracing::warn!(%err, "artist catalog index unavailable");
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "CATALOG_UNAVAILABLE",
                "cannot exclude library matches while the catalog is unavailable",
                true,
            )
        })?)
    } else {
        None
    };
    let candidates = if identity.is_some() { 200 } else { limit };
    let id = id.or_else(|| identity.as_ref()?.artist_id(name));
    let mut detail = if let Some(id) = id {
        qb.get_artist(id, candidates).await?
    } else {
        qb.lookup_artist(name, candidates, additional).await?
    };
    if let Some(index) = identity {
        index.additional_albums(&mut detail.albums, limit as usize);
    } else {
        detail.albums = st.catalog.prefer_local_albums(detail.albums);
        detail.albums.truncate(limit as usize);
    }
    detail.tracks = st.catalog.prefer_local_tracks(detail.tracks);
    Ok(Json(serde_json::to_value(detail).unwrap_or_default()))
}

pub async fn qobuz_album(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let qb = st.qobuz.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "QOBUZ_UNAVAILABLE",
            "qobuz not configured",
            false,
        )
    })?;
    let mut alb = qb.get_album(&id).await?;
    if let Some(lib_alb) = st.catalog.album(&alb.id) {
        if !lib_alb.is_partial {
            alb.in_library = lib_alb.in_library;
            alb.version_group_id = lib_alb.version_group_id;
            alb.version_count = lib_alb.version_count;
            alb.is_primary = lib_alb.is_primary;
            alb.versions = lib_alb.versions;
            alb.added_at = lib_alb.added_at;
        }
        alb.play_count = lib_alb.play_count;
        let lib_tracks: HashMap<&str, &crate::library::Track> =
            lib_alb.tracks.iter().map(|t| (t.id.as_str(), t)).collect();
        for tr in &mut alb.tracks {
            if let Some(lt) = lib_tracks.get(tr.id.as_str()) {
                tr.in_library = lt.in_library;
                tr.saved_individually = lt.saved_individually;
                tr.play_count = lt.play_count;
                tr.last_played_at = lt.last_played_at;
            }
        }
    }
    Ok(Json(serde_json::to_value(alb).unwrap_or_default()))
}

// --- Discover ---

/// Editorial Discover fetches chain several Qobuz calls; bound them well below the client-wide
/// HTTP timeout so a slow recommendation path can't stall for tens of seconds.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(8);

pub async fn discover_feed(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_keys(&qv, &["genreIds", "personalized"])?;
    let (genre_ids, personalize) = discover_filters(&qv)?;
    let Some(qb) = st.qobuz.as_ref().filter(|q| q.is_connected()) else {
        return Ok(Json(serde_json::json!({
            "connected": false,
            "genres": [],
            "shelves": [],
        })));
    };
    let mut feed = match tokio::time::timeout(DISCOVER_TIMEOUT, qb.discover(&genre_ids)).await {
        Ok(res) => res?,
        Err(_) => {
            return Ok(Json(serde_json::json!({
                "connected": true,
                "genres": [],
                "shelves": [],
            })));
        }
    };
    for shelf in &mut feed.shelves {
        shelf.items = st
            .catalog
            .prefer_local_albums(std::mem::take(&mut shelf.items));
        if personalize && let Some(rec) = st.recommend() {
            rec.rerank_discover_albums(&mut shelf.items);
        }
    }
    Ok(Json(serde_json::json!({
        "connected": true,
        "genres": feed.genres,
        "shelves": feed.shelves,
    })))
}

pub async fn discover_shelf(
    State(st): State<Arc<AppState>>,
    Path(slug): Path<String>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    check_keys(&qv, &["genreIds", "personalized", "limit", "offset"])?;
    let (genre_ids, personalize) = discover_filters(&qv)?;
    let (limit, offset) = parse_page(&qv, 24, 100)?;
    let Some(qb) = st.qobuz.as_ref().filter(|q| q.is_connected()) else {
        return Ok(Json(serde_json::json!({
            "slug": slug,
            "title": "",
            "items": [],
            "limit": limit,
            "offset": offset,
            "hasMore": false,
        })));
    };
    let mut page = match tokio::time::timeout(
        DISCOVER_TIMEOUT,
        qb.discover_shelf(&slug, &genre_ids, limit, offset),
    )
    .await
    {
        Ok(res) => res?,
        Err(_) => {
            return Ok(Json(serde_json::json!({
                "slug": slug,
                "title": "",
                "items": [],
                "limit": limit,
                "offset": offset,
                "hasMore": false,
            })));
        }
    };
    page.items = st.catalog.prefer_local_albums(page.items);
    // Rerank paginated shelves on the same profile basis as the feed so page 1 and page 2 of a
    // shelf order consistently.
    if personalize && let Some(rec) = st.recommend() {
        rec.rerank_discover_albums(&mut page.items);
    }
    Ok(Json(serde_json::to_value(page).unwrap_or_default()))
}

pub async fn similar_albums(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let id = id.trim().to_string();
    if id.is_empty() {
        return Err(ApiError::bad_request("album id is required"));
    }
    let (limit, _) = parse_page(&qv, 12, 50)?;
    let mode = crate::recommend::SimilarMode::parse(qv.get("mode").map(String::as_str))
        .map_err(ApiError::bad_request)?;

    if let Some(rec) = st.recommend() {
        let resp = rec.similar_albums(&id, limit as usize, mode).await;
        let val = serde_json::to_value(resp)
            .map_err(|e| ApiError::internal("serialize_error", e.to_string()))?;
        return Ok(Json(val));
    }

    // Fallback when RecommendService is not attached (e.g. minimal unit-test AppState)
    let Some(qb) = st.qobuz.as_ref().filter(|q| q.is_connected()) else {
        return Ok(Json(serde_json::json!({ "items": [], "signals": [] })));
    };
    let qobuz_id = resolve_similar_qobuz_album_id(&st, qb, &id).await;
    if qobuz_id.is_empty() {
        return Ok(Json(serde_json::json!({ "items": [], "signals": [] })));
    }
    let items = match qb.similar_albums(&qobuz_id, limit).await {
        Ok(items) => st.catalog.prefer_local_albums(items),
        Err(crate::qobuz::QobuzError::NotFound) => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    Ok(Json(
        serde_json::json!({ "items": items, "signals": ["qobuz"] }),
    ))
}

async fn resolve_similar_qobuz_album_id(
    st: &AppState,
    qb: &crate::qobuz::Client,
    id: &str,
) -> String {
    if let Some(raw) = id.strip_prefix("qobuz:") {
        return raw.trim().to_string();
    }
    let Some(alb) = st.catalog.album(id) else {
        return String::new();
    };
    for v in &alb.versions {
        if let Some(raw) = v.id.strip_prefix("qobuz:") {
            return raw.trim().to_string();
        }
    }
    if qb.is_rate_limited() {
        return String::new();
    }
    let matched = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        qb.match_album(&alb.artist, &alb.title),
    )
    .await;
    match matched {
        Ok(Ok(m)) => {
            m.id.trim()
                .strip_prefix("qobuz:")
                .unwrap_or(m.id.trim())
                .to_string()
        }
        _ => String::new(),
    }
}

pub async fn similar_artists(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let raw_id = id.trim();
    let numeric = raw_id.strip_prefix("qobuz:").unwrap_or(raw_id);
    let artist_id: i64 = numeric
        .parse()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| ApiError::bad_request("invalid artist id"))?;
    let (limit, _) = parse_page(&qv, 12, 50)?;
    let Some(qb) = st.qobuz.as_ref().filter(|q| q.is_connected()) else {
        return Ok(Json(serde_json::json!({ "items": [] })));
    };
    let items = match qb.similar_artists(artist_id, limit).await {
        Ok(items) => items,
        Err(crate::qobuz::QobuzError::NotFound) => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    Ok(Json(serde_json::json!({ "items": items })))
}

pub async fn similar_artists_unified(
    State(st): State<Arc<AppState>>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let name = qv.get("name").map(|s| s.trim()).unwrap_or("");
    let qobuz_id = match qv
        .get("qobuzId")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let numeric = raw.strip_prefix("qobuz:").unwrap_or(raw);
            let parsed = numeric
                .parse::<i64>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| ApiError::bad_request("invalid qobuzId"))?;
            Some(parsed)
        }
        None => None,
    };
    if name.is_empty() && qobuz_id.is_none() {
        return Err(ApiError::bad_request("artist name or qobuzId is required"));
    }
    let (limit, _) = parse_page(&qv, 12, 50)?;
    let mode = crate::recommend::SimilarMode::parse(qv.get("mode").map(String::as_str))
        .map_err(ApiError::bad_request)?;
    let Some(rec) = st.recommend() else {
        return Ok(Json(serde_json::json!({ "items": [], "signals": [] })));
    };
    let resp = rec
        .similar_artists(name, qobuz_id, limit as usize, mode)
        .await;
    let val = serde_json::to_value(resp)
        .map_err(|e| ApiError::internal("serialize_error", e.to_string()))?;
    Ok(Json(val))
}

pub async fn similar_tracks_unified(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(qv): Query<HashMap<String, String>>,
) -> ApiResult<Json<serde_json::Value>> {
    let id = id.trim().to_string();
    if id.is_empty() {
        return Err(ApiError::bad_request("track id is required"));
    }
    let (limit, _) = parse_page(&qv, 16, 50)?;
    let mode = crate::recommend::SimilarMode::parse(qv.get("mode").map(String::as_str))
        .map_err(ApiError::bad_request)?;
    let Some(rec) = st.recommend() else {
        return Ok(Json(serde_json::json!({ "items": [], "signals": [] })));
    };
    let resp = rec.similar_tracks(&id, limit as usize, mode).await;
    let val = serde_json::to_value(resp)
        .map_err(|e| ApiError::internal("serialize_error", e.to_string()))?;
    Ok(Json(val))
}

pub async fn recommendations_status(
    State(st): State<Arc<AppState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let Some(rec) = st.recommend() else {
        return Ok(Json(serde_json::json!({
            "enabled": false,
            "variant": "mini",
            "approxSizeMb": 527,
            "bundleReady": false,
            "loaded": false,
            "loading": false,
            "downloading": false,
            "hasVibe": false,
            "hasAcarec": false,
        })));
    };
    Ok(Json(serde_json::to_value(rec.status()).unwrap_or_default()))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecommendationsConfigBody {
    pub enabled: bool,
    #[serde(default)]
    pub variant: Option<String>,
}

pub async fn recommendations_set_config(
    State(st): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let req: RecommendationsConfigBody = parse_strict_json(&body)?;
    let variant = match req.variant.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            Some(crate::recommend::BundleVariant::parse(raw).ok_or_else(|| {
                ApiError::bad_request("invalid variant: expected \"mini\", \"lite\", or \"full\"")
            })?)
        }
        _ => None,
    };
    let Some(rec) = st.recommend() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "recommendations_unavailable",
            "recommendation service is not initialized",
            true,
        ));
    };
    let status = rec.set_config(req.enabled, variant);
    Ok(Json(serde_json::to_value(status).unwrap_or_default()))
}
