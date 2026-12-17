//! HTTP handlers.

use api_types::{
    AUDIO_CONTENT_TYPE, AccountResponse, DeletionReceipt, DeletionStatus, Entry, EntryChanges, EntryChangesQuery,
    EntryPage, EntryPageQuery, ErrorResponse, ExportFormat, ExportQuery, NewEntry, UpdateEntry, VersionResponse,
};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use fieldlog_web_common::download::{attachment, private_media};
use fieldlog_web_common::if_none_match_holds;
use sha2::{Digest as _, Sha256};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::{AuthenticatedAccount, VerifiedDeletion};
use crate::db::{DeleteOutcome, MediaId, UpdateOutcome};
use crate::entry_storage::{
    EntryMedia, NoteStorage, load_entry_object, validate_audio, validate_photos, write_create, write_update,
};
use crate::errors::{ApiError, revision_etag};
use crate::middleware::processing_deadline;
use crate::upload::UploadPolicy;
use crate::{AppState, db, version};

#[derive(ToSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "describes the multipart form in OpenAPI; the receiver streams each part"
)]
struct CreateEntryForm {
    /// Entry fields encoded as JSON.
    metadata: NewEntry,
    /// Up to four JPEG parts, all named `photo`, in display order.
    #[schema(value_type = Vec<String>, format = Binary, max_items = 4, required = false)]
    photo: Vec<Vec<u8>>,
    /// One AAC audio clip in an MPEG-4 file, at most 30 seconds long.
    #[schema(value_type = Option<String>, format = Binary, required = false)]
    audio: Option<Vec<u8>>,
}

#[derive(ToSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "describes the multipart form in OpenAPI; the receiver streams each part"
)]
struct UpdateEntryForm {
    /// Updated entry fields and the photos to keep, encoded as JSON.
    metadata: UpdateEntry,
    /// New JPEG parts, all named `photo`, added after the kept photos in display order.
    #[schema(value_type = Vec<String>, format = Binary, max_items = 4, required = false)]
    photo: Vec<Vec<u8>>,
    /// A new AAC audio clip in an MPEG-4 file, at most 30 seconds long, replacing any saved clip.
    #[schema(value_type = Option<String>, format = Binary, required = false)]
    audio: Option<Vec<u8>>,
}

/// `GET /health`: checks that the database answers.
///
/// # Errors
/// Returns a database error if Postgres is unreachable.
#[utoipa::path(
    get,
    path = "/health",
    tag = "service",
    responses(
        (status = 200, description = "Postgres is reachable", body = String, content_type = "text/plain"),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out", body = ErrorResponse),
    ),
)]
pub async fn health(State(state): State<AppState>) -> Result<&'static str, ApiError> {
    sqlx::query!("SELECT 1 AS ready").fetch_one(&state.pool).await?;
    Ok("ok")
}

/// `GET /version`: returns compile-time build metadata without querying Postgres.
#[utoipa::path(
    get,
    path = "/version",
    tag = "service",
    responses((status = 200, description = "Build metadata", body = VersionResponse)),
)]
pub async fn version() -> Json<VersionResponse> {
    Json(version::build_info())
}

/// `GET /me`: returns the signed-in account, creating it on the first request for a new identity.
///
/// # Errors
/// Returns unauthorized without a valid access token, or a database error.
#[utoipa::path(
    get,
    path = "/me",
    tag = "account",
    security(("bearer" = [])),
    responses(
        (status = 200, description = "The signed-in account", body = AccountResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out or token verification unavailable", body = ErrorResponse),
    ),
)]
pub async fn me(account: AuthenticatedAccount) -> Json<AccountResponse> {
    Json(AccountResponse { id: account.id })
}

/// Commit deletion of the live account and its entries, photos, and sessions.
///
/// # Errors
/// Rejects missing, expired or mismatched credentials, a malformed receipt, or a database failure.
#[utoipa::path(delete, path = "/account", tag = "account", security(("bearer" = [])),
    params(("X-Fieldlog-Reauth" = String, Header, description = "Recent same-identity ID token")),
    request_body = DeletionReceipt,
    responses((status = 200, body = DeletionStatus), (status = 401, body = ErrorResponse),
              (status = 503, body = ErrorResponse)))]
