use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};

use crate::library::PlayContext;
use crate::queue::ZoneSnapshot;
use crate::radio::{
    RadioError, RadioRequest, RadioScope, RadioSeed, sources::shelf::MAX_SHELF_SEEDS,
};

use super::AppState;
use super::errors::{ApiError, ApiResult, parse_strict_json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadioBody {
    kind: String,
    id: String,
    #[serde(default = "default_radio_limit")]
    limit: usize,
    #[serde(default)]
    scope: RadioScope,
    #[serde(default)]
    candidate_album_ids: Vec<String>,
    #[serde(default)]
    candidate_artist_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationSummary {
    pub seed_kind: String,
    pub seed_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed_track_id: Option<String>,
    pub track_count: usize,
    pub source_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartRadioResponse {
    pub zone: ZoneSnapshot,
    pub station: StationSummary,
}

fn default_radio_limit() -> usize {
    crate::radio::DEFAULT_RADIO_LIMIT
}

fn parse_radio_request(body: Bytes) -> ApiResult<RadioRequest> {
    let req: RadioBody = parse_strict_json(&body)?;
    if !(1..=crate::radio::MAX_RADIO_LIMIT).contains(&req.limit) {
        return Err(ApiError::bad_request(format!(
            "limit must be between 1 and {}",
            crate::radio::MAX_RADIO_LIMIT
        )));
    }
    let id = req.id.trim().to_string();
    if id.is_empty() {
        return Err(ApiError::bad_request("radio seed id is required"));
    }
    let seed = match req.kind.trim().to_lowercase().as_str() {
        "track" => RadioSeed::Track { id },
        "album" => RadioSeed::Album { id },
        "artist" => RadioSeed::Artist { id },
        other => {
            return Err(ApiError::bad_request(format!(
                "invalid radio kind: {other} (expected track, album, or artist)"
            )));
        }
    };
    let candidate_album_ids: Vec<String> = req
        .candidate_album_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(MAX_SHELF_SEEDS)
        .collect();
    let candidate_artist_ids: Vec<String> = req
        .candidate_artist_ids
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(MAX_SHELF_SEEDS)
        .collect();
    if !candidate_album_ids.is_empty() && !candidate_artist_ids.is_empty() {
        return Err(ApiError::bad_request(
            "candidateAlbumIds and candidateArtistIds cannot both be specified",
        ));
    }
    Ok(RadioRequest {
        seed,
        limit: req.limit,
        scope: req.scope,
        candidate_album_ids,
        candidate_artist_ids,
        variation_seed: None,
    })
}

fn map_radio_error(err: RadioError) -> ApiError {
    match err {
        RadioError::SeedNotFound(msg) => ApiError::not_found("RADIO_SEED_NOT_FOUND", msg),
        RadioError::InvalidRequest(msg) => ApiError::bad_request(msg),
        RadioError::EmptyStation => ApiError::not_found(
            "RADIO_EMPTY",
            "no playable tracks available for radio station",
        ),
    }
}

pub async fn start_zone_radio(
    State(state): State<Arc<AppState>>,
    Path(zone_id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<StartRadioResponse>> {
    let req = parse_radio_request(body)?;
    let station = state
        .radio()
        .build_station(req)
        .await
        .map_err(map_radio_error)?;

    let track_count = station.tracks.len();
    let zone = state
        .manager
        .start_radio_queue(
            &zone_id,
            station.seed_track_id.as_deref(),
            station.tracks,
            PlayContext::Radio,
        )
        .await
        .map_err(ApiError::from)?;

    Ok(Json(StartRadioResponse {
        zone,
        station: StationSummary {
            seed_kind: station.seed_kind,
            seed_label: station.seed_label,
            seed_track_id: station.seed_track_id,
            track_count,
            source_counts: station.source_counts,
        },
    }))
}

pub async fn preview_radio(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<crate::radio::RadioStation>> {
    let req = parse_radio_request(body)?;
    let station = state
        .radio()
        .build_station(req)
        .await
        .map_err(map_radio_error)?;
    Ok(Json(station))
}
