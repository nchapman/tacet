use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Serialize;

use crate::library::Track;
use crate::radio::{RadioError, RadioRequest, RadioSeed};
use crate::recommend::{SimilarMode, unified::build_available_modes};

use super::AppState;
use super::errors::{ApiError, ApiResult};
use super::handlers_library::parse_page;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TrackSuggestions {
    tracks: Vec<Track>,
    effective_mode: SimilarMode,
    available_modes: Vec<&'static str>,
    fallback: bool,
}

pub(super) async fn track_suggestions(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<TrackSuggestions>> {
    let id = id.trim();
    if id.is_empty() {
        return Err(ApiError::bad_request("track id is required"));
    }
    let limit = parse_page(&query, 20, 50)?.0 as usize;
    let session = super::handlers_radio::RadioSession::capture(&st, false);
    let rec = st.recommend();
    let has_profile = rec.as_ref().is_some_and(|r| r.taste_profile().is_some());
    let has_qobuz = rec.as_ref().is_some_and(|r| r.connected_qobuz().is_some());
    let mode = match query.get("mode").map(|s| s.trim()) {
        None | Some("" | "auto") => {
            if has_profile {
                SimilarMode::Personalized
            } else {
                SimilarMode::Smart
            }
        }
        raw => SimilarMode::parse(raw).map_err(|_| {
            ApiError::bad_request("mode must be one of: auto, personalized, smart, qobuz")
        })?,
    };
    let similar = match rec {
        Some(rec) => rec.similar_tracks(id, limit, mode).await.items,
        None => Vec::new(),
    };
    let (tracks, fallback) = candidates(
        id,
        limit,
        mode,
        similar.into_iter().map(|item| item.track),
        async {
            Box::pin(st.radio().build_station(RadioRequest {
                seed: RadioSeed::Track { id: id.into() },
                // As in radio preview, leave room for the opener and filtered tracks.
                limit: limit + 5,
                scope: Default::default(),
                candidate_album_ids: vec![],
                candidate_artist_ids: vec![],
                variation_seed: None,
            }))
            .await
            .map(|station| station.tracks)
        },
    )
    .await;
    session.check(&st, &tracks)?;
    Ok(Json(TrackSuggestions {
        tracks,
        effective_mode: mode,
        available_modes: build_available_modes(has_profile, has_qobuz),
        fallback,
    }))
}

async fn candidates(
    seed: &str,
    limit: usize,
    mode: SimilarMode,
    similar: impl Iterator<Item = Track>,
    preview: impl Future<Output = Result<Vec<Track>, RadioError>>,
) -> (Vec<Track>, bool) {
    let mut seen = HashSet::new();
    let mut keep = |track: &Track| {
        !track.id.trim().is_empty() && track.id != seed && seen.insert(track.id.clone())
    };
    let tracks: Vec<_> = similar.filter(&mut keep).take(limit).collect();
    if !tracks.is_empty() || mode == SimilarMode::Qobuz {
        return (tracks, false);
    }
    // Suggestions are best effort: a missing seed or unavailable radio is an empty shelf.
    let tracks: Vec<_> = preview
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(keep)
        .take(limit)
        .collect();
    let fallback = !tracks.is_empty();
    (tracks, fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.to_string(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn track_suggestions_filter_before_fallback_and_limit() {
        let (tracks, fallback) = candidates(
            "seed",
            2,
            SimilarMode::Smart,
            [track("seed")].into_iter(),
            async { Ok(["seed", "", "b", "b", "a", "c"].map(track).to_vec()) },
        )
        .await;
        assert!(fallback);
        assert_eq!(
            tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
    }

    #[tokio::test]
    async fn track_suggestions_skip_preview_for_results_or_strict_provider() {
        for (mode, ids) in [
            (SimilarMode::Personalized, vec!["a"]),
            (SimilarMode::Qobuz, vec![]),
        ] {
            let (tracks, fallback) =
                candidates("seed", 20, mode, ids.iter().copied().map(track), async {
                    panic!("unexpected preview")
                })
                .await;
            assert!(!fallback);
            assert_eq!(tracks.len(), ids.len());
        }
    }

    #[tokio::test]
    async fn track_suggestions_preview_failure_is_empty() {
        let (tracks, fallback) =
            candidates("seed", 20, SimilarMode::Smart, std::iter::empty(), async {
                Err(RadioError::EmptyStation)
            })
            .await;
        assert!(!fallback);
        assert!(tracks.is_empty());
    }
}
