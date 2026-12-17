//! Authenticated notebook, account, deletion, and status page renderers.

use api_types::{
    Entry, EntryLocation, ExportQuery, MAX_PHOTOS_PER_ENTRY, NOTE_MAX_CHARS, PHOTO_MAX_BYTES, PHOTO_MAX_DIMENSION,
    TITLE_MAX_CHARS, ValidationError, export_entries,
};
use axum::extract::Query;
use axum::extract::rejection::QueryRejection;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use fieldlog_web_common::download::attachment;
use fieldlog_web_common::language_cookie_header;
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use serde::Deserialize;
use uuid::Uuid;

use crate::i18n::{Copy as WebCopy, Language, WebLanguage, viewer_time_zone};

use super::listing::ListQuery;
use super::notebook::{VARY_NOTES, render_list};
use super::templates::{
    AccountPage, AudioChoice, DeleteNotePage, DeletionPage, EditIssueTarget, EditPage, MapPage, MessageSpec,
    NewNotePage, NotePage, NoteView, PhotoChoice, ProviderPage, render_html, render_message,
};

/// Submitted language preference form for `POST /language`.
#[derive(Debug, Deserialize)]
pub struct LanguageForm {
    /// Requested language code (`en` or `fi`).
    #[serde(default)]
    pub lang: String,
    /// Relative same-origin path to return to after saving the preference.
    #[serde(default)]
    pub return_to: String,
}

/// Request extension set by session-aware middleware to indicate whether the visitor is signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignedIn(pub bool);

/// Preserved form values when re-rendering the new-note form after a validation or upload error.
#[derive(Clone, Copy, Debug, Default)]
pub struct NewNoteDraft<'a> {
    /// Submitted title text.
    pub title: &'a str,
    /// Submitted optional note text.
    pub note: &'a str,
    /// Submitted tags, separated by commas.
    pub tags: &'a str,
    /// Submitted optional WGS84 coordinates.
    pub location: Option<EntryLocation>,
}

/// Preserved form values when re-rendering the edit-note form after a validation error or conflict.
#[derive(Clone, Copy, Debug)]
pub struct EditNoteDraft<'a> {
    /// Submitted title text.
    pub title: &'a str,
    /// Submitted optional note text.
    pub note: &'a str,
    /// Submitted tags, separated by commas.
    pub tags: &'a str,
    /// Submitted observation time as `datetime-local` text in the viewer's time zone.
    pub observed_at: &'a str,
    /// The observation time the form showed when it was rendered, in the same form.
    /// Text equal to it keeps the stored time to the second.
    pub observed_original: &'a str,
    /// Revision submitted by the form.
    pub revision: u64,
    /// Submitted WGS84 coordinates, or none when the form removes the location.
    pub location: Option<EntryLocation>,
    /// Saved photos the form keeps, or `None` when it keeps every photo.
    pub keep_photo_ids: Option<&'a [Uuid]>,
    /// Whether the form removes the saved audio clip.
    pub remove_audio: bool,
}

/// Tile images that the notes map loads, one per zoom level and position.
const MAP_TILE_URL: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";

/// Content security policy of the notes map, which also allows its tile host.
/// Other notebook pages keep their stricter policy, so only opening the map contacts the tile host.
pub const MAP_CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' blob: https://tile.openstreetmap.org; base-uri 'none'; frame-ancestors 'none'; form-action 'self'; object-src 'none'";

/// What a signed-in note form needs from the browser session.
#[derive(Clone, Copy, Debug)]
pub struct FormSession<'a> {
    /// Session CSRF token for the form.
    pub csrf: &'a str,
    /// Account-scoped name under which the browser keeps unsaved form text.
    pub draft_scope: &'a str,
}

/// A note the account just deleted, which the list offers to restore.
#[derive(Clone, Copy, Debug)]
pub struct UndoDeletion<'a> {
    /// ID of the deleted note.
    pub id: Uuid,
    /// Title of the deleted note, shown in the banner.
    pub title: &'a str,
    /// Session CSRF token for the restore form.
    pub csrf: &'a str,
}