pub async fn delete_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    verified: Option<Extension<VerifiedDeletion>>,
    body: Result<Json<DeletionReceipt>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let identity = match verified {
        Some(Extension(VerifiedDeletion(identity))) => identity,
        None => state.auth.deletion_identity(&headers).await?,
    };
    let digest = receipt_digest(body)?;
    if !db::delete_account(
        &state.pool,
        &identity.issuer,
        &identity.subject,
        &digest,
        db::ReceiptKind::Device,
    )
    .await?
    {
        return Err(ApiError::Unauthorized { token_present: true });
    }
    state.photo_delete_notify.notify_one();
    Ok(status_response(false))
}

/// Poll a committed deletion by possession of the original receipt, without an account or token.
///
/// # Errors
/// Returns `404` for unknown or expired receipts, a validation error for malformed input, or a database error.
#[utoipa::path(post, path = "/account/deletion-status", tag = "account", request_body = DeletionReceipt,
    responses((status = 200, body = DeletionStatus), (status = 404, body = ErrorResponse)))]
pub async fn deletion_status(
    State(state): State<AppState>,
    body: Result<Json<DeletionReceipt>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let digest = receipt_digest(body)?;
    let pending = db::deletion_status(&state.pool, &digest)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(status_response(pending))
}

/// `GET /entries`: lists the account's entries newest first.
///
/// # Errors
/// Returns unauthorized without a valid access token, or a database error.
#[utoipa::path(
    get,
    path = "/entries",
    tag = "entries",
    security(("bearer" = [])),
    params(("cursor" = Option<String>, Query, description = "Opaque continuation for this account. Repeat the same filters with it"),
           ("limit" = Option<u16>, Query, minimum = 1, maximum = 50, description = "Page size (default 50)"),
           ("q" = Option<String>, Query, max_length = 120, description = "Case-insensitive text the title or note must contain"),
           ("observed_from" = Option<String>, Query, format = DateTime, description = "Only entries observed at or after this time"),
           ("observed_to" = Option<String>, Query, format = DateTime, description = "Only entries observed before this time"),
           ("has_photo" = Option<bool>, Query, description = "Only entries with (true) or without (false) a photo"),
           ("has_location" = Option<bool>, Query, description = "Only entries with (true) or without (false) a location"),
           ("tag" = Option<String>, Query, max_length = 32, description = "Only entries carrying this tag, matched case-insensitively")),
    responses(
        (status = 200, description = "Newest metadata first, with a continuation when more entries exist", body = EntryPage),
        (status = 400, description = "Invalid cursor, page size, or filter", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out or token verification unavailable", body = ErrorResponse),
    ),
)]
pub async fn list_entries(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    query: Result<axum::extract::Query<EntryPageQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<EntryPage>, ApiError> {
    let axum::extract::Query(query) = query.map_err(|_| ApiError::InvalidPage)?;
    Ok(Json(db::entry_page(&state.pool, account.id, &query).await?))
}

/// `GET /entries/changes`: lists entries written and deleted since a change token, or every entry without one.
///
/// Pass `next_since` back as `since` to continue. A listing may repeat changes, so clients merge it.
///
/// # Errors
/// Returns unauthorized without a valid access token, bad request for a malformed token,
/// gone for a token older than the deletion retention, or a database error.
#[utoipa::path(
    get,
    path = "/entries/changes",
    tag = "entries",
    security(("bearer" = [])),
    params(("since" = Option<String>, Query, description = "next_since from the previous listing. Omit to list every entry")),
    responses(
        (status = 200, description = "Entries written and IDs deleted since the token", body = EntryChanges),
        (status = 400, description = "Malformed change token", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 410, description = "Token older than the deletion retention. List every entry again", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out or token verification unavailable", body = ErrorResponse),
    ),
)]
pub async fn entry_changes(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    query: Result<axum::extract::Query<EntryChangesQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<EntryChanges>, ApiError> {
    let axum::extract::Query(query) = query.map_err(|_| ApiError::InvalidChangeToken)?;
    Ok(Json(
        db::entry_changes(&state.pool, account.id, query.since.as_deref()).await?,
    ))
}

/// `GET /entries/export`: downloads every entry of the account as one GeoJSON, GPX, or CSV file.
///
/// # Errors
/// Returns bad request for a missing or unknown format, unauthorized without a valid access token,
/// or a database error.
#[utoipa::path(
    get,
    path = "/entries/export",
    tag = "entries",
    security(("bearer" = [])),
    params(("format" = ExportFormat, Query, description = "geojson, gpx, or csv")),
    responses(
        (status = 200, description = "The exported file, served as an attachment", content(
            (String = "application/geo+json"),
            (String = "application/gpx+xml"),
            (String = "text/csv"),
        )),
        (status = 400, description = "Missing or unknown format", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out or token verification unavailable", body = ErrorResponse),
    ),
)]
pub async fn export_entries(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    query: Result<axum::extract::Query<ExportQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, ApiError> {
    let axum::extract::Query(ExportQuery { format }) = query.map_err(|_| ApiError::InvalidExportFormat)?;
    let entries = db::list_entries(&state.pool, account.id).await?;
    Ok(attachment(
        api_types::export_entries(&entries, format),
        format.media_type(),
        &format.file_name(),
    ))
}

/// `GET /entries/{id}`: returns one entry with its revision as a strong `ETag`.
///
/// When `If-None-Match` names the current revision, or is `*`, the answer is `304 Not Modified` without a body.
///
/// # Errors
/// Returns unauthorized without a valid access token, not found if the account has no such entry,
/// or a database error.
#[utoipa::path(
    get,
    path = "/entries/{id}",
    tag = "entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Entry ID"),
           ("If-None-Match" = Option<String>, Header, description = "Revision ETags the client already holds")),
    responses(
        (status = 200, description = "The entry", body = Entry,
            headers(("ETag" = String, description = "Quoted entry revision"))),
        (status = 304, description = "The client already holds the current revision",
            headers(("ETag" = String, description = "Quoted entry revision"))),
        (status = 400, description = "Invalid UUID", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 404, description = "Entry not found", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out or token verification unavailable", body = ErrorResponse),
    ),
)]
pub async fn get_entry(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Path(id) = path.map_err(|_| ApiError::InvalidEntryId)?;
    let entry = db::get_entry(&state.pool, account.id, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if if_none_match_holds(&headers, &revision_etag(entry.revision)) {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        if let Ok(etag) = HeaderValue::try_from(revision_etag(entry.revision)) {
            response.headers_mut().insert(header::ETAG, etag);
        }
        return Ok(response);
    }
    Ok(with_etag(entry))
}

/// `POST /entries`: creates an entry or replays an identical request, both with `201 Created`.
///
/// Send a required `metadata` JSON object (up to 16 KiB), up to four `photo` JPEGs (up to 3,000,000 bytes each),
/// and an optional `audio` clip (AAC in MPEG-4, up to 30 seconds and 640,000 bytes), in any order.
/// To retry a create, reuse the same `request_id`, normalized draft, and exact photo and audio bytes.
/// Request IDs are scoped to the account. The server generates the entry ID.
///
/// # Errors
/// Returns an error for an invalid or expired upload,
/// a conflict for a request ID already used with different content, or a processing error.
#[utoipa::path(
    post,
    path = "/entries",
    tag = "entries",
    security(("bearer" = [])),
    request_body(
        content = inline(CreateEntryForm),
        content_type = "multipart/form-data",
        encoding(
            ("metadata" = (content_type = "application/json")),
            ("photo" = (content_type = "image/jpeg")),
            ("audio" = (content_type = "audio/mp4")),
        ),
    ),
    responses(
        (status = 201, description = "Entry created or returned on an identical retry", body = Entry),
        (status = 400, description = "Malformed multipart or JSON, or missing, duplicate, or unexpected part", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 408, description = "Upload stalled or exceeded the transfer deadline", body = ErrorResponse),
        (status = 409, description = "Request ID reused for a different mutation", body = ErrorResponse),
        (status = 507, description = "Account storage quota reached", body = ErrorResponse),
        (status = 410, description = "Request ID expired or acknowledged entry was deleted", body = ErrorResponse),
        (status = 413, description = "Multipart request or part exceeds its byte limit", body = ErrorResponse),
        (status = 415, description = "Unsupported request or part Content-Type", body = ErrorResponse),
        (status = 422, description = "Invalid metadata, JPEG part, or audio part", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Upload capacity reached, processing timed out, or photo or token validation unavailable", body = ErrorResponse),
    ),
)]
pub(crate) async fn create_entry(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    Extension(upload_policy): Extension<UploadPolicy>,
    request: Request,
) -> Result<(StatusCode, Json<Entry>), ApiError> {
    let mut upload = upload_policy.receive(request).await?;
    processing_deadline(upload_policy.processing_timeout, async move {
        let new_entry = upload.metadata::<NewEntry>()?.normalized()?;
        let media = EntryMedia {
            photos: validate_photos(std::mem::take(&mut upload.photos), &upload.permit).await?,
            audio: upload.audio.take().map(validate_audio).transpose()?,
        };
        let storage = NoteStorage {
            pool: &state.pool,
            photos: &state.photos,
            photo_delete_notify: &state.photo_delete_notify,
        };
        write_create(storage, account.id, &new_entry, &media)
            .await
            .map(|entry| (StatusCode::CREATED, Json(entry)))
    })
    .await
}

