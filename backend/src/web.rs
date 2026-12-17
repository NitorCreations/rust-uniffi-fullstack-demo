use std::sync::Arc;
#[cfg(feature = "local-dev")]
use std::time::Duration;

#[cfg(feature = "local-dev")]
use api_types::Entry;
use api_types::{
    AUDIO_CONTENT_TYPE, EntryLocation, EntryPageQuery, ExportQuery, NewEntry, UpdateEntry, ValidationError,
};
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use fieldlog_web::{
    EditNoteDraft, EditNoteIssue, FormSession, Language, ListQuery, NewNoteDraft, NewNoteIssue, StatusPage,
    UndoDeletion,
};
#[cfg(feature = "local-dev")]
use fieldlog_web::{Notebook, NotebookUnavailable};
use fieldlog_web_common::download::private_media;
use fieldlog_web_common::is_htmx_request;
use jiff::tz::TimeZone;
use serde::Deserialize;
use sqlx::PgPool;
use tokio::sync::{Notify, OwnedSemaphorePermit};
use uuid::Uuid;

#[cfg(feature = "local-dev")]
use crate::auth::DEV_ACCOUNT_ID;
use crate::db::{DeleteOutcome, MediaId, UpdateOutcome};
use crate::entry_storage::{self, EntryMedia, NoteStorage, load_entry_object};
use crate::errors::ApiError;
use crate::middleware::processing_deadline;
use crate::photo_store::PhotoStore;
use crate::upload::UploadPolicy;
use crate::web_auth::{Session, valid_form};
use crate::{db, photo};

#[cfg(test)]
mod tests;

/// The new-note form's issue when it sends more photos than a note holds.
const TOO_MANY_NEW_PHOTOS: NewNoteIssue<'static> = NewNoteIssue::Validation(&ValidationError::InvalidPhotoList);
/// The edit form's issue when its kept and added photos exceed what a note holds.
const TOO_MANY_EDITED_PHOTOS: EditNoteIssue<'static> = EditNoteIssue::Validation(&ValidationError::InvalidPhotoList);

/// Shared dependencies of the signed-in notebook handlers.
#[derive(Clone)]
pub struct WebState {
    /// Postgres pool for owner-scoped entry queries.
    pub pool: PgPool,
    /// Private object storage for entry photos and audio clips.
    pub photos: Arc<PhotoStore>,
    /// Wakes the object deletion worker after a commit that removes a photo or audio clip.
    pub photo_delete_notify: Arc<Notify>,
    /// Exact browser origin that state-changing forms must come from.
    pub origin: String,
}

#[derive(Deserialize)]
struct DeleteForm {
    csrf: String,
}

#[cfg(feature = "local-dev")]
#[derive(Clone)]
struct LocalNotebook {
    pool: PgPool,
    photos: Arc<PhotoStore>,
    timeout: Duration,
}

impl WebState {
    /// The storage a note write from the browser touches.
    const fn storage(&self) -> NoteStorage<'_> {
        NoteStorage {
            pool: &self.pool,
            photos: &self.photos,
            photo_delete_notify: &self.photo_delete_notify,
        }
    }
}

#[cfg(feature = "local-dev")]
impl Notebook for LocalNotebook {
    async fn entries(&self) -> Result<Vec<Entry>, NotebookUnavailable> {
        self.read(db::list_entries(&self.pool, DEV_ACCOUNT_ID)).await
    }

    async fn entry(&self, id: Uuid) -> Result<Option<Entry>, NotebookUnavailable> {
        self.read(db::get_entry(&self.pool, DEV_ACCOUNT_ID, id)).await
    }

    async fn photo(&self, id: Uuid, photo: Uuid) -> Result<Option<Vec<u8>>, NotebookUnavailable> {
        self.object(id, MediaId::Photo(photo)).await
    }

    async fn audio(&self, id: Uuid, audio: Uuid) -> Result<Option<Vec<u8>>, NotebookUnavailable> {
        self.object(id, MediaId::Audio(audio)).await
    }
}

