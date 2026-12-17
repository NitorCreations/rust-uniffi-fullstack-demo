//! Lightweight loopback server for Docker-free Playwright browser tests of `fieldlog-web`.

use std::collections::HashMap;
use std::future::Future;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{self, Write as _};
use std::sync::{Arc, Mutex};

use api_types::{
    AUDIO_CONTENT_TYPE, Entry, EntryAudio, EntryLocation, EntryPhoto, ExportQuery, MAX_PHOTOS_PER_ENTRY, NewEntry,
    PHOTO_MAX_BYTES, ValidationError,
};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use clap::{Parser, ValueEnum};
use fieldlog_web::{
    EditNoteDraft, EditNoteIssue, FormSession, Language, LanguageForm, ListQuery, NewNoteDraft, NewNoteIssue, Notebook,
    NotebookUnavailable, SignedIn, StatusPage, UndoDeletion, account_page, confirm_deletion, delete_note,
    deletion_entry, deletion_status, edit_note, export_notes, language_switch, marketing_router, new_note,
    notebook_assets, notebook_router, notes_map, owned_note, owned_notes, parse_observed_time, parse_tag_text,
    saved_note, status_page, viewer_time_zone,
};
use fieldlog_web_common::download::private_media;
use fieldlog_web_common::is_list_poll;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use tokio::net::TcpListener;
use uuid::Uuid;

/// Minimal valid 1x1 baseline JPEG without EXIF/APP metadata.
const SAMPLE_JPEG: &[u8] = &[
    0xff, 0xd8, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x03, 0x02, 0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x03,
    0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04, 0x05, 0x0a, 0x07, 0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b,
    0x0a, 0x0b, 0x0b, 0x0d, 0x0e, 0x12, 0x10, 0x0d, 0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10, 0x11, 0x13, 0x14,
    0x15, 0x15, 0x15, 0x0c, 0x0f, 0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff, 0xc0, 0x00, 0x0b, 0x08,
    0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xda, 0x00, 0x08, 0x01,
    0x01, 0x00, 0x00, 0x3f, 0x00, 0xd2, 0xcf, 0x20, 0xff, 0xd9,
];

/// A two-second AAC clip that every seeded audio clip plays.
const SAMPLE_AUDIO: &[u8] = include_bytes!("../../crates/api-types/tests/fixtures/audio/two-seconds.m4a");

/// The largest form body the fixture reads, room for every photo a note holds and its text fields.
const MAX_BODY_BYTES: usize = PHOTO_MAX_BYTES * MAX_PHOTOS_PER_ENTRY + 64 * 1024;
const FIXTURE_CSRF: &str = "fixture-csrf-token";
/// The fixture has one account, so every form shares its draft scope.
const FIXTURE_FORM: FormSession<'static> = FormSession {
    csrf: FIXTURE_CSRF,
    draft_scope: "fixture",
};

/// Serve the browser notebook from memory on a free loopback port, and print the address when ready.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// Which notebook to serve.
    #[arg(long, value_enum, default_value_t = Mode::Preview)]
    mode: Mode,
}

#[derive(Clone, Default)]
struct FixtureStore {
    inner: Arc<Mutex<FixtureData>>,
}

struct FixtureData {
    entries: Vec<Entry>,
    /// Notes deleted since the last reset, which the list can still restore.
    deleted: Vec<Entry>,
    /// Uploaded JPEGs by photo ID. Seeded photos show the sample JPEG.
    photos: HashMap<Uuid, Vec<u8>>,
    fail_next_search: bool,
    fail_next_save: Option<SaveFailure>,
    session_expired: bool,
}

/// The fields of a multipart new-note form.
#[derive(Default)]
struct NoteForm {
    csrf: String,
    revision: String,
    photos_listed: bool,
    keep_photos: Vec<Uuid>,
    remove_audio: bool,
    title: String,
    note: String,
    tags: String,
    observed_at: String,
    observed_original: String,
    latitude: String,
    longitude: String,
    photos: Vec<Vec<u8>>,
}

#[derive(Deserialize)]
struct DeleteForm {
    csrf: String,
}

#[derive(Deserialize)]
struct ControlSeed {
    #[serde(default)]
    count: usize,
}