/// `PUT /entries/{id}`: replaces the draft and returns the updated entry with its new revision.
///
/// Send `If-Match` with the quoted revision the edit is based on, such as `"3"`.
/// `If-Match: *` overwrites any revision.
/// Send a required `metadata` JSON object (up to 16 KiB).
/// Its `keep_photo_ids` lists the saved photos to keep in order, and new `photo` JPEGs follow them.
/// An `audio` clip replaces the saved clip, and `keep_audio: false` without one removes it.
/// The parts may come in any order.
/// With a UUID v7 `request_id`, exact retries return the current entry without overwriting later changes.
/// Reuse the original target, precondition and payload.
///
/// # Errors
/// Returns an error for an invalid or expired upload, a missing or invalid precondition,
/// not found if the account has no such entry, a revision conflict, or a processing error.
#[utoipa::path(
    put,
    path = "/entries/{id}",
    tag = "entries",
    security(("bearer" = [])),
    params(
        ("id" = Uuid, Path, description = "Entry ID"),
        ("If-Match" = String, Header, description = "Quoted revision being replaced, such as \"3\", or *"),
    ),
    request_body(
        content = inline(UpdateEntryForm),
        content_type = "multipart/form-data",
        encoding(
            ("metadata" = (content_type = "application/json")),
            ("photo" = (content_type = "image/jpeg")),
            ("audio" = (content_type = "audio/mp4")),
        ),
    ),
    responses(
        (status = 200, description = "Updated entry with its original creation time", body = Entry,
            headers(("ETag" = String, description = "Quoted new revision"))),
        (status = 400, description = "Invalid UUID or If-Match, malformed multipart or JSON, or missing, duplicate, or unexpected part", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 404, description = "Entry not found", body = ErrorResponse),
        (status = 408, description = "Upload stalled or exceeded the transfer deadline", body = ErrorResponse),
        (status = 409, description = "Request ID reused for a different mutation", body = ErrorResponse),
        (status = 507, description = "Account storage quota reached", body = ErrorResponse),
        (status = 410, description = "Request ID expired or acknowledged entry was deleted", body = ErrorResponse),
        (status = 412, description = "The entry has a newer revision", body = ErrorResponse,
            headers(("ETag" = String, description = "Quoted current revision"))),
        (status = 413, description = "Multipart request or part exceeds its byte limit", body = ErrorResponse),
        (status = 415, description = "Unsupported request or part Content-Type", body = ErrorResponse),
        (status = 422, description = "Invalid metadata, JPEG part, audio part, or kept photo list", body = ErrorResponse),
        (status = 428, description = "If-Match is missing", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Upload capacity reached, processing timed out, or photo or token validation unavailable", body = ErrorResponse),
    ),
)]
pub(crate) async fn update_entry(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    Extension(upload_policy): Extension<UploadPolicy>,
    path: Result<Path<Uuid>, PathRejection>,
    request: Request,
) -> Result<Response, ApiError> {
    let Path(id) = path.map_err(|_| ApiError::InvalidEntryId)?;
    let if_match = request.headers().get(header::IF_MATCH).cloned();
    let mut upload = upload_policy.receive(request).await?;
    processing_deadline(upload_policy.processing_timeout, async move {
        let update = upload.metadata::<UpdateEntry>()?.normalized()?;
        let media = EntryMedia {
            photos: validate_photos(std::mem::take(&mut upload.photos), &upload.permit).await?,
            audio: upload.audio.take().map(validate_audio).transpose()?,
        };
        // Validate the body first, so clients learn about content errors before revision errors.
        let expected_revision = expected_revision(if_match.as_ref())?;
        let storage = NoteStorage {
            pool: &state.pool,
            photos: &state.photos,
            photo_delete_notify: &state.photo_delete_notify,
        };
        match write_update(storage, account.id, id, expected_revision, &update, &media).await? {
            UpdateOutcome::Updated { entry, .. } => Ok(with_etag(*entry)),
            UpdateOutcome::NotFound => Err(ApiError::NotFound),
            UpdateOutcome::Conflict { current } => Err(ApiError::RevisionConflict { current }),
        }
    })
    .await
}

