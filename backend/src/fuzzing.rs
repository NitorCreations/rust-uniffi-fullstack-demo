//! Entry points for the fuzz targets in `fuzz/`, compiled only with the `fuzzing` feature.
//!
//! Each function wraps one parser or validator that is otherwise private to the backend,
//! so the targets can reach it without widening the library's public API.

use std::ffi::OsString;
use std::time::Duration;

use axum::extract::Request;
use axum::http::HeaderValue;
use uuid::Uuid;

use crate::errors::ApiError;
use crate::upload::UploadPolicy;
use crate::{Config, UploadTimeouts, config::ConfigError, db, photo, photo_store, routes};

/// Deadline for receiving a fuzzed upload, long enough that an in-memory body never reaches it.
const UPLOAD_DEADLINE: Duration = Duration::from_secs(60);

/// The part sizes of an upload the backend accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedUpload {
    /// Size of the JSON metadata part, or zero for a browser form, which has none.
    pub metadata_bytes: usize,
    /// Size of each photo part, in the order sent.
    pub photo_bytes: Vec<usize>,
    /// Size of the audio part, if the upload held one.
    pub audio_bytes: Option<usize>,
}

/// Remove JPEG metadata as browser uploads do.
///
/// # Errors
/// Returns an invalid-photo error for bytes that are not a structurally complete JPEG.
pub fn strip_photo_metadata(jpeg: &[u8]) -> Result<Vec<u8>, ApiError> {
    photo::strip_metadata(jpeg)
}

/// Check a JPEG's marker structure without decoding it.
///
/// # Errors
/// Returns an invalid-photo error for an incomplete JPEG or one that carries metadata.
pub fn check_photo_markers(jpeg: &[u8]) -> Result<(), ApiError> {
    photo::check_markers(jpeg)
}

/// Validate a photo completely, including a strict decode.
///
/// # Errors
/// Returns an invalid-photo or payload-too-large error for a photo the backend refuses.
pub fn validate_photo(jpeg: &[u8]) -> Result<(), ApiError> {
    photo::validate_jpeg(jpeg)
}

/// Whether the text decodes as a change listing token.
#[must_use]
pub fn is_change_token(token: &str) -> bool {
    db::decode_change_token(token).is_ok()
}

/// Whether the text decodes as a page cursor issued to `owner`.
#[must_use]
pub fn is_page_cursor(cursor: &str, owner: Uuid) -> bool {
    db::decode_cursor(cursor, owner).is_some()
}

/// The canonical form of a stored object key, or `None` for text the object store refuses.
#[must_use]
pub fn canonical_object_key(key: &str) -> Option<String> {
    photo_store::canonical_object_key(key)
}

/// Read an `If-Match` header as an entry revision, with `None` for `*`.
///
/// # Errors
/// Returns a precondition error for anything but `*` or one quoted positive revision.
pub fn if_match_revision(value: &HeaderValue) -> Result<Option<u64>, ApiError> {
    routes::expected_revision(Some(value))
}

/// Build the configuration from a variable lookup in place of the process environment.
///
/// # Errors
/// Returns a [`ConfigError`] for a missing, invalid, or unsafe setting.
pub fn config_from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Config, ConfigError> {
    Config::from_lookup(lookup)
}

/// Receive a multipart entry write as the API handlers do.
///
/// # Errors
/// Returns an error for an invalid or oversized upload.
pub async fn receive_entry_upload(request: Request) -> Result<ReceivedUpload, ApiError> {
    let upload = upload_policy().receive(request).await?;
    Ok(ReceivedUpload {
        metadata_bytes: upload.metadata_len(),
        photo_bytes: upload.photos.iter().map(Vec::len).collect(),
        audio_bytes: upload.audio.as_ref().map(Vec::len),
    })
}

/// Receive a browser note form as the web handlers do.
///
/// # Errors
/// Returns an error for an invalid or oversized form.
pub async fn receive_web_note_upload(request: Request) -> Result<ReceivedUpload, ApiError> {
    let upload = upload_policy().receive_web_note(request).await?;
    Ok(ReceivedUpload {
        metadata_bytes: 0,
        photo_bytes: upload.photos.iter().map(Vec::len).collect(),
        audio_bytes: None,
    })
}

fn upload_policy() -> UploadPolicy {
    let timeouts = UploadTimeouts {
        total: UPLOAD_DEADLINE,
        idle: UPLOAD_DEADLINE,
    };
    UploadPolicy::new(timeouts, UPLOAD_DEADLINE)
}