struct FormattedLocation {
    latitude: String,
    longitude: String,
    coordinates: String,
}

/// Validation or upload issue displayed on the new-note form.
#[derive(Clone, Copy, Debug)]
pub enum NewNoteIssue<'a> {
    /// Entry metadata validation failure from `api-types`.
    Validation(&'a ValidationError),
    /// Uploaded photo bytes were not a valid JPEG within the allowed dimensions.
    InvalidPhoto,
    /// Uploaded photo exceeded [`PHOTO_MAX_BYTES`].
    PhotoTooLarge,
    /// The upload timed out, concurrency capacity was reached, or the note could not be stored.
    UploadUnavailable,
    /// The note does not fit in the account's storage quota.
    QuotaReached,
    /// The form's CSRF token no longer matches the session, for example after signing in again elsewhere.
    StaleForm,
    /// The form already saved a note and came back with different content, for example through the Back button.
    AlreadySaved,
}

/// Validation or form issue displayed on the edit-note form.
#[derive(Clone, Copy, Debug)]
pub enum EditNoteIssue<'a> {
    /// Entry metadata validation failure from `api-types`.
    Validation(&'a ValidationError),
    /// Uploaded photo bytes were not a valid JPEG within the allowed dimensions.
    InvalidPhoto,
    /// Uploaded photo exceeded [`PHOTO_MAX_BYTES`].
    PhotoTooLarge,
    /// The upload timed out, concurrency capacity was reached, or the note could not be stored.
    UploadUnavailable,
    /// The edited note does not fit in the account's storage quota.
    QuotaReached,
    /// The form's CSRF token no longer matches the session, for example after signing in again elsewhere.
    StaleForm,
}

/// Localized full-page status and error pages rendered for authenticated web flows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusPage {
    /// 404 when a requested owned note does not exist.
    OwnedNotFound,
    /// 503 when an authenticated notebook query fails.
    OwnedUnavailable,
    /// 507 when an account has reached its storage quota.
    QuotaReached,
    /// 429 when sign-in rate limits are reached.
    SignInBusy,
    /// 400 when sign-in could not be verified or completed.
    SignInInvalid,
    /// 503 when the browser auth service is temporarily unavailable.
    ServiceUnavailable,
    /// 200 when local sign-out succeeds while provider end-session discovery is unavailable.
    SignedOut,
    /// 404 when no active deletion receipt exists in the browser.
    DeletionStatusMissing,
}

impl FormattedLocation {
    fn from_location(location: EntryLocation, lang: Language) -> Self {
        Self {
            latitude: format!("{:.6}", location.latitude),
            longitude: format!("{:.6}", location.longitude),
            coordinates: lang.format_coordinates(location),
        }
    }
}

impl<'a> NewNoteIssue<'a> {
    const fn status(self) -> StatusCode {
        match self {
            Self::PhotoTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UploadUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::QuotaReached => StatusCode::INSUFFICIENT_STORAGE,
            Self::StaleForm => StatusCode::FORBIDDEN,
            Self::AlreadySaved => StatusCode::CONFLICT,
            Self::Validation(_) | Self::InvalidPhoto => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    const fn validation(self) -> Option<&'a ValidationError> {
        match self {
            Self::Validation(err) => Some(err),
            Self::InvalidPhoto
            | Self::PhotoTooLarge
            | Self::UploadUnavailable
            | Self::QuotaReached
            | Self::StaleForm
            | Self::AlreadySaved => None,
        }
    }

    fn message(self, lang: Language) -> &'static str {
        let copy = lang.copy();
        match self {
            Self::Validation(err) => lang.validation_message(err),
            Self::InvalidPhoto => copy.validation_invalid_photo,
            Self::PhotoTooLarge => copy.validation_photo_too_large,
            Self::UploadUnavailable => copy.validation_upload_unavailable,
            Self::QuotaReached => copy.quota_reached_body,
            Self::StaleForm => copy.stale_form_error,
            Self::AlreadySaved => copy.already_saved_error,
        }
    }
}