/// `GET /entries/{id}/photos/{photo_id}`: returns one JPEG, without allowing it or a missing response to be cached.
///
/// # Errors
/// Returns a database error if the query fails, or a 404 response if the entry has no such photo.
#[utoipa::path(
    get,
    path = "/entries/{id}/photos/{photo_id}",
    tag = "entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Entry ID"), ("photo_id" = Uuid, Path, description = "Photo ID")),
    responses(
        (status = 200, description = "Original JPEG bytes", content(("image/jpeg")),
            headers(("Cache-Control" = String, description = "no-store"))),
        (status = 400, description = "Invalid UUID", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 404, description = "Entry or photo not found", body = ErrorResponse,
            headers(("Cache-Control" = String, description = "no-store"))),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out", body = ErrorResponse),
    ),
)]
pub async fn get_entry_photo(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
) -> Result<Response, ApiError> {
    let Path((id, photo_id)) = path.map_err(|_| ApiError::InvalidEntryId)?;
    let photo = load_entry_object(&state.pool, &state.photos, account.id, id, MediaId::Photo(photo_id)).await?;
    let response = photo.map_or_else(
        || ApiError::NotFound.into_response(),
        |jpeg| ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
    );
    Ok(([(header::CACHE_CONTROL, "no-store")], response).into_response())
}