#[derive(Deserialize)]
struct ControlNote {
    title: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    observed_at: Option<Timestamp>,
    #[serde(default)]
    photo: bool,
    #[serde(default)]
    audio: bool,
    #[serde(default)]
    located: bool,
    /// Comma-separated tags.
    #[serde(default)]
    tags: String,
}

#[derive(Deserialize)]
struct ControlSaveFailure {
    kind: SaveFailure,
}

/// How the next note form submission fails.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SaveFailure {
    /// The account's storage quota is full.
    Quota,
    /// The notebook cannot be read, so not even the form can be shown.
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Mode {
    /// The device-local notebook, which needs no sign-in.
    Preview,
    /// The notebook of a signed-in account.
    Owned,
}

impl NoteForm {
    fn parse(body: &[u8], boundary: &str) -> Self {
        let mut form = Self::default();
        for (name, value) in parse_multipart(body, boundary) {
            let text = || String::from_utf8_lossy(value).into_owned();
            match name.as_str() {
                "csrf" => form.csrf = text(),
                "revision" => form.revision = text(),
                "photos_listed" => form.photos_listed = text() == "true",
                "keep_photo" => form.keep_photos.extend(Uuid::parse_str(&text()).ok()),
                "remove_audio" => form.remove_audio = text() == "true",
                "title" => form.title = text(),
                "note" => form.note = text(),
                "tags" => form.tags = text(),
                "observed_at" => form.observed_at = text(),
                "observed_original" => form.observed_original = text(),
                "latitude" => form.latitude = text(),
                "longitude" => form.longitude = text(),
                "photo" if !value.is_empty() => form.photos.push(value.to_vec()),
                _ => {}
            }
        }
        form
    }
}

impl Notebook for FixtureStore {
    fn entries(&self) -> impl Future<Output = Result<Vec<Entry>, NotebookUnavailable>> + Send {
        let result = self.inner.lock().map_err(|_| NotebookUnavailable).and_then(|mut data| {
            if data.fail_next_search {
                data.fail_next_search = false;
                return Err(NotebookUnavailable);
            }
            Ok(data.entries.clone())
        });
        std::future::ready(result)
    }

    fn entry(&self, id: Uuid) -> impl Future<Output = Result<Option<Entry>, NotebookUnavailable>> + Send {
        let result = self
            .inner
            .lock()
            .map_err(|_| NotebookUnavailable)
            .map(|data| data.entries.iter().find(|entry| entry.id == id).cloned());
        std::future::ready(result)
    }