impl<'a> EditNoteIssue<'a> {
    const fn status(self) -> StatusCode {
        match self {
            Self::PhotoTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UploadUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::QuotaReached => StatusCode::INSUFFICIENT_STORAGE,
            Self::StaleForm => StatusCode::FORBIDDEN,
            Self::Validation(_) | Self::InvalidPhoto => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    const fn validation(self) -> Option<&'a ValidationError> {
        match self {
            Self::Validation(err) => Some(err),
            Self::InvalidPhoto
            | Self::PhotoTooLarge
            | Self::UploadUnavailable
            | Self::QuotaReached
            | Self::StaleForm => None,
        }
    }

    fn message(self, lang: Language) -> &'static str {
        let copy = lang.copy();
        match self {
            Self::Validation(err) => lang.validation_message(err),
            Self::InvalidPhoto => copy.validation_invalid_photo,
            Self::PhotoTooLarge => copy.validation_photo_too_large,
            Self::UploadUnavailable => copy.validation_upload_unavailable,
            Self::QuotaReached => copy.quota_reached_body,
            Self::StaleForm => copy.stale_form_error,
        }
    }
}

impl StatusPage {
    /// Render this localized status page into an HTTP [`Response`].
    #[must_use]
    pub fn into_response(self, lang: Language) -> Response {
        render_message(lang, self.spec(lang.copy()))
    }

    const fn spec(self, copy: &'static WebCopy) -> MessageSpec {
        match self {
            Self::OwnedNotFound => MessageSpec::owned(
                StatusCode::NOT_FOUND,
                copy.note_not_found_title,
                copy.note_not_found_body,
                copy,
            ),
            Self::OwnedUnavailable => MessageSpec::owned(
                StatusCode::SERVICE_UNAVAILABLE,
                copy.notebook_unavailable_title,
                copy.notebook_unavailable_owned_body,
                copy,
            ),
            Self::QuotaReached => MessageSpec::owned(
                StatusCode::INSUFFICIENT_STORAGE,
                copy.quota_reached_title,
                copy.quota_reached_body,
                copy,
            ),
            Self::SignInBusy => MessageSpec::owned(
                StatusCode::TOO_MANY_REQUESTS,
                copy.sign_in_busy_title,
                copy.sign_in_busy_body,
                copy,
            ),
            Self::SignInInvalid => MessageSpec::owned(
                StatusCode::BAD_REQUEST,
                copy.sign_in_invalid_title,
                copy.sign_in_invalid_body,
                copy,
            ),
            Self::ServiceUnavailable => MessageSpec::owned(
                StatusCode::SERVICE_UNAVAILABLE,
                copy.service_unavailable_title,
                copy.service_unavailable_body,
                copy,
            ),
            Self::SignedOut => MessageSpec::owned(StatusCode::OK, copy.signed_out_title, copy.signed_out_body, copy),
            Self::DeletionStatusMissing => MessageSpec::owned(
                StatusCode::NOT_FOUND,
                copy.deletion_receipt_missing_title,
                copy.deletion_receipt_missing_body,
                copy,
            )
            .with_action("/account/delete", copy.deletion_heading),
        }
    }
}

/// Persist the chosen language in a cookie and redirect back to a validated same-origin path.
#[must_use]
pub fn language_switch(form: &LanguageForm, secure_cookie: bool) -> Response {
    let lang = Language::from_code(&form.lang).unwrap_or(Language::En);
    let destination = safe_return_path(&form.return_to);
    let mut response = Redirect::to(destination).into_response();
    if let Some(value) = language_cookie_header(lang, secure_cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

/// Render the signed-in list from notes already scoped to the account by the backend.
///
/// The backend may narrow `entries` with the query's filters first.
/// The list still applies them, then sorts, pages, and sections the notes.
/// `since` is the change token the entries were read at, which the page sends back when it refreshes.
/// With `undo`, the full page opens with a banner that restores the note the account just deleted.
#[must_use]
pub fn owned_notes(
    entries: &[Entry],
    query: &ListQuery,
    since: &str,
    headers: &HeaderMap,
    undo: Option<&UndoDeletion<'_>>,
) -> Response {
    let mut response = render_list(entries, query, Some(since), headers, undo, true);
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static(VARY_NOTES));
    response
}

/// Download the notes as a GeoJSON, GPX, or CSV file in the format of an `?format=` query.
///
/// A missing or unknown format answers with a plain-text bad request, because only the Export menu links here.
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "handlers pass their query extraction result through unchanged"
)]
pub fn export_notes(entries: &[Entry], query: Result<Query<ExportQuery>, QueryRejection>) -> Response {
    let Ok(Query(ExportQuery { format })) = query else {
        return (StatusCode::BAD_REQUEST, "Unknown export format").into_response();
    };
    attachment(
        export_entries(entries, format),
        format.media_type(),
        &format.file_name(),
    )
}