/// `GET /entries/{id}/audio/{audio_id}`: returns the entry's audio clip, without allowing it to be cached.
///
/// A single `Range: bytes=` request returns `206 Partial Content`, so media players can seek.
///
/// # Errors
/// Returns a database error if the query fails, or a 404 response if the entry has no such clip.
#[utoipa::path(
    get,
    path = "/entries/{id}/audio/{audio_id}",
    tag = "entries",
    security(("bearer" = [])),
    params(
        ("id" = Uuid, Path, description = "Entry ID"),
        ("audio_id" = Uuid, Path, description = "Audio clip ID"),
        ("Range" = Option<String>, Header, description = "One byte range, such as bytes=0-1023"),
    ),
    responses(
        (status = 200, description = "The AAC clip in an MPEG-4 file", content(("audio/mp4")),
            headers(("Cache-Control" = String, description = "no-store"), ("Accept-Ranges" = String, description = "bytes"))),
        (status = 206, description = "The requested byte range of the clip", content(("audio/mp4")),
            headers(("Content-Range" = String, description = "The range sent and the clip length"))),
        (status = 400, description = "Invalid UUID", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 404, description = "Entry or clip not found", body = ErrorResponse,
            headers(("Cache-Control" = String, description = "no-store"))),
        (status = 416, description = "The range starts past the end of the clip"),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out or storage unavailable", body = ErrorResponse),
    ),
)]
pub async fn get_entry_audio(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    path: Result<Path<(Uuid, Uuid)>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let Path((id, audio_id)) = path.map_err(|_| ApiError::InvalidEntryId)?;
    let clip = load_entry_object(&state.pool, &state.photos, account.id, id, MediaId::Audio(audio_id)).await?;
    Ok(clip.map_or_else(
        || ([(header::CACHE_CONTROL, "no-store")], ApiError::NotFound).into_response(),
        |clip| private_media(clip, AUDIO_CONTENT_TYPE, &headers),
    ))
}

