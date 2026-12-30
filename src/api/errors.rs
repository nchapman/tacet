use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::library::LibraryError;
use crate::player::PlayerError;
use crate::qobuz::QobuzError;
use crate::queue::QueueError;
use crate::upnp::UpnpError;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl ApiError {
    pub fn new(
        status: StatusCode,
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            retryable,
        }
    }

    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "INVALID_REQUEST", msg, false)
    }

    pub fn not_found(code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, msg, false)
    }

    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "UNAUTHORIZED", msg, false)
    }

    pub(super) fn zone_private() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "ZONE_PRIVATE",
            "private zone control requires the host machine or a matching player token",
            false,
        )
    }

    pub fn internal(code: impl Into<String>, msg: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, code, msg, true)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let env = ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message,
                retryable: self.retryable,
                details: None,
            },
        };
        (self.status, Json(env)).into_response()
    }
}

/// Axum's extractors and method router can reject a request before a handler
/// returns an ApiError. Don't echo arbitrary rejection text (or request data).
pub(super) fn normalize_error(mut response: Response) -> Response {
    let status = response.status();
    if !(status.is_client_error() || status.is_server_error())
        || response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        return response;
    }
    let code = match status {
        StatusCode::NOT_FOUND => "NOT_FOUND",
        StatusCode::METHOD_NOT_ALLOWED => "METHOD_NOT_ALLOWED",
        StatusCode::PAYLOAD_TOO_LARGE => "PAYLOAD_TOO_LARGE",
        StatusCode::UNSUPPORTED_MEDIA_TYPE => "UNSUPPORTED_MEDIA_TYPE",
        _ if status.is_server_error() => "INTERNAL_ERROR",
        _ => "INVALID_REQUEST",
    };
    let message = status.canonical_reason().unwrap_or("request failed");
    let error = ApiError::new(status, code, message, status.is_server_error()).into_response();
    // Keep Allow, challenges and any other protocol headers, not the old body's length.
    response.headers_mut().remove(header::CONTENT_LENGTH);
    response.headers_mut().extend(error.headers().clone());
    *response.body_mut() = error.into_body();
    response
}

impl From<QueueError> for ApiError {
    fn from(e: QueueError) -> Self {
        match e {
            QueueError::ZoneNotFound(id) => {
                ApiError::not_found("ZONE_NOT_FOUND", format!("zone {id:?} not found"))
            }
            QueueError::InvalidIndex => ApiError::bad_request("invalid queue index"),
            QueueError::InvalidArgument(m) => ApiError::bad_request(m),
            QueueError::EmptyQueue => {
                ApiError::new(StatusCode::CONFLICT, "QUEUE_EMPTY", "queue is empty", false)
            }
            QueueError::EndOfQueue => {
                ApiError::new(StatusCode::CONFLICT, "END_OF_QUEUE", "end of queue", false)
            }
            QueueError::CapabilityUnsupported(m) => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "CAPABILITY_UNSUPPORTED",
                m,
                false,
            ),
            QueueError::PlaybackBlocked => PlayerError::PlaybackBlocked.into(),
            QueueError::QueueAppliedPlaybackFailed(_) => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "QUEUE_APPLIED_PLAYBACK_FAILED",
                e.to_string(),
                false,
            ),
            QueueError::Renderer(m) => {
                ApiError::new(StatusCode::BAD_GATEWAY, "RENDERER_ERROR", m, true)
            }
            QueueError::Store(m) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "STORE_ERROR", m, true)
            }
        }
    }
}

impl From<PlayerError> for ApiError {
    fn from(e: PlayerError) -> Self {
        match e {
            PlayerError::NotFound(id) => {
                ApiError::not_found("PLAYER_NOT_FOUND", format!("player {id:?} not found"))
            }
            PlayerError::Unauthorized => ApiError::unauthorized("invalid player token"),
            PlayerError::Disconnected => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "RENDERER_UNREACHABLE",
                e.to_string(),
                true,
            ),
            PlayerError::CommandTimeout => ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "PLAYER_TIMEOUT",
                e.to_string(),
                true,
            ),
            PlayerError::PlaybackBlocked => ApiError::new(
                StatusCode::CONFLICT,
                "PLAYBACK_BLOCKED",
                e.to_string(),
                false,
            ),
            PlayerError::Invalid(m) => ApiError::bad_request(m),
        }
    }
}

impl From<LibraryError> for ApiError {
    fn from(e: LibraryError) -> Self {
        match e {
            LibraryError::NotFound => ApiError::not_found("NOT_FOUND", "resource not found"),
            LibraryError::ProviderNotFound(p) => {
                ApiError::not_found("PROVIDER_NOT_FOUND", format!("provider {p:?} not found"))
            }
            LibraryError::ProviderOffline(p) => ApiError::new(
                StatusCode::UNAUTHORIZED,
                "PROVIDER_OFFLINE",
                format!("provider {p:?} is not connected"),
                false,
            ),
            LibraryError::SyncSuperseded => ApiError::new(
                StatusCode::CONFLICT,
                "SYNC_SUPERSEDED",
                "favorites changed during library sync",
                true,
            ),
            LibraryError::InvalidArgument(m) => ApiError::bad_request(m),
            other => {
                tracing::error!(error = %other, "library operation failed");
                ApiError::internal("LIBRARY_ERROR", "library operation failed")
            }
        }
    }
}

impl From<QobuzError> for ApiError {
    fn from(e: QobuzError) -> Self {
        match e {
            QobuzError::Unauthenticated => ApiError::new(
                StatusCode::UNAUTHORIZED,
                "QOBUZ_UNAUTHENTICATED",
                "qobuz is not authenticated",
                false,
            ),
            QobuzError::RateLimited => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "RATE_LIMITED",
                "qobuz rate limit reached; try again shortly",
                true,
            ),
            QobuzError::NotFound => ApiError::not_found("NOT_FOUND", "qobuz resource not found"),
            QobuzError::InvalidQuality => ApiError::bad_request(e.to_string()),
            QobuzError::Http(err) => {
                // Strip query params so credentials/tokens/signatures never leak to clients or logs.
                let safe = err.without_url();
                tracing::warn!(error = %safe, "qobuz upstream HTTP error");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "QOBUZ_ERROR",
                    "qobuz upstream request failed",
                    true,
                )
            }
            other => {
                tracing::warn!(error = %other, "qobuz error");
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "QOBUZ_ERROR",
                    "qobuz request failed",
                    true,
                )
            }
        }
    }
}

impl From<UpnpError> for ApiError {
    fn from(e: UpnpError) -> Self {
        match e {
            UpnpError::InvalidRendererUrl(m) => ApiError::bad_request(m),
            other => ApiError::new(
                StatusCode::BAD_GATEWAY,
                "UPNP_ERROR",
                other.to_string(),
                true,
            ),
        }
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;

pub fn parse_strict_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> ApiResult<T> {
    serde_json::from_slice(bytes).map_err(|e| ApiError::bad_request(format!("invalid JSON: {e}")))
}