    fn photo(
        &self,
        id: Uuid,
        photo: Uuid,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send {
        let result = self
            .inner
            .lock()
            .map_err(|_| NotebookUnavailable)
            .map(|data| data.photo(id, photo));
        std::future::ready(result)
    }

    fn audio(
        &self,
        id: Uuid,
        audio: Uuid,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send {
        let result = self
            .inner
            .lock()
            .map_err(|_| NotebookUnavailable)
            .map(|data| data.audio(id, audio));
        std::future::ready(result)
    }
}

impl FixtureData {
    /// The JPEG of one of an entry's photos, or `None` when the entry has no such photo.
    fn photo(&self, id: Uuid, photo: Uuid) -> Option<Vec<u8>> {
        self.entries
            .iter()
            .find(|entry| entry.id == id && entry.photos.iter().any(|saved| saved.id == photo))
            .map(|_| {
                self.photos
                    .get(&photo)
                    .map_or_else(|| SAMPLE_JPEG.to_vec(), Clone::clone)
            })
    }
}

impl FixtureData {
    /// The sample clip when the entry has an audio clip with this ID, or `None`.
    fn audio(&self, id: Uuid, audio: Uuid) -> Option<Vec<u8>> {
        self.entries
            .iter()
            .any(|entry| entry.id == id && entry.audio.is_some_and(|saved| saved.id == audio))
            .then(|| SAMPLE_AUDIO.to_vec())
    }
}

impl Default for FixtureData {
    fn default() -> Self {
        Self {
            entries: default_entries(),
            deleted: Vec::new(),
            photos: HashMap::new(),
            fail_next_search: false,
            fail_next_save: None,
            session_expired: false,
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let store = FixtureStore::default();
    let controls = Router::new()
        .route("/__test/reset", post(control_reset))
        .route("/__test/empty", post(control_empty))
        .route("/__test/add", post(control_add))
        .route("/__test/update/{id}", post(control_update))
        .route("/__test/fail-next", post(control_fail_next))
        .route("/__test/fail-next-save", post(control_fail_next_save))
        .route("/__test/expire-session", post(control_expire_session))
        .route("/__test/restore-session", post(control_restore_session))
        .with_state(store.clone());

    let app = match cli.mode {
        Mode::Owned => marketing_router(false)
            .layer(middleware::from_fn_with_state(store.clone(), owned_marketing_session))
            .merge(notebook_assets())
            .merge(owned_fixture_router(store))
            .merge(controls),
        Mode::Preview => marketing_router(true).merge(notebook_router(store)).merge(controls),
    };

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    println!("READY http://localhost:{port}");
    io::stdout().flush()?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn owned_marketing_session(State(store): State<FixtureStore>, mut request: Request, next: Next) -> Response {
    if request.uri().path().starts_with("/assets/") {
        return next.run(request).await;
    }
    let signed_in = store.inner.lock().is_ok_and(|data| !data.session_expired);
    request.extensions_mut().insert(SignedIn(signed_in));
    next.run(request).await
}

fn owned_fixture_router(store: FixtureStore) -> Router {
    Router::new()
        .route(
            "/auth/login",
            get(|| async {
                Html(
                    "<!doctype html><html><head><link rel=\"icon\" href=\"/assets/fieldlog-icon.svg\" type=\"image/svg+xml\"></head><body><h1>Sign in</h1></body></html>",
                )
            }),
        )
        .route("/language", post(owned_language_switch))
        .route("/notes", get(owned_list).post(owned_search))
        .route("/notes/map", get(owned_map))
        .route("/notes/export", get(owned_export))
        .route("/notes/new", get(owned_new_form).post(owned_new_save))
        .route("/notes/{id}", get(owned_detail))
        .route("/notes/{id}/photos/{photo_id}", get(owned_photo))
        .route("/notes/{id}/audio/{audio_id}", get(owned_audio))
        .route("/notes/{id}/edit", get(owned_edit_form).post(owned_edit_save))
        .route("/notes/{id}/delete", get(owned_delete_form).post(owned_delete_confirm))
        .route("/notes/{id}/restore", post(owned_restore))
        .route("/account", get(owned_account))
        .route(
            "/account/delete",
            get(|headers: HeaderMap| async move { deletion_entry(Language::from_headers(&headers)) }),
        )
        .route(
            "/account/delete/confirm",
            get(|headers: HeaderMap| async move { confirm_deletion(FIXTURE_CSRF, Language::from_headers(&headers)) }),
        )
        .route(
            "/account/delete/status",
            get(|headers: HeaderMap| async move { deletion_status(false, Language::from_headers(&headers)) }),
        )
        .route(
            "/account/delete/status-missing",
            get(|headers: HeaderMap| async move {
                status_page(StatusPage::DeletionStatusMissing, Language::from_headers(&headers))
            }),
        )
        .with_state(store)
}

async fn owned_language_switch(Form(form): Form<LanguageForm>) -> Response {
    language_switch(&form, false)
}

fn expired_response(headers: &HeaderMap, photo: bool) -> Response {
    if photo || is_list_poll(headers) {
        StatusCode::UNAUTHORIZED.into_response()
    } else if headers.get("hx-request").is_some_and(|value| value == "true") {
        (StatusCode::UNAUTHORIZED, [("HX-Redirect", "/auth/login")]).into_response()
    } else {
        Redirect::to("/auth/login").into_response()
    }
}

/// Sends an expired session back to the form after sign-in, as the backend does.
fn expired_form_response(headers: &HeaderMap, path: &str) -> Response {
    if headers.get("hx-request").is_some_and(|value| value == "true") {
        expired_response(headers, false)
    } else {
        Redirect::to(&format!("/auth/login?return_to={path}")).into_response()
    }
}

async fn owned_list(State(store): State<FixtureStore>, uri: axum::http::Uri, headers: HeaderMap) -> Response {
    let deleted = match uri.query() {
        None => None,
        Some(query) => match query.strip_prefix("deleted=").and_then(|id| Uuid::parse_str(id).ok()) {
            Some(id) => Some(id),
            None => return Redirect::to("/notes").into_response(),
        },
    };
    browse_owned(&store, &ListQuery::default(), &headers, deleted)
}

async fn owned_export(
    State(store): State<FixtureStore>,
    query: Result<Query<ExportQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    export_notes(&data.entries, query)
}

async fn owned_map(State(store): State<FixtureStore>, headers: HeaderMap) -> Response {
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    notes_map(&data.entries, &headers, true)
}

async fn owned_search(State(store): State<FixtureStore>, headers: HeaderMap, Form(query): Form<ListQuery>) -> Response {
    browse_owned(&store, &query, &headers, None)
}

fn browse_owned(store: &FixtureStore, query: &ListQuery, headers: &HeaderMap, deleted: Option<Uuid>) -> Response {
    let lang = Language::from_headers(headers);
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(headers, false);
    }
    if data.fail_next_search {
        data.fail_next_search = false;
        return status_page(StatusPage::OwnedUnavailable, lang);
    }
    // The fixture's change token is a digest of the stored notes, so any change gives a new one.
    let mut hasher = DefaultHasher::new();
    format!("{:?}", data.entries).hash(&mut hasher);
    let since = hasher.finish().to_string();
    let refreshing = headers.get("hx-request").is_some_and(|value| value == "true");
    if refreshing && query.since.as_deref() == Some(since.as_str()) {
        return StatusCode::NO_CONTENT.into_response();
    }
    let undo = deleted
        .and_then(|id| data.deleted.iter().find(|entry| entry.id == id))
        .map(|entry| UndoDeletion {
            id: entry.id,
            title: &entry.title,
            csrf: FIXTURE_CSRF,
        });
    owned_notes(&data.entries, query, &since, headers, undo.as_ref())
}

async fn owned_detail(State(store): State<FixtureStore>, Path(id): Path<Uuid>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    data.entries.iter().find(|entry| entry.id == id).map_or_else(
        || status_page(StatusPage::OwnedNotFound, lang),
        |entry| owned_note(entry, &headers),
    )
}

async fn owned_photo(
    State(store): State<FixtureStore>,
    Path((id, photo_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Response {
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, true);
    }
    data.photo(id, photo_id).map_or_else(
        || StatusCode::NOT_FOUND.into_response(),
        |bytes| ([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response(),
    )
}

async fn owned_audio(
    State(store): State<FixtureStore>,
    Path((id, audio_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Response {
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, true);
    }
    data.audio(id, audio_id).map_or_else(
        || StatusCode::NOT_FOUND.into_response(),
        |bytes| private_media(bytes, AUDIO_CONTENT_TYPE, &headers),
    )
}

async fn owned_new_form(State(store): State<FixtureStore>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_form_response(&headers, "/notes/new");
    }
    new_note(FIXTURE_FORM, Uuid::now_v7(), None, None, lang)
}

async fn owned_new_save(State(store): State<FixtureStore>, headers: HeaderMap, request: Request) -> Response {
    let lang = Language::from_headers(&headers);
    let expired = store.inner.lock().is_ok_and(|data| data.session_expired);
    if expired {
        return expired_form_response(&headers, "/notes/new");
    }
    let Some(boundary) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(extract_boundary)
    else {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    };
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let NoteForm {
        csrf,
        title,
        note,
        tags,
        latitude,
        longitude,
        photos,
        ..
    } = NoteForm::parse(&body, boundary);
    let location = parse_fixture_location(&latitude, &longitude);
    let draft = NewNoteDraft {
        title: &title,
        note: &note,
        tags: &tags,
        location,
    };
    if csrf != FIXTURE_CSRF {
        return new_note(
            FIXTURE_FORM,
            Uuid::now_v7(),
            Some(draft),
            Some(NewNoteIssue::StaleForm),
            lang,
        );
    }
    let failure = store.inner.lock().ok().and_then(|mut data| data.fail_next_save.take());
    if failure == Some(SaveFailure::Unavailable) {
        return status_page(StatusPage::OwnedUnavailable, lang);
    }
    let photo_issue = if failure == Some(SaveFailure::Quota) {
        Some(NewNoteIssue::QuotaReached)
    } else if photos.len() > MAX_PHOTOS_PER_ENTRY {
        Some(NewNoteIssue::Validation(&ValidationError::InvalidPhotoList))
    } else if photos.iter().any(|bytes| bytes.len() > PHOTO_MAX_BYTES) {
        Some(NewNoteIssue::PhotoTooLarge)
    } else if !photos.iter().all(|bytes| is_jpeg(bytes)) {
        Some(NewNoteIssue::InvalidPhoto)
    } else {
        None
    };
    if let Some(issue) = photo_issue {
        return new_note(FIXTURE_FORM, Uuid::now_v7(), Some(draft), Some(issue), lang);
    }
    let mut new_entry = NewEntry::new(title.clone(), Some(note.clone()));
    new_entry.location = location;
    new_entry.tags = parse_tag_text(&tags);
    let normalized = match new_entry.normalized() {
        Ok(entry) => entry,
        Err(issue) => {
            return new_note(
                FIXTURE_FORM,
                Uuid::now_v7(),
                Some(draft),
                Some(NewNoteIssue::Validation(&issue)),
                lang,
            );
        }
    };
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let id = Uuid::now_v7();
    let photos = store_photos(&mut data.photos, photos);
    let observed = "2026-10-04T09:15:00Z".parse().unwrap_or(Timestamp::UNIX_EPOCH);
    data.entries.insert(
        0,
        Entry {
            id,
            revision: 1,
            title: normalized.title,
            note: normalized.note,
            created_at: observed,
            observed_at: observed,
            location: normalized.location,
            photos,
            audio: None,
            tags: normalized.tags,
        },
    );
    saved_note(id)
}

fn extract_boundary(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|param| {
        let (key, value) = param.trim().split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("boundary")
            .then(|| value.trim().trim_matches('"'))
            .filter(|boundary| !boundary.is_empty())
    })
}

fn parse_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<(String, &'a [u8])> {
    let delimiter = format!("--{boundary}");
    let delim = delimiter.as_bytes();
    let mut parts = Vec::new();
    let mut pos = 0;
    while let Some(start) = find_bytes(body.get(pos..).unwrap_or_default(), delim) {
        let after = pos.saturating_add(start).saturating_add(delim.len());
        let Some(rest) = body.get(after..) else { break };
        if rest.starts_with(b"--") {
            break;
        }
        let Some(rest) = rest.strip_prefix(b"\r\n") else {
            pos = after;
            continue;
        };
        let content_start = after.saturating_add(2);
        let Some(next) = find_bytes(rest, delim) else { break };
        let part = rest.get(..next).unwrap_or_default();
        let part = part.strip_suffix(b"\r\n").unwrap_or(part);
        if let Some(split) = find_bytes(part, b"\r\n\r\n") {
            let headers = std::str::from_utf8(part.get(..split).unwrap_or_default()).unwrap_or_default();
            let value = part.get(split.saturating_add(4)..).unwrap_or_default();
            if let Some(name) = extract_field_name(headers) {
                parts.push((name.to_owned(), value));
            }
        }
        pos = content_start.saturating_add(next);
    }
    parts
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn extract_field_name(headers: &str) -> Option<&str> {
    let marker = "name=\"";
    let start = headers.find(marker)?.saturating_add(marker.len());
    let rest = headers.get(start..)?;
    let end = rest.find('"')?;
    rest.get(..end)
}

fn parse_fixture_location(lat: &str, lon: &str) -> Option<EntryLocation> {
    let (lat, lon) = (lat.trim(), lon.trim());
    if lat.is_empty() && lon.is_empty() {
        return None;
    }
    Some(EntryLocation {
        latitude: lat.parse::<f64>().unwrap_or(f64::NAN),
        longitude: lon.parse::<f64>().unwrap_or(f64::NAN),
    })
}

async fn owned_edit_form(State(store): State<FixtureStore>, Path(id): Path<Uuid>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_form_response(&headers, &format!("/notes/{id}/edit"));
    }
    data.entries.iter().find(|entry| entry.id == id).map_or_else(
        || status_page(StatusPage::OwnedNotFound, lang),
        |entry| edit_note(entry, FIXTURE_FORM, None, None, lang, &viewer_time_zone(&headers)),
    )
}

async fn owned_edit_save(
    State(store): State<FixtureStore>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    request: Request,
) -> Response {
    let lang = Language::from_headers(&headers);
    let Some(boundary) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(extract_boundary)
    else {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    };
    let Ok(body) = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let form = NoteForm::parse(&body, boundary);
    let time_zone = viewer_time_zone(&headers);
    let Ok(revision) = form.revision.parse::<u64>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_form_response(&headers, &format!("/notes/{id}/edit"));
    }
    let failure = data.fail_next_save.take();
    if failure == Some(SaveFailure::Unavailable) {
        return status_page(StatusPage::OwnedUnavailable, lang);
    }
    let FixtureData { entries, photos, .. } = &mut *data;
    let Some(entry) = entries.iter_mut().find(|entry| entry.id == id) else {
        return status_page(StatusPage::OwnedNotFound, lang);
    };
    let location = parse_fixture_location(&form.latitude, &form.longitude);
    let draft = EditNoteDraft {
        title: &form.title,
        note: &form.note,
        tags: &form.tags,
        observed_at: &form.observed_at,
        observed_original: &form.observed_original,
        revision,
        location,
        keep_photo_ids: form.photos_listed.then_some(form.keep_photos.as_slice()),
        remove_audio: form.remove_audio,
    };
    if form.csrf != FIXTURE_CSRF {
        return edit_note(
            entry,
            FIXTURE_FORM,
            Some(draft),
            Some(EditNoteIssue::StaleForm),
            lang,
            &time_zone,
        );
    }
    let kept: Vec<EntryPhoto> = if form.photos_listed {
        form.keep_photos
            .iter()
            .filter_map(|keep| entry.photos.iter().find(|photo| photo.id == *keep).copied())
            .collect()
    } else {
        entry.photos.clone()
    };
    let quota_issue = failure.map(|_| EditNoteIssue::QuotaReached);
    if let Some(issue) = quota_issue.or_else(|| edit_photo_issue(kept.len(), &form.photos)) {
        return edit_note(entry, FIXTURE_FORM, Some(draft), Some(issue), lang, &time_zone);
    }
    let normalized = match edit_content(&form, location, &time_zone) {
        Ok(normalized) => normalized,
        Err(issue) => {
            return edit_note(
                entry,
                FIXTURE_FORM,
                Some(draft),
                Some(EditNoteIssue::Validation(&issue)),
                lang,
                &time_zone,
            );
        }
    };
    if entry.revision != revision {
        return edit_note(entry, FIXTURE_FORM, Some(draft), None, lang, &time_zone);
    }
    entry.title = normalized.title;
    entry.note = normalized.note;
    entry.location = normalized.location;
    entry.tags = normalized.tags;
    if let Some(observed_at) = normalized.observed_at {
        entry.observed_at = observed_at;
    }
    for removed in entry.photos.iter().filter(|photo| !kept.contains(photo)) {
        photos.remove(&removed.id);
    }
    entry.photos = kept;
    entry.photos.extend(store_photos(photos, form.photos));
    entry.audio = entry.audio.filter(|_| !form.remove_audio);
    entry.revision = entry.revision.saturating_add(1);
    saved_note(id)
}

/// Why an edit form cannot add its photos to the ones it keeps, if it cannot.
fn edit_photo_issue(kept: usize, added: &[Vec<u8>]) -> Option<EditNoteIssue<'static>> {
    if kept.saturating_add(added.len()) > MAX_PHOTOS_PER_ENTRY {
        Some(EditNoteIssue::Validation(&ValidationError::InvalidPhotoList))
    } else if !added.iter().all(|bytes| is_jpeg(bytes)) {
        Some(EditNoteIssue::InvalidPhoto)
    } else {
        None
    }
}

/// The checked content an edit form asks for, with the observation time it changes to, if any.
fn edit_content(
    form: &NoteForm,
    location: Option<EntryLocation>,
    time_zone: &TimeZone,
) -> Result<NewEntry, ValidationError> {
    let mut update = NewEntry::new(form.title.clone(), Some(form.note.clone()));
    update.location = location;
    update.tags = parse_tag_text(&form.tags);
    update.observed_at = parse_observed_time(&form.observed_at, &form.observed_original, time_zone)?;
    update.normalized()
}

async fn owned_delete_form(State(store): State<FixtureStore>, Path(id): Path<Uuid>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    data.entries.iter().find(|entry| entry.id == id).map_or_else(
        || status_page(StatusPage::OwnedNotFound, lang),
        |entry| delete_note(entry, FIXTURE_CSRF, lang),
    )
}

async fn owned_delete_confirm(
    State(store): State<FixtureStore>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> Response {
    let lang = Language::from_headers(&headers);
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    if form.csrf != FIXTURE_CSRF {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(index) = data.entries.iter().position(|entry| entry.id == id) else {
        return status_page(StatusPage::OwnedNotFound, lang);
    };
    let entry = data.entries.remove(index);
    data.deleted.push(entry);
    Redirect::to(&format!("/notes?deleted={id}")).into_response()
}

async fn owned_restore(
    State(store): State<FixtureStore>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Form(form): Form<DeleteForm>,
) -> Response {
    let lang = Language::from_headers(&headers);
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    if form.csrf != FIXTURE_CSRF {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(index) = data.deleted.iter().position(|entry| entry.id == id) else {
        return status_page(StatusPage::OwnedNotFound, lang);
    };
    let mut entry = data.deleted.remove(index);
    entry.revision = entry.revision.saturating_add(1);
    data.entries.push(entry);
    data.entries.sort_by_key(|entry| std::cmp::Reverse(entry.observed_at));
    Redirect::to(&format!("/notes/{id}")).into_response()
}

async fn owned_account(State(store): State<FixtureStore>, headers: HeaderMap) -> Response {
    let Ok(data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if data.session_expired {
        return expired_response(&headers, false);
    }
    account_page(
        FIXTURE_CSRF,
        Some("https://id.example.test/account"),
        Language::from_headers(&headers),
    )
}

async fn control_reset(State(store): State<FixtureStore>, Form(seed): Form<ControlSeed>) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    data.fail_next_search = false;
    data.fail_next_save = None;
    data.session_expired = false;
    data.photos.clear();
    data.deleted.clear();
    data.entries = if seed.count > 0 {
        (0..seed.count).map(numbered_entry).collect()
    } else {
        default_entries()
    };
    StatusCode::NO_CONTENT
}

async fn control_empty(State(store): State<FixtureStore>) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    data.entries.clear();
    data.photos.clear();
    StatusCode::NO_CONTENT
}

async fn control_add(State(store): State<FixtureStore>, Form(note): Form<ControlNote>) -> Response {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let now = Timestamp::now();
    let entry = Entry {
        id: Uuid::now_v7(),
        revision: 1,
        title: note.title,
        note: note.note.filter(|value| !value.is_empty()),
        created_at: now,
        observed_at: note.observed_at.unwrap_or(now),
        location: note.located.then_some(EntryLocation {
            latitude: 61.5,
            longitude: 23.75,
        }),
        photos: sample_photos(note.photo),
        audio: sample_audio(note.audio),
        tags: parse_tag_text(&note.tags),
    };
    let id = entry.id.to_string();
    data.entries.insert(0, entry);
    (StatusCode::CREATED, id).into_response()
}

async fn control_update(
    State(store): State<FixtureStore>,
    Path(id): Path<Uuid>,
    Form(note): Form<ControlNote>,
) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    let Some(entry) = data.entries.iter_mut().find(|entry| entry.id == id) else {
        return StatusCode::NOT_FOUND;
    };
    entry.title = note.title;
    entry.note = note.note.filter(|value| !value.is_empty());
    entry.revision = entry.revision.saturating_add(1);
    StatusCode::NO_CONTENT
}

async fn control_fail_next(State(store): State<FixtureStore>) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    data.fail_next_search = true;
    StatusCode::NO_CONTENT
}

async fn control_fail_next_save(
    State(store): State<FixtureStore>,
    Form(failure): Form<ControlSaveFailure>,
) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    data.fail_next_save = Some(failure.kind);
    StatusCode::NO_CONTENT
}

async fn control_expire_session(State(store): State<FixtureStore>) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    data.session_expired = true;
    StatusCode::NO_CONTENT
}

async fn control_restore_session(State(store): State<FixtureStore>) -> StatusCode {
    let Ok(mut data) = store.inner.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    data.session_expired = false;
    StatusCode::NO_CONTENT
}

fn default_entries() -> Vec<Entry> {
    let observed = "2026-10-04T09:15:00Z".parse().unwrap_or(Timestamp::UNIX_EPOCH);
    vec![
        Entry {
            id: Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0001),
            revision: 1,
            title: "Moss after the rain".into(),
            note: Some("Wet granite along the north ridge.".into()),
            created_at: observed,
            observed_at: observed,
            location: Some(EntryLocation {
                latitude: 60.125,
                longitude: 24.9375,
            }),
            photos: sample_photos(true),
            audio: sample_audio(true),
            tags: vec!["moss".into(), "ridge".into()],
        },
        Entry {
            id: Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0000_0002),
            revision: 1,
            title: "Pine cone count".into(),
            note: Some("Dry south clearing.".into()),
            created_at: observed,
            observed_at: observed,
            location: None,
            photos: Vec::new(),
            audio: None,
            tags: vec!["count".into()],
        },
    ]
}