#[cfg(feature = "local-dev")]
impl LocalNotebook {
    async fn object(&self, id: Uuid, media: MediaId) -> Result<Option<Vec<u8>>, NotebookUnavailable> {
        let load = load_entry_object(&self.pool, &self.photos, DEV_ACCOUNT_ID, id, media);
        match tokio::time::timeout(self.timeout, load).await {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(_)) => {
                tracing::warn!("web notebook object retrieval failed");
                Err(NotebookUnavailable)
            }
            Err(_) => {
                tracing::warn!("web notebook object retrieval timed out");
                Err(NotebookUnavailable)
            }
        }
    }

    async fn read<T>(&self, query: impl Future<Output = Result<T, sqlx::Error>>) -> Result<T, NotebookUnavailable> {
        match tokio::time::timeout(self.timeout, query).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => {
                tracing::warn!("web notebook query failed");
                Err(NotebookUnavailable)
            }
            Err(_) => {
                tracing::warn!("web notebook query timed out");
                Err(NotebookUnavailable)
            }
        }
    }
}

/// Mount marketing and, in development only, database-backed notebook routes.
///
/// The anonymous notebook shows the shared development account, never the signed-in user's entries.
#[cfg(feature = "local-dev")]
pub fn router(pool: PgPool, photos: Arc<PhotoStore>, timeout: Duration, notebook_enabled: bool) -> Router {
    let marketing = fieldlog_web::marketing_router(notebook_enabled);
    if notebook_enabled {
        marketing.merge(fieldlog_web::notebook_router(LocalNotebook { pool, photos, timeout }))
    } else {
        marketing
    }
}

/// Mount the signed-in notebook's reading, editing, and deletion routes.
pub fn owned_router(state: WebState) -> Router {
    Router::new()
        .route("/notes", get(owned_list).post(owned_search))
        .route("/notes/map", get(owned_map))
        .route("/notes/export", get(owned_export))
        .route("/notes/{id}", get(owned_detail))
        .route("/notes/{id}/photos/{photo_id}", get(owned_photo))
        .route("/notes/{id}/audio/{audio_id}", get(owned_audio))
        .route("/notes/new", get(new_note_form))
        .route("/notes/{id}/edit", get(edit_note))
        .route("/notes/{id}/delete", get(confirm_delete_note).post(delete_note))
        .route("/notes/{id}/restore", post(restore_note))
        .with_state(state)
}

/// Mount the signed-in note creation and edit routes, which stream their multipart bodies under `upload_policy`.
pub fn owned_upload_router(state: WebState, upload_policy: UploadPolicy) -> Router {
    Router::new()
        .route("/notes/new", post(create_note))
        .route("/notes/{id}/edit", post(save_note))
        .layer(DefaultBodyLimit::disable())
        .route_layer(Extension(upload_policy))
        .with_state(state)
}

async fn new_note_form(Extension(session): Extension<Session>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    fieldlog_web::new_note(session.form(), Uuid::now_v7(), None, None, lang)
}

