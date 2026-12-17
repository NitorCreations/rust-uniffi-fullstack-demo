//! API error type and its JSON response.

use api_types::{ErrorResponse, ValidationError};
use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// Seconds a client waits before retrying after a transient database failure.
const DATABASE_RETRY_AFTER_SECONDS: &str = "1";
/// `query_canceled` (statement timeout), `lock_not_available`, `serialization_failure`, `deadlock_detected`,
/// `too_many_connections`, and `admin_shutdown`.
const TRANSIENT_SQLSTATES: [&str; 6] = ["57014", "55P03", "40001", "40P01", "53300", "57P01"];

/// Response extension marking a Postgres pool acquire timeout for telemetry accounting.
#[derive(Clone, Copy)]
pub(crate) struct PoolAcquireTimeoutMarker;

/// Response extension naming the kind of a failure for the request log. Clients never see it.
#[derive(Clone, Copy)]
pub(crate) struct FailureKind(pub(crate) &'static str);

/// Errors returned by handlers.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// Request failed validation.
    #[error(transparent)]
    Validation(#[from] ValidationError),
    /// The upload is not a well-formed multipart request or its parts are missing or unexpected.
    #[error("{0}")]
    InvalidMultipart(&'static str),
    /// A change listing token was malformed.
    #[error("invalid change token")]
    InvalidChangeToken,
    /// The export format is missing or not one of geojson, gpx, or csv.
    #[error("invalid export format: expected geojson, gpx, or csv")]
    InvalidExportFormat,
    /// A change listing token is older than the deletion retention, so the client must list everything.
    #[error("change token expired, list all entries again")]
    ChangesExpired,
    /// The page size, owner-scoped continuation, or a listing filter was invalid.
    #[error("invalid entry page cursor, limit, or filter")]
    InvalidPage,
    /// An account write would exceed its entry, stored content, or outstanding receipt quota.
    #[error("account storage quota reached")]
    AccountQuota,
    /// The entry ID in the path is invalid.
    #[error("invalid entry ID: expected a UUID")]
    InvalidEntryId,
    /// A multipart part did not contain valid entry metadata.
    #[error("{0}")]
    InvalidMetadata(&'static str),
    /// A multipart request or part exceeds its byte limit.
    #[error("{0}")]
    PayloadTooLarge(&'static str),
    /// An entry write or one of its parts has an unsupported media type.
    #[error("{0}")]
    UnsupportedEntryWriteMediaType(&'static str),
    /// The upload did not finish in time, or stopped sending data for too long.
    #[error("{0}")]
    UploadTimeout(&'static str),
    /// The server already has the maximum number of entry uploads in flight.
    #[error("entry upload capacity reached; try again later")]
    UploadCapacity,
    /// No more concurrent public requests can be served.
    #[error("server capacity reached; try again later")]
    RequestCapacity,
    /// This account has spent its short-term request or concurrency allowance.
    #[error("account request limit reached; try again later")]
    AccountRateLimit,
    /// Photo failed server-side validation.
    #[error("{0}")]
    InvalidPhoto(&'static str),
    /// The photo validation worker failed.
    #[error("photo validation unavailable")]
    PhotoValidationUnavailable,
    /// An audio clip is not a short AAC recording in an MPEG-4 file.
    #[error("{0}")]
    InvalidAudio(api_types::AudioError),
    /// Object storage could not store or retrieve the photo or audio clip.
    #[error("photo and audio storage is temporarily unavailable")]
    PhotoStorage,
    /// Resource does not exist.
    #[error("not found")]
    NotFound,
    /// A mutation is outside its retry window or the acknowledged entry has been deleted.
    #[error("mutation expired or entry deleted; automatic replay is not allowed")]
    MutationGone,
    /// The request ID already belongs to a different mutation.
    #[error("request_id already used for a different entry")]
    RequestIdConflict,
    /// The request has no valid bearer access token.
    #[error("{}", if *token_present { "invalid or expired access token" } else { "authentication required" })]
    Unauthorized {
        /// Whether the request sent credentials that were rejected.
        token_present: bool,
    },
    /// Access tokens cannot be verified because the issuer's signing keys are unavailable.
    #[error("authentication is temporarily unavailable")]
    AuthUnavailable,
    /// An update did not say which revision it replaces.
    #[error("If-Match with the entry revision is required")]
    PreconditionRequired,
    /// The `If-Match` header is not a revision ETag.
    #[error("If-Match must be a quoted entry revision such as \"3\" or *")]
    InvalidPrecondition,
    /// The entry changed since the revision the client edited.
    #[error("entry was changed by another request; reload it and try again")]
    RevisionConflict {
        /// The entry's current revision.
        current: u64,
    },
    /// Database failure. Driver details are omitted from logs and responses.
    #[error("database error")]
    Database(#[from] sqlx::Error),
    /// The handler did not finish before the request deadline.
    #[error("request timed out")]
    RequestTimeout,
}

impl ApiError {
    /// A stable name for the request log, which never holds input or driver details.
    const fn kind(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation",
            Self::InvalidMultipart(_) => "invalid_multipart",
            Self::InvalidChangeToken => "invalid_change_token",
            Self::InvalidExportFormat => "invalid_export_format",
            Self::ChangesExpired => "changes_expired",
            Self::InvalidPage => "invalid_page",
            Self::AccountQuota => "account_quota",
            Self::InvalidEntryId => "invalid_entry_id",
            Self::InvalidMetadata(_) => "invalid_metadata",
            Self::PayloadTooLarge(_) => "payload_too_large",
            Self::UnsupportedEntryWriteMediaType(_) => "unsupported_media_type",
            Self::UploadTimeout(_) => "upload_timeout",
            Self::UploadCapacity => "upload_capacity",
            Self::RequestCapacity => "request_capacity",
            Self::AccountRateLimit => "account_rate_limit",
            Self::InvalidPhoto(_) => "invalid_photo",
            Self::PhotoValidationUnavailable => "photo_validation_unavailable",
            Self::InvalidAudio(_) => "invalid_audio",
            Self::PhotoStorage => "photo_storage",
            Self::NotFound => "not_found",
            Self::MutationGone => "mutation_gone",
            Self::RequestIdConflict => "request_id_conflict",
            Self::Unauthorized { .. } => "unauthorized",
            Self::AuthUnavailable => "auth_unavailable",
            Self::PreconditionRequired => "precondition_required",
            Self::InvalidPrecondition => "invalid_precondition",
            Self::RevisionConflict { .. } => "revision_conflict",
            Self::Database(_) => "database",
            Self::RequestTimeout => "request_timeout",
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Validation(_) | Self::InvalidMetadata(_) | Self::InvalidPhoto(_) | Self::InvalidAudio(_) => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::InvalidMultipart(_)
            | Self::InvalidEntryId
            | Self::InvalidPrecondition
            | Self::InvalidPage
            | Self::InvalidChangeToken
            | Self::InvalidExportFormat => StatusCode::BAD_REQUEST,
            Self::AccountQuota => StatusCode::INSUFFICIENT_STORAGE,
            Self::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedEntryWriteMediaType(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::UploadTimeout(_) => StatusCode::REQUEST_TIMEOUT,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::RequestIdConflict => StatusCode::CONFLICT,
            Self::MutationGone | Self::ChangesExpired => StatusCode::GONE,
            Self::Unauthorized { .. } => StatusCode::UNAUTHORIZED,
            Self::PreconditionRequired => StatusCode::PRECONDITION_REQUIRED,
            Self::RevisionConflict { .. } => StatusCode::PRECONDITION_FAILED,
            Self::AccountRateLimit => StatusCode::TOO_MANY_REQUESTS,
            Self::RequestCapacity
            | Self::AuthUnavailable
            | Self::RequestTimeout
            | Self::UploadCapacity
            | Self::PhotoValidationUnavailable
            | Self::PhotoStorage => StatusCode::SERVICE_UNAVAILABLE,
            Self::Database(error) => {
                let sqlstate = error.as_database_error().and_then(sqlx::error::DatabaseError::code);
                tracing::error!(sqlstate = sqlstate.as_deref(), "database operation failed");
                if is_transient_database_error(error) {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            }
        };
        let retry_later = status == StatusCode::SERVICE_UNAVAILABLE && matches!(self, Self::Database(_));
        let body = ErrorResponse {
            error: self.to_string(),
        };
        let mut response = (status, Json(body)).into_response();
        response.extensions_mut().insert(FailureKind(self.kind()));
        match self {
            Self::Unauthorized { token_present } => {
                let challenge = if token_present {
                    r#"Bearer realm="fieldlog", error="invalid_token""#
                } else {
                    r#"Bearer realm="fieldlog""#
                };
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(challenge));
            }
            Self::RevisionConflict { current } => {
                if let Ok(etag) = HeaderValue::try_from(revision_etag(current)) {
                    response.headers_mut().insert(header::ETAG, etag);
                }
            }
            Self::Database(sqlx::Error::PoolTimedOut) => {
                response.extensions_mut().insert(PoolAcquireTimeoutMarker);
            }
            _ => {}
        }
        if retry_later {
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from_static(DATABASE_RETRY_AFTER_SECONDS),
            );
        }
        response
    }
}

/// Format a revision as a strong `ETag` value.
#[must_use]
pub fn revision_etag(revision: u64) -> String {
    format!("\"{revision}\"")
}

/// Whether a retry is likely to succeed: an exhausted or closing pool, or a lock, statement, or contention timeout.
fn is_transient_database_error(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => true,
        sqlx::Error::Database(error) => error
            .code()
            .is_some_and(|code| TRANSIENT_SQLSTATES.contains(&code.as_ref())),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse as _;
    use serde_json::{Value, json};

    use super::{ApiError, PoolAcquireTimeoutMarker};

    #[tokio::test]
    async fn internal_errors_render_500_without_their_details() {
        for (error, message) in [(
            ApiError::Database(sqlx::Error::Protocol("secret detail".into())),
            "database error",
        )] {
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
            let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"error": message})
            );
        }
    }

    #[test]
    fn exhausted_database_pools_render_503_with_retry_after() {
        let response = ApiError::Database(sqlx::Error::PoolTimedOut).into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        assert!(response.extensions().get::<PoolAcquireTimeoutMarker>().is_some());
        let closed = ApiError::Database(sqlx::Error::PoolClosed).into_response();
        assert_eq!(closed.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(closed.extensions().get::<PoolAcquireTimeoutMarker>().is_none());
    }

    #[test]
    fn only_transient_database_errors_ask_clients_to_retry_later() {
        let busy = ApiError::RequestCapacity.into_response();
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!busy.headers().contains_key(header::RETRY_AFTER));
        let failed = ApiError::Database(sqlx::Error::RowNotFound).into_response();
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!failed.headers().contains_key(header::RETRY_AFTER));
    }
}