fn numbered_entry(index: usize) -> Entry {
    let observed = "2026-10-04T09:15:00Z".parse().unwrap_or(Timestamp::UNIX_EPOCH);
    let ordinal = index.saturating_add(1);
    Entry {
        id: Uuid::from_u128(0x0199_0000_0000_7000_8000_0000_0001_0000_u128.saturating_add(ordinal as u128)),
        revision: 1,
        title: format!("Field observation {ordinal:02}"),
        note: Some(format!("Synthetic pagination note {ordinal:02}")),
        created_at: observed,
        observed_at: observed,
        location: (index == 0).then_some(EntryLocation {
            latitude: 60.125,
            longitude: 24.9375,
        }),
        photos: sample_photos(index == 0),
        audio: None,
        tags: Vec::new(),
    }
}

/// Keep uploaded JPEGs under new photo IDs and describe them in upload order.
fn store_photos(store: &mut HashMap<Uuid, Vec<u8>>, jpegs: Vec<Vec<u8>>) -> Vec<EntryPhoto> {
    jpegs
        .into_iter()
        .map(|bytes| {
            let photo = EntryPhoto {
                id: Uuid::now_v7(),
                byte_size: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
            };
            store.insert(photo.id, bytes);
            photo
        })
        .collect()
}

/// Whether the bytes start and end like a JPEG, which is all the fixture checks.
fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9])
}