/// Render the map of the notes that have a location, newest first, with a coordinate list that works without JavaScript.
///
/// The page loads OpenStreetMap tiles, so its response carries [`MAP_CONTENT_SECURITY_POLICY`].
#[must_use]
pub fn notes_map(entries: &[Entry], headers: &HeaderMap, signed_in: bool) -> Response {
    let lang = Language::from_headers(headers);
    let time_zone = viewer_time_zone(headers);
    let mut located: Vec<&Entry> = entries.iter().filter(|entry| entry.location.is_some()).collect();
    located.sort_by_key(|entry| std::cmp::Reverse((entry.observed_at, entry.id)));
    let mut response = render_html(
        StatusCode::OK,
        MapPage {
            lang,
            copy: lang.copy(),
            current_path: "/notes/map",
            notes: located
                .into_iter()
                .map(|entry| NoteView::new(entry, lang, &time_zone))
                .collect(),
            tile_url: MAP_TILE_URL,
            preview: !signed_in,
        },
    );
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(MAP_CONTENT_SECURITY_POLICY),
    );
    headers.insert(header::VARY, HeaderValue::from_static(VARY_NOTES));
    response
}

/// Render an owned note that was read by the backend, in the request's language and time zone.
#[must_use]
pub fn owned_note(entry: &Entry, headers: &HeaderMap) -> Response {
    let lang = Language::from_headers(headers);
    render_html(
        StatusCode::OK,
        NotePage {
            lang,
            copy: lang.copy(),
            current_path: format!("/notes/{}", entry.id),
            note: NoteView::new(entry, lang, &viewer_time_zone(headers)),
            signed_in: true,
            preview: false,
        },
    )
}

/// Render account controls for a verified browser session.
#[must_use]
pub fn account_page(csrf: &str, profile_url: Option<&str>, lang: Language) -> Response {
    render_html(
        StatusCode::OK,
        AccountPage {
            lang,
            copy: lang.copy(),
            current_path: "/account",
            preview: false,
            csrf,
            profile_url,
        },
    )
}

/// Render a same-site response to a form before navigating to a validated external identity endpoint.
#[must_use]
pub fn provider_handoff(destination: &str, lang: Language) -> Response {
    render_html(
        StatusCode::OK,
        ProviderPage {
            lang,
            copy: lang.copy(),
            current_path: "/notes",
            preview: false,
            destination,
        },
    )
}

/// Render the public entry to the deletion flow.
#[must_use]
pub fn deletion_entry(lang: Language) -> Response {
    render_html(
        StatusCode::OK,
        DeletionPage {
            lang,
            copy: lang.copy(),
            current_path: "/account/delete",
            preview: false,
            csrf: None,
            pending: None,
        },
    )
}

/// Render confirmation for a recently reauthenticated account.
#[must_use]
pub fn confirm_deletion(csrf: &str, lang: Language) -> Response {
    render_html(
        StatusCode::OK,
        DeletionPage {
            lang,
            copy: lang.copy(),
            current_path: "/account/delete/confirm",
            preview: false,
            csrf: Some(csrf),
            pending: None,
        },
    )
}