/// `DELETE /entries/{id}`: deletes the entry, which [`restore_entry`] can undo for a short while.
///
/// An optional `If-Match` revision makes the delete conditional, as for an update.
///
/// # Errors
/// Returns not found if the entry does not exist, bad request for a malformed `If-Match`,
/// a revision conflict if the entry changed, or a database error.
#[utoipa::path(
    delete,
    path = "/entries/{id}",
    tag = "entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Entry ID"),
           ("If-Match" = Option<String>, Header, description = "Quoted revision to delete, or `*`. Omit to delete any revision")),
    responses(
        (status = 204, description = "Entry deleted, restorable for `DELETION_UNDO_SECONDS`"),
        (status = 400, description = "Invalid UUID or If-Match", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 404, description = "Entry not found", body = ErrorResponse),
        (status = 412, description = "The entry changed since the given revision", body = ErrorResponse,
            headers(("ETag" = String, description = "Current quoted entry revision"))),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out", body = ErrorResponse),
    ),
)]
pub async fn delete_entry(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let Path(id) = path.map_err(|_| ApiError::InvalidEntryId)?;
    let if_match = headers.get(header::IF_MATCH);
    let expected = if_match
        .map(|value| expected_revision(Some(value)))
        .transpose()?
        .flatten();
    match db::delete_entry(&state.pool, account.id, id, expected).await? {
        DeleteOutcome::Deleted => Ok(StatusCode::NO_CONTENT),
        DeleteOutcome::NotFound => Err(ApiError::NotFound),
        DeleteOutcome::Conflict { current } => Err(ApiError::RevisionConflict { current }),
    }
}

/// `POST /entries/{id}/restore`: brings back an entry deleted within the undo window.
///
/// # Errors
/// Returns not found if the account has no such deleted entry or the window has passed,
/// a quota error if the entry no longer fits the account, or a database error.
#[utoipa::path(
    post,
    path = "/entries/{id}/restore",
    tag = "entries",
    security(("bearer" = [])),
    params(("id" = Uuid, Path, description = "Entry ID")),
    responses(
        (status = 200, description = "Entry restored with a new revision", body = Entry,
            headers(("ETag" = String, description = "Quoted entry revision"))),
        (status = 400, description = "Invalid UUID", body = ErrorResponse),
        (status = 401, description = "Missing, invalid, or expired access token", body = ErrorResponse),
        (status = 404, description = "No deleted entry to restore", body = ErrorResponse),
        (status = 500, description = "Database error", body = ErrorResponse),
        (status = 503, description = "Request timed out", body = ErrorResponse),
        (status = 507, description = "Account storage limit reached", body = ErrorResponse),
    ),
)]
pub async fn restore_entry(
    State(state): State<AppState>,
    account: AuthenticatedAccount,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, ApiError> {
    let Path(id) = path.map_err(|_| ApiError::InvalidEntryId)?;
    let restored = db::restore_entry(&state.pool, account.id, id).await?;
    restored.map(with_etag).ok_or(ApiError::NotFound)
}

fn receipt_digest(
    body: Result<Json<DeletionReceipt>, axum::extract::rejection::JsonRejection>,
) -> Result<[u8; 32], ApiError> {
    let Json(input) = body.map_err(|_| ApiError::InvalidMetadata("expected a UUIDv4 deletion receipt"))?;
    if input.receipt.get_version() != Some(uuid::Version::Random)
        || input.receipt.get_variant() != uuid::Variant::RFC4122
    {
        return Err(ApiError::InvalidMetadata("expected a UUIDv4 deletion receipt"));
    }
    Ok(Sha256::digest(input.receipt.as_bytes()).into())
}

fn status_response(provider_pending: bool) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(DeletionStatus { provider_pending }),
    )
        .into_response()
}