async fn create_note(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Extension(upload_policy): Extension<UploadPolicy>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let lang = Language::from_headers(&headers);
    if !fieldlog_web_common::matches_origin_header(&headers, &state.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let crate::upload::WebNoteUpload {
        csrf,
        request_id,
        title,
        note,
        tags,
        latitude,
        longitude,
        photos,
        permit,
        ..
    } = match upload_policy.receive_web_note(request).await {
        Ok(form) => form,
        Err(ApiError::PayloadTooLarge(_)) => {
            return fieldlog_web::new_note(
                session.form(),
                Uuid::now_v7(),
                None,
                Some(NewNoteIssue::PhotoTooLarge),
                lang,
            );
        }
        Err(ApiError::Validation(ValidationError::InvalidPhotoList)) => {
            return fieldlog_web::new_note(session.form(), Uuid::now_v7(), None, Some(TOO_MANY_NEW_PHOTOS), lang);
        }
        Err(ApiError::UploadCapacity | ApiError::UploadTimeout(_)) => {
            return fieldlog_web::new_note(
                session.form(),
                Uuid::now_v7(),
                None,
                Some(NewNoteIssue::UploadUnavailable),
                lang,
            );
        }
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    // A form without a valid key still saves, but without protection against a repeated submit.
    let request_id = Uuid::parse_str(request_id.trim()).ok();
    let form_id = request_id.unwrap_or_else(Uuid::now_v7);
    let location = parse_web_location(&latitude, &longitude);
    let draft = NewNoteDraft {
        title: &title,
        note: &note,
        tags: &tags,
        location,
    };
    if !valid_form(&headers, &state.origin, &session, &csrf) {
        // The origin matched above, so this is the user's own stale form. Keep their text.
        return fieldlog_web::new_note(
            session.form(),
            form_id,
            Some(draft),
            Some(NewNoteIssue::StaleForm),
            lang,
        );
    }
    let mut entry = NewEntry::new(title.clone(), Some(note.clone()));
    entry.location = location;
    entry.tags = fieldlog_web::parse_tag_text(&tags);
    entry.request_id = request_id;
    let normalized = match entry.normalized() {
        Ok(entry) => entry,
        Err(issue) => {
            return fieldlog_web::new_note(
                session.form(),
                form_id,
                Some(draft),
                Some(NewNoteIssue::Validation(&issue)),
                lang,
            );
        }
    };
    let processing = processing_deadline(
        upload_policy.processing_timeout,
        store_new_note(&state, session.account_id, &normalized, photos, permit),
    )
    .await;

    match processing {
        Ok(id) => fieldlog_web::saved_note(id),
        Err(error) => new_note_failure(&error, session.form(), form_id, draft, lang),
    }
}

/// Show the form again with the user's text and the reason after a save fails.
fn new_note_failure(
    error: &ApiError,
    form: FormSession<'_>,
    form_id: Uuid,
    draft: NewNoteDraft<'_>,
    lang: Language,
) -> Response {
    let (issue, form_id) = match error {
        ApiError::InvalidPhoto(_) => (NewNoteIssue::InvalidPhoto, form_id),
        ApiError::Validation(ValidationError::InvalidPhotoList) => (TOO_MANY_NEW_PHOTOS, form_id),
        ApiError::PayloadTooLarge(_) => (NewNoteIssue::PhotoTooLarge, form_id),
        // The form's key belongs to the note it saved, even if that was deleted later, so this text needs a new key.
        ApiError::RequestIdConflict | ApiError::MutationGone => (NewNoteIssue::AlreadySaved, Uuid::now_v7()),
        ApiError::AccountQuota => (NewNoteIssue::QuotaReached, form_id),
        _ => (NewNoteIssue::UploadUnavailable, form_id),
    };
    fieldlog_web::new_note(form, form_id, Some(draft), Some(issue), lang)
}

/// Save a validated web note and its photos, or find the note an earlier submit of the same form saved.
async fn store_new_note(
    state: &WebState,
    account: Uuid,
    entry: &NewEntry,
    photos: Vec<Vec<u8>>,
    permit: Arc<OwnedSemaphorePermit>,
) -> Result<Uuid, ApiError> {
    let media = EntryMedia {
        photos: browser_photos(photos, &permit).await?,
        audio: None,
    };
    let storage = state.storage();
    entry_storage::write_create(storage, account, entry, &media)
        .await
        .map(|entry| entry.id)
}

/// Strip camera metadata from browser uploads, which the apps remove before sending, then validate them.
async fn browser_photos(raw: Vec<Vec<u8>>, permit: &Arc<OwnedSemaphorePermit>) -> Result<Vec<Bytes>, ApiError> {
    // Rewriting megabytes of JPEG would hold up the other requests on an async worker.
    let stripped = tokio::task::spawn_blocking(move || {
        raw.iter()
            .map(|photo| photo::strip_metadata(photo))
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .map_err(|_| {
        tracing::error!("photo metadata worker failed");
        ApiError::PhotoValidationUnavailable
    })??;
    entry_storage::validate_photos(stripped, permit).await
}

/// The checked update an edit form asks for.
fn edit_update(draft: &EditNoteDraft<'_>, time_zone: &TimeZone) -> Result<UpdateEntry, ValidationError> {
    let observed_at = fieldlog_web::parse_observed_time(draft.observed_at, draft.observed_original, time_zone)?;
    UpdateEntry {
        title: draft.title.to_owned(),
        note: Some(draft.note.to_owned()),
        location: draft.location,
        tags: fieldlog_web::parse_tag_text(draft.tags),
        request_id: None,
        keep_photo_ids: draft.keep_photo_ids.map(<[Uuid]>::to_vec),
        keep_audio: draft.remove_audio.then_some(false),
        observed_at,
    }
    .normalized()
}

fn parse_web_location(lat: &str, lon: &str) -> Option<EntryLocation> {
    let (lat, lon) = (lat.trim(), lon.trim());
    if lat.is_empty() && lon.is_empty() {
        return None;
    }
    Some(EntryLocation {
        latitude: lat.parse::<f64>().unwrap_or(f64::NAN),
        longitude: lon.parse::<f64>().unwrap_or(f64::NAN),
    })
}

async fn edit_note(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let lang = Language::from_headers(&headers);
    let time_zone = fieldlog_web::viewer_time_zone(&headers);
    match db::get_entry(&state.pool, session.account_id, id).await {
        Ok(Some(entry)) => fieldlog_web::edit_note(&entry, session.form(), None, None, lang, &time_zone),
        Ok(None) => fieldlog_web::status_page(StatusPage::OwnedNotFound, lang),
        Err(_) => notebook_unavailable(lang),
    }
}

async fn save_note(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Extension(upload_policy): Extension<UploadPolicy>,
    Path(id): Path<Uuid>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let lang = Language::from_headers(&headers);
    let time_zone = fieldlog_web::viewer_time_zone(&headers);
    if !fieldlog_web_common::matches_origin_header(&headers, &state.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let crate::upload::WebNoteUpload {
        csrf,
        revision,
        keep_photo_ids,
        remove_audio,
        title,
        note,
        tags,
        observed_at,
        observed_original,
        latitude,
        longitude,
        photos,
        permit,
        ..
    } = match upload_policy.receive_web_note(request).await {
        Ok(form) => form,
        Err(error) => {
            let issue = match error {
                ApiError::PayloadTooLarge(_) => EditNoteIssue::PhotoTooLarge,
                ApiError::Validation(ValidationError::InvalidPhotoList) => TOO_MANY_EDITED_PHOTOS,
                ApiError::UploadCapacity | ApiError::UploadTimeout(_) => EditNoteIssue::UploadUnavailable,
                _ => return StatusCode::BAD_REQUEST.into_response(),
            };
            return edit_page(&state, &session, id, None, Some(issue), lang, &time_zone).await;
        }
    };
    let Some(revision) = revision.trim().parse::<u64>().ok().filter(|revision| *revision > 0) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let location = parse_web_location(&latitude, &longitude);
    let draft = EditNoteDraft {
        title: &title,
        note: &note,
        tags: &tags,
        observed_at: &observed_at,
        observed_original: &observed_original,
        revision,
        location,
        keep_photo_ids: keep_photo_ids.as_deref(),
        remove_audio,
    };
    if !valid_form(&headers, &state.origin, &session, &csrf) {
        // The origin matched above, so this is the user's own stale form. Keep their text.
        return edit_page(
            &state,
            &session,
            id,
            Some(draft),
            Some(EditNoteIssue::StaleForm),
            lang,
            &time_zone,
        )
        .await;
    }
    let update = match edit_update(&draft, &time_zone) {
        Ok(update) => update,
        Err(issue) => {
            return edit_page(
                &state,
                &session,
                id,
                Some(draft),
                Some(EditNoteIssue::Validation(&issue)),
                lang,
                &time_zone,
            )
            .await;
        }
    };
    let storage = state.storage();
    let written = processing_deadline(upload_policy.processing_timeout, async {
        let media = EntryMedia {
            photos: browser_photos(photos, &permit).await?,
            audio: None,
        };
        entry_storage::write_update(storage, session.account_id, id, Some(revision), &update, &media).await
    })
    .await;
    let issue = match written {
        Ok(UpdateOutcome::Updated { .. }) => return fieldlog_web::saved_note(id),
        Ok(UpdateOutcome::NotFound) => return fieldlog_web::status_page(StatusPage::OwnedNotFound, lang),
        // The page shows the saved version next to the submitted text.
        Ok(UpdateOutcome::Conflict { .. }) => None,
        Err(ApiError::InvalidPhoto(_)) => Some(EditNoteIssue::InvalidPhoto),
        Err(ApiError::Validation(ValidationError::InvalidPhotoList)) => Some(TOO_MANY_EDITED_PHOTOS),
        Err(ApiError::PayloadTooLarge(_)) => Some(EditNoteIssue::PhotoTooLarge),
        Err(ApiError::AccountQuota) => Some(EditNoteIssue::QuotaReached),
        Err(_) => Some(EditNoteIssue::UploadUnavailable),
    };
    edit_page(&state, &session, id, Some(draft), issue, lang, &time_zone).await
}

/// Show the edit form for the account's note, with the submitted draft and an issue when there is one.
async fn edit_page(
    state: &WebState,
    session: &Session,
    id: Uuid,
    draft: Option<EditNoteDraft<'_>>,
    issue: Option<EditNoteIssue<'_>>,
    lang: Language,
    time_zone: &TimeZone,
) -> Response {
    match db::get_entry(&state.pool, session.account_id, id).await {
        Ok(Some(entry)) => fieldlog_web::edit_note(&entry, session.form(), draft, issue, lang, time_zone),
        Ok(None) => fieldlog_web::status_page(StatusPage::OwnedNotFound, lang),
        Err(_) => notebook_unavailable(lang),
    }
}

async fn confirm_delete_note(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let lang = Language::from_headers(&headers);
    match db::get_entry(&state.pool, session.account_id, id).await {
        Ok(Some(entry)) => fieldlog_web::delete_note(&entry, &session.csrf, lang),
        Ok(None) => fieldlog_web::status_page(StatusPage::OwnedNotFound, lang),
        Err(_) => notebook_unavailable(lang),
    }
}

async fn delete_note(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> Response {
    if !valid_form(&headers, &state.origin, &session, &form.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let lang = Language::from_headers(&headers);
    match db::delete_entry(&state.pool, session.account_id, id, None).await {
        Ok(DeleteOutcome::Deleted) => Redirect::to(&format!("/notes?deleted={id}")).into_response(),
        Ok(DeleteOutcome::NotFound | DeleteOutcome::Conflict { .. }) => {
            fieldlog_web::status_page(StatusPage::OwnedNotFound, lang)
        }
        Err(_) => notebook_unavailable(lang),
    }
}

async fn restore_note(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> Response {
    if !valid_form(&headers, &state.origin, &session, &form.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let lang = Language::from_headers(&headers);
    match db::restore_entry(&state.pool, session.account_id, id).await {
        Ok(Some(_)) => Redirect::to(&format!("/notes/{id}")).into_response(),
        Ok(None) => fieldlog_web::status_page(StatusPage::OwnedNotFound, lang),
        Err(ApiError::AccountQuota) => fieldlog_web::status_page(StatusPage::QuotaReached, lang),
        Err(_) => notebook_unavailable(lang),
    }
}

/// Show the first page of notes.
///
/// After a deletion the page carries `?deleted=<id>` and offers to restore that note while the account can.
/// Any other query string redirects to the plain list.
async fn owned_list(
    State(WebState { pool, .. }): State<WebState>,
    Extension(session): Extension<Session>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    let deleted = match uri.query() {
        None => None,
        Some(query) => match query.strip_prefix("deleted=").and_then(|id| Uuid::parse_str(id).ok()) {
            Some(id) => Some(id),
            None => return Redirect::to("/notes").into_response(),
        },
    };
    let restorable = match deleted {
        Some(id) => match db::restorable_title(&pool, session.account_id, id).await {
            Ok(title) => title.map(|title| (id, title)),
            Err(_) => return notebook_unavailable(Language::from_headers(&headers)),
        },
        None => None,
    };
    let undo = restorable.as_ref().map(|(id, title)| UndoDeletion {
        id: *id,
        title,
        csrf: &session.csrf,
    });
    browse(&pool, &session, &ListQuery::default(), &headers, undo.as_ref()).await
}

async fn owned_map(
    State(WebState { pool, .. }): State<WebState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
) -> Response {
    let located = EntryPageQuery {
        has_location: Some(true),
        ..EntryPageQuery::default()
    };
    match db::matching_entries(&pool, session.account_id, &located).await {
        Ok(matching) => fieldlog_web::notes_map(&matching.entries, &headers, true),
        Err(_) => notebook_unavailable(Language::from_headers(&headers)),
    }
}

async fn owned_export(
    State(WebState { pool, .. }): State<WebState>,
    Extension(session): Extension<Session>,
    query: Result<Query<ExportQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    db::list_entries(&pool, session.account_id).await.map_or_else(
        |_| notebook_unavailable(Language::from_headers(&headers)),
        |entries| fieldlog_web::export_notes(&entries, query),
    )
}

async fn owned_search(
    State(WebState { pool, .. }): State<WebState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    Form(query): Form<ListQuery>,
) -> Response {
    browse(&pool, &session, &query, &headers, None).await
}

/// Narrow the account's notes in SQL with the list's search and filter, then let the list sort and page them.
///
/// A refresh that carries the change token of the shown list gets 204 No Content when no note changed since.
async fn browse(
    pool: &PgPool,
    session: &Session,
    query: &ListQuery,
    headers: &HeaderMap,
    undo: Option<&UndoDeletion<'_>>,
) -> Response {
    let lang = Language::from_headers(headers);
    let filters = EntryPageQuery {
        q: Some(query.search()),
        has_photo: query.has_photo(),
        has_location: query.has_location(),
        ..EntryPageQuery::default()
    };
    let refreshing = is_htmx_request(headers);
    if let Some(since) = query.since.as_deref().filter(|_| refreshing) {
        match db::entry_changes(pool, session.account_id, Some(since)).await {
            Ok(changes) if changes.entries.is_empty() && changes.deleted_ids.is_empty() => {
                return StatusCode::NO_CONTENT.into_response();
            }
            // An unreadable or expired token gets a fresh list, as a change would.
            Ok(_) | Err(ApiError::InvalidChangeToken | ApiError::ChangesExpired) => {}
            Err(_) => return notebook_unavailable(lang),
        }
    }
    db::matching_entries(pool, session.account_id, &filters)
        .await
        .map_or_else(
            |_| notebook_unavailable(lang),
            |matching| fieldlog_web::owned_notes(&matching.entries, query, &matching.since, headers, undo),
        )
}

async fn owned_detail(
    State(WebState { pool, .. }): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let lang = Language::from_headers(&headers);
    match db::get_entry(&pool, session.account_id, id).await {
        Ok(Some(entry)) => fieldlog_web::owned_note(&entry, &headers),
        Ok(None) => fieldlog_web::status_page(StatusPage::OwnedNotFound, lang),
        Err(_) => notebook_unavailable(lang),
    }
}

async fn owned_photo(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path((id, photo_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let media = MediaId::Photo(photo_id);
    match load_entry_object(&state.pool, &state.photos, session.account_id, id, media).await {
        Ok(Some(jpeg)) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => media_unavailable(),
    }
}

async fn owned_audio(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path((id, audio_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Response {
    let media = MediaId::Audio(audio_id);
    match load_entry_object(&state.pool, &state.photos, session.account_id, id, media).await {
        Ok(Some(clip)) => private_media(clip, AUDIO_CONTENT_TYPE, &headers),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => media_unavailable(),
    }
}

/// The answer to a photo or clip request that the database or object storage could not serve.
fn media_unavailable() -> Response {
    tracing::warn!("authenticated notebook photo or audio retrieval failed");
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}

fn notebook_unavailable(lang: Language) -> Response {
    tracing::warn!("authenticated notebook query failed");
    fieldlog_web::status_page(StatusPage::OwnedUnavailable, lang)
}