/// Render provider cleanup status without an authenticated session.
#[must_use]
pub fn deletion_status(pending: bool, lang: Language) -> Response {
    render_html(
        StatusCode::OK,
        DeletionPage {
            lang,
            copy: lang.copy(),
            current_path: "/account/delete/status",
            preview: false,
            csrf: None,
            pending: Some(pending),
        },
    )
}

/// Read an edit form's observation time, entered as `datetime-local` text in the viewer's time zone.
///
/// Returns `None`, which keeps the stored time, for blank text or text equal to `original`,
/// the value the form showed, so an untouched minute-precision field keeps the stored seconds.
///
/// # Errors
/// Returns [`ValidationError::InvalidObservedAt`] for text that is not a date and time.
pub fn parse_observed_time(
    text: &str,
    original: &str,
    time_zone: &TimeZone,
) -> Result<Option<Timestamp>, ValidationError> {
    let text = text.trim();
    if text.is_empty() || text == original.trim() {
        return Ok(None);
    }
    text.parse::<DateTime>()
        .and_then(|local| local.to_zoned_datetime(time_zone.clone()))
        .map(|zoned| Some(zoned.timestamp()))
        .map_err(|_| ValidationError::InvalidObservedAt)
}

/// Split a form's comma-separated tag text into tags, dropping blank ones.
/// Normalization and limits are left to the shared validation.
#[must_use]
pub fn parse_tag_text(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Render a new-note form, preserving submitted text and coordinates and showing localized errors when needed.
#[must_use]
pub fn new_note(
    session: FormSession<'_>,
    request_id: Uuid,
    draft: Option<NewNoteDraft<'_>>,
    issue: Option<NewNoteIssue<'_>>,
    lang: Language,
) -> Response {
    let draft = draft.unwrap_or_default();
    let status = issue.map_or(StatusCode::OK, NewNoteIssue::status);
    let validation = issue.and_then(NewNoteIssue::validation);
    let location = draft.location.map(|loc| FormattedLocation::from_location(loc, lang));
    render_html(
        status,
        NewNotePage {
            lang,
            copy: lang.copy(),
            current_path: "/notes/new",
            preview: false,
            csrf: session.csrf,
            draft_scope: session.draft_scope,
            fresh: issue.is_none(),
            request_id,
            title: draft.title,
            note: draft.note,
            tags: draft.tags,
            title_chars: draft.title.chars().count(),
            note_chars: draft.note.chars().count(),
            title_max_chars: TITLE_MAX_CHARS,
            note_max_chars: NOTE_MAX_CHARS,
            photo_max_bytes: PHOTO_MAX_BYTES,
            photo_max_dimension: PHOTO_MAX_DIMENSION,
            photo_label: lang.copy().field_photo,
            max_new_photos: MAX_PHOTOS_PER_ENTRY,
            latitude: location.as_ref().map(|loc| loc.latitude.clone()),
            longitude: location.as_ref().map(|loc| loc.longitude.clone()),
            coordinates: location.map(|loc| loc.coordinates),
            issue: issue.map(|err| err.message(lang)),
            issue_target: EditIssueTarget::for_validation(validation, draft.title, draft.note),
        },
    )
}

/// Render an edit form, preserving submitted text and showing localized validation errors or conflicts when needed.
#[must_use]
pub fn edit_note(
    entry: &Entry,
    session: FormSession<'_>,
    submitted: Option<EditNoteDraft<'_>>,
    issue: Option<EditNoteIssue<'_>>,
    lang: Language,
    time_zone: &TimeZone,
) -> Response {
    let saved_tags = entry.tags.join(", ");
    let saved_observed = observed_field_value(entry.observed_at, time_zone);
    let draft = submitted.unwrap_or_else(|| EditNoteDraft {
        title: &entry.title,
        note: entry.note.as_deref().unwrap_or(""),
        tags: &saved_tags,
        observed_at: &saved_observed,
        observed_original: &saved_observed,
        revision: entry.revision,
        location: entry.location,
        keep_photo_ids: None,
        remove_audio: false,
    });
    let (title, note) = (draft.title, draft.note);
    // A submitted form that comes back without an issue lost a revision race.
    let lost_race = submitted.is_some() && issue.is_none();
    let conflict = draft.revision != entry.revision || lost_race;
    let validation = issue.and_then(EditNoteIssue::validation);
    let status = if conflict {
        StatusCode::CONFLICT
    } else {
        issue.map_or(StatusCode::OK, EditNoteIssue::status)
    };
    let location = draft.location.map(|loc| FormattedLocation::from_location(loc, lang));
    render_html(
        status,
        EditPage {
            lang,
            copy: lang.copy(),
            current_path: format!("/notes/{}/edit", entry.id),
            preview: false,
            entry,
            csrf: session.csrf,
            draft_scope: session.draft_scope,
            fresh: submitted.is_none(),
            title,
            note,
            tags: draft.tags,
            observed_at: draft.observed_at,
            observed_original: draft.observed_original,
            title_chars: title.chars().count(),
            note_chars: note.chars().count(),
            revision: entry.revision,
            title_max_chars: TITLE_MAX_CHARS,
            note_max_chars: NOTE_MAX_CHARS,
            photo_max_bytes: PHOTO_MAX_BYTES,
            photo_max_dimension: PHOTO_MAX_DIMENSION,
            photos: entry
                .photos
                .iter()
                .map(|photo| PhotoChoice {
                    id: photo.id,
                    kept: draft.keep_photo_ids.is_none_or(|keep| keep.contains(&photo.id)),
                })
                .collect(),
            audio: entry.audio.map(|audio| AudioChoice {
                id: audio.id,
                removed: draft.remove_audio,
            }),
            photo_label: lang.copy().add_photos,
            max_new_photos: MAX_PHOTOS_PER_ENTRY,
            latitude: location.as_ref().map(|loc| loc.latitude.clone()),
            longitude: location.as_ref().map(|loc| loc.longitude.clone()),
            coordinates: location.map(|loc| loc.coordinates),
            issue: issue.map(|issue| issue.message(lang)),
            issue_target: EditIssueTarget::for_validation(validation, title, note),
            conflict,
        },
    )
}

/// Redirect to a note that a form just saved.
///
/// The `#saved` fragment tells the page that the browser's copy of the submitted text is no longer needed.
#[must_use]
pub fn saved_note(id: Uuid) -> Response {
    Redirect::to(&format!("/notes/{id}#saved")).into_response()
}

/// Render a confirmation page before permanently deleting an owned note.
#[must_use]
pub fn delete_note(entry: &Entry, csrf: &str, lang: Language) -> Response {
    render_html(
        StatusCode::OK,
        DeleteNotePage {
            lang,
            copy: lang.copy(),
            current_path: format!("/notes/{}/delete", entry.id),
            preview: false,
            entry,
            csrf,
        },
    )
}

/// Render a localized status or error page for authenticated web flows.
#[must_use]
pub fn status_page(page: StatusPage, lang: Language) -> Response {
    page.into_response(lang)
}

/// The local path to return to after a form post, or the notebook for a path that could leave the site.
pub fn safe_return_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.starts_with('/')
        && !trimmed.starts_with("//")
        && !trimmed.contains('\\')
        && !trimmed.contains('?')
        && !trimmed.contains('#')
        && !trimmed.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
        && !trimmed.split('/').any(|segment| segment == "..")
    {
        trimmed
    } else {
        "/notes"
    }
}