fn with_etag(entry: Entry) -> Response {
    let etag = HeaderValue::try_from(revision_etag(entry.revision));
    let mut response = Json(entry).into_response();
    if let Ok(etag) = etag {
        response.headers_mut().insert(header::ETAG, etag);
    }
    response
}

/// Parse `If-Match` as a single strong revision ETag, or `*` for any revision.
///
/// Only the exact text the server writes is a revision, so leading zeros are refused.
pub(crate) fn expected_revision(if_match: Option<&HeaderValue>) -> Result<Option<u64>, ApiError> {
    let value = if_match
        .ok_or(ApiError::PreconditionRequired)?
        .to_str()
        .map_err(|_| ApiError::InvalidPrecondition)?
        .trim();
    if value == "*" {
        return Ok(None);
    }
    value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|digits| !digits.starts_with('0') && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|digits| digits.parse::<u64>().ok())
        .map(Some)
        .ok_or(ApiError::InvalidPrecondition)
}

#[cfg(test)]
mod tests {
    use api_types::DeletionReceipt;
    use axum::Json;
    use axum::http::HeaderValue;
    use uuid::Uuid;

    use super::{expected_revision, receipt_digest};
    use crate::errors::ApiError;

    #[test]
    fn deletion_receipts_must_be_rfc_4122_version_4_uuids() {
        let digest = |receipt: &str| {
            receipt_digest(Ok(Json(DeletionReceipt {
                receipt: Uuid::parse_str(receipt).unwrap(),
            })))
        };
        assert!(digest("0b7c3a52-5a0e-4d3b-9f41-6d0f1c2e8a17").is_ok());
        for refused in [
            // Version 7.
            "0198c6d4-0000-7000-8000-000000000001",
            // Version 4 with the NCS variant.
            "0b7c3a52-5a0e-4d3b-1f41-6d0f1c2e8a17",
        ] {
            assert!(
                matches!(digest(refused), Err(ApiError::InvalidMetadata(_))),
                "{refused}"
            );
        }
    }

    #[test]
    fn if_match_accepts_a_strong_revision_or_any() {
        assert_eq!(
            expected_revision(Some(&HeaderValue::from_static("\"7\""))).unwrap(),
            Some(7)
        );
        assert_eq!(expected_revision(Some(&HeaderValue::from_static("*"))).unwrap(), None);
        assert!(matches!(expected_revision(None), Err(ApiError::PreconditionRequired)));
        for invalid in [
            "7",
            "W/\"7\"",
            "\"0\"",
            "\"\"",
            "\"-1\"",
            "\"1\", \"2\"",
            // The server writes a revision without leading zeros, and a strong ETag matches byte for byte.
            "\"08\"",
            "\"007\"",
        ] {
            assert!(
                matches!(
                    expected_revision(Some(&HeaderValue::from_static(invalid))),
                    Err(ApiError::InvalidPrecondition)
                ),
                "{invalid}"
            );
        }
    }
}