/// An audio clip entry for a note that plays the sample clip, or none.
fn sample_audio(present: bool) -> Option<EntryAudio> {
    present.then(|| EntryAudio {
        id: Uuid::now_v7(),
        byte_size: u32::try_from(SAMPLE_AUDIO.len()).unwrap_or(u32::MAX),
        duration_ms: 2_043,
    })
}

/// One photo entry for a note that shows the sample JPEG, or none.
fn sample_photos(present: bool) -> Vec<EntryPhoto> {
    present
        .then(|| EntryPhoto {
            id: Uuid::now_v7(),
            byte_size: u32::try_from(SAMPLE_JPEG.len()).unwrap_or(u32::MAX),
        })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use clap::error::ErrorKind;

    use super::{Cli, Mode};

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["playwright_fixture"], args].concat())
    }

    #[test]
    fn serves_the_preview_notebook_unless_another_mode_is_given() {
        assert_eq!(parse(&[]).unwrap().mode, Mode::Preview);
        assert_eq!(parse(&["--mode", "preview"]).unwrap().mode, Mode::Preview);
        assert_eq!(parse(&["--mode", "owned"]).unwrap().mode, Mode::Owned);
    }

    #[test]
    fn rejects_unknown_arguments_and_prints_help_and_version() {
        for (args, kind) in [
            (&["--mode", "other"][..], ErrorKind::InvalidValue),
            (&["--unknown"], ErrorKind::UnknownArgument),
            (&["-h"], ErrorKind::DisplayHelp),
            (&["--help"], ErrorKind::DisplayHelp),
            (&["-V"], ErrorKind::DisplayVersion),
            (&["--version"], ErrorKind::DisplayVersion),
        ] {
            assert_eq!(parse(args).unwrap_err().kind(), kind, "{args:?}");
        }
    }
}