/// An observation time as `datetime-local` field text in the viewer's time zone, to the minute.
fn observed_field_value(time: Timestamp, time_zone: &TimeZone) -> String {
    time.to_zoned_datetime(time_zone.clone())
        .strftime("%Y-%m-%dT%H:%M")
        .to_string()
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    const ID: Uuid = Uuid::from_u128(1);

    const SESSION: FormSession<'static> = FormSession {
        csrf: "csrf-token",
        draft_scope: "scope",
    };

    fn entry() -> Entry {
        Entry {
            id: ID,
            revision: 3,
            title: "Heron".into(),
            note: Some("At dawn".into()),
            observed_at: "2026-10-04T00:00:00Z".parse().unwrap(),
            created_at: "2026-10-04T00:00:00Z".parse().unwrap(),
            location: Some(EntryLocation {
                latitude: 60.125,
                longitude: 24.9375,
            }),
            photos: Vec::new(),
            audio: None,
            tags: Vec::new(),
        }
    }

    async fn body_text(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn edit(submitted: Option<EditNoteDraft<'_>>, issue: Option<EditNoteIssue<'_>>) -> Response {
        let helsinki = TimeZone::get("Europe/Helsinki").unwrap();
        edit_note(&entry(), SESSION, submitted, issue, Language::En, &helsinki)
    }

    #[test]
    fn tag_text_splits_on_commas_and_drops_blank_tags() {
        assert_eq!(parse_tag_text(" moss , ,Lake,, "), ["moss", "Lake"]);
        assert_eq!(parse_tag_text(" , "), Vec::<String>::new());
    }

    #[test]
    fn return_paths_keep_spaces_but_refuse_control_characters() {
        assert_eq!(safe_return_path("/notes/a b"), "/notes/a b");
        assert_eq!(safe_return_path("/notes/a\tb"), "/notes");
        assert_eq!(safe_return_path("/notes/a\u{1f}b"), "/notes");
        assert_eq!(safe_return_path("/notes/a\u{7f}b"), "/notes");
    }

    #[tokio::test]
    async fn the_provider_handoff_links_to_the_destination() {
        let response = provider_handoff("https://id.example.test/logout?state=1", Language::En);
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains("<h1>Continue to your sign-in service</h1>"));
        assert!(html.contains(r#"href="https://id.example.test/logout?state=1""#));
    }

    #[tokio::test]
    async fn deletion_confirmation_posts_the_session_token() {
        let response = confirm_deletion("csrf-token", Language::En);
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains(r#"action="/account/delete/confirm""#));
        assert!(html.contains(r#"<input type="hidden" name="csrf" value="csrf-token">"#));
    }

    #[tokio::test]
    async fn the_map_lists_located_notes_and_labels_only_the_preview() {
        let unlocated = Entry {
            id: Uuid::from_u128(2),
            title: "Unlocated".into(),
            location: None,
            ..entry()
        };
        let entries = [entry(), unlocated];
        let signed_in = notes_map(&entries, &HeaderMap::new(), true);
        assert_eq!(signed_in.status(), StatusCode::OK);
        assert_eq!(
            signed_in.headers()[header::CONTENT_SECURITY_POLICY],
            "default-src 'self'; img-src 'self' blob: https://tile.openstreetmap.org; base-uri 'none'; frame-ancestors 'none'; form-action 'self'; object-src 'none'"
        );
        let signed_in = body_text(signed_in).await;
        assert!(signed_in.contains(&format!(r#"id="map-note-{ID}""#)));
        assert!(!signed_in.contains("Unlocated"));
        assert!(!signed_in.contains(r#"<p class="preview-label">"#));
        let preview = body_text(notes_map(&entries, &HeaderMap::new(), false)).await;
        assert!(preview.contains(r#"<p class="preview-label">"#));
    }

    #[tokio::test]
    async fn new_note_forms_show_each_issue_with_its_status() {
        for (issue, status, message) in [
            (None, StatusCode::OK, None),
            (
                Some(NewNoteIssue::InvalidPhoto),
                StatusCode::UNPROCESSABLE_ENTITY,
                Some("Photo must be a valid JPEG image up to 2560 × 2560 pixels without extra metadata."),
            ),
            (
                Some(NewNoteIssue::PhotoTooLarge),
                StatusCode::PAYLOAD_TOO_LARGE,
                Some("Photo exceeds the 3 MB limit."),
            ),
            (
                Some(NewNoteIssue::UploadUnavailable),
                StatusCode::SERVICE_UNAVAILABLE,
                Some("Could not finish uploading the note right now. Please try again."),
            ),
            (
                Some(NewNoteIssue::QuotaReached),
                StatusCode::INSUFFICIENT_STORAGE,
                Some(
                    "Your account has reached its storage limit. Free up space by shortening or deleting existing notes, then try again.",
                ),
            ),
            (
                Some(NewNoteIssue::StaleForm),
                StatusCode::FORBIDDEN,
                Some("This form expired. Check your text and submit it again."),
            ),
            (
                Some(NewNoteIssue::AlreadySaved),
                StatusCode::CONFLICT,
                Some("This form already saved a note. Submit it again to save this text as another note."),
            ),
        ] {
            let response = new_note(SESSION, Uuid::from_u128(9), None, issue, Language::En);
            assert_eq!(response.status(), status);
            let html = body_text(response).await;
            assert!(html.contains(r#"<input type="hidden" name="csrf" value="csrf-token">"#));
            match message {
                Some(message) => assert!(
                    html.contains(&format!(r#"class="form-error" role="alert">{message}</p>"#)),
                    "{message}"
                ),
                None => assert!(!html.contains("form-error")),
            }
            assert!(!html.contains(r#"aria-invalid="true""#));
        }
    }

    #[tokio::test]
    async fn new_note_validation_issues_mark_the_field_at_fault() {
        let empty_title = new_note(
            SESSION,
            Uuid::from_u128(9),
            None,
            Some(NewNoteIssue::Validation(&ValidationError::EmptyTitle)),
            Language::En,
        );
        assert_eq!(empty_title.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let html = body_text(empty_title).await;
        assert!(html.contains(r#"role="alert">Title is required.</p>"#));
        assert!(html.contains(r#"aria-describedby="new-note-error title-count""#));
        assert!(html.contains(r#"aria-describedby="note-count""#));

        let draft = NewNoteDraft {
            title: "Heron",
            note: "bad\0note",
            ..NewNoteDraft::default()
        };
        let nul_note = new_note(
            SESSION,
            Uuid::from_u128(9),
            Some(draft),
            Some(NewNoteIssue::Validation(&ValidationError::InvalidCharacters)),
            Language::En,
        );
        let html = body_text(nul_note).await;
        assert!(html.contains(r#"aria-describedby="title-count""#));
        assert!(html.contains(r#"aria-describedby="new-note-error note-count""#));
    }

    #[tokio::test]
    async fn edit_forms_show_the_stored_time_in_the_viewers_zone() {
        let response = edit(None, None);
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains(r#"name="observed_at" type="datetime-local" value="2026-10-04T03:00""#));
        assert!(html.contains(r#"name="observed_original" value="2026-10-04T03:00""#));
        assert!(!html.contains(r#"aria-invalid="true""#));
    }

    #[tokio::test]
    async fn an_invalid_observation_time_marks_only_its_field() {
        let html = body_text(edit(
            None,
            Some(EditNoteIssue::Validation(&ValidationError::InvalidObservedAt)),
        ))
        .await;
        assert!(html.contains(r#"aria-describedby="observed-at-hint" aria-invalid="true""#));
        assert!(html.contains(r#"aria-describedby="title-count""#));
        let empty_title = body_text(edit(
            None,
            Some(EditNoteIssue::Validation(&ValidationError::EmptyTitle)),
        ))
        .await;
        assert!(!empty_title.contains(r#"aria-describedby="observed-at-hint" aria-invalid"#));
    }

    #[tokio::test]
    async fn a_stale_revision_conflicts_even_with_an_issue_to_show() {
        let stale = EditNoteDraft {
            title: "Heron",
            note: "",
            tags: "",
            observed_at: "2026-10-04T03:00",
            observed_original: "2026-10-04T03:00",
            revision: 2,
            location: None,
            keep_photo_ids: None,
            remove_audio: false,
        };
        let response = edit(
            Some(stale),
            Some(EditNoteIssue::Validation(&ValidationError::EmptyTitle)),
        );
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let current = EditNoteDraft { revision: 3, ..stale };
        let response = edit(
            Some(current),
            Some(EditNoteIssue::Validation(&ValidationError::EmptyTitle)),
        );
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn a_saved_note_redirects_to_its_page_with_the_saved_fragment() {
        let response = saved_note(ID);
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()[header::LOCATION],
            "/notes/00000000-0000-0000-0000-000000000001#saved"
        );
    }
}
