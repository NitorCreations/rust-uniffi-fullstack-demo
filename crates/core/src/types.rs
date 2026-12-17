//! Records, enums, and errors exported to the apps, with their conversions to and from the wire types.

use std::time::SystemTime;

use api_types::{AudioError, Entry, MAX_PHOTOS_PER_ENTRY, NewEntry, UpdateEntry, ValidationError};
#[cfg(debug_assertions)]
use reqwest::Url;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AuthError;

/// An entry as seen by the mobile apps.
///
/// Mirrors [`api_types::Entry`], but uses FFI-friendly types:
/// the id is a string and the timestamp maps to `Date` in Swift and `java.time.Instant` in Kotlin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct LogEntry {
    /// Entry id.
    pub id: String,
    /// Server revision. Pass it back when updating the entry so concurrent edits are detected.
    /// Zero means unknown, for example in a snapshot cached by an older app version.
    #[serde(default)]
    #[uniffi(default = 0)]
    pub revision: u64,
    /// Short title.
    pub title: String,
    /// Optional note.
    pub note: Option<String>,
    /// Creation time.
    pub created_at: SystemTime,
    /// Optional location attached by the author.
    pub location: Option<EntryLocation>,
    /// Photos in display order, each downloaded on demand.
    #[serde(default)]
    pub photos: Vec<EntryPhoto>,
    /// Field observation time for a synced entry. Local notes use their original `created_at`.
    #[uniffi(default)]
    pub observed_at: Option<SystemTime>,
    /// Normalized tags in the author's order.
    #[serde(default)]
    #[uniffi(default)]
    pub tags: Vec<String>,
    /// The entry's audio clip, downloaded on demand, or `None` without one.
    #[serde(default)]
    #[uniffi(default)]
    pub audio: Option<EntryAudio>,
}

/// A photo of an entry, fetched on demand by its ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct EntryPhoto {
    /// Photo ID, unique within its entry.
    pub id: String,
    /// Size of the JPEG in bytes.
    pub byte_size: u32,
}

/// The audio clip of an entry, fetched on demand by its ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct EntryAudio {
    /// Clip ID. Replacing the clip gives it a new ID, so a cached clip never goes stale.
    pub id: String,
    /// Size of the M4A file in bytes.
    pub byte_size: u32,
    /// Playing time in milliseconds.
    pub duration_ms: u32,
}

/// WGS84 coordinates captured for an entry.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EntryLocation {
    /// Latitude in decimal degrees.
    pub latitude: f64,
    /// Longitude in decimal degrees.
    pub longitude: f64,
}

/// A public development CA restricted to one HTTPS origin in debug builds.
///
/// Release builds reject this configuration.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DevelopmentTls {
    /// Exact HTTPS origin, including its port when nonstandard.
    pub origin: String,
    /// One public CA certificate in PEM format.
    pub root_pem: Vec<u8>,
}

/// The fields a user can submit when creating or editing an entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct EntryDraft {
    /// Short title.
    pub title: String,
    /// Optional free-form note.
    pub note: Option<String>,
    /// Optional captured coordinates.
    pub location: Option<EntryLocation>,
    /// Field observation time.
    /// A create without one uses its stable request UUID's timestamp,
    /// and an edit without one keeps the stored time.
    #[uniffi(default)]
    pub observed_at: Option<SystemTime>,
    /// Tags as typed. Saving normalizes them and drops repeats.
    #[serde(default)]
    #[uniffi(default)]
    pub tags: Vec<String>,
}

/// Limits for preparing a JPEG attachment in a native app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct EntryPhotoLimits {
    /// Maximum size of the prepared JPEG in bytes.
    pub max_bytes: u32,
    /// Maximum width or height in pixels.
    pub max_dimension: u32,
    /// Maximum number of photos one entry holds.
    pub max_photos: u32,
}

/// Limits for recording an audio clip in a native app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct EntryAudioLimits {
    /// Longest recording in whole seconds, the time a recorder stops at.
    pub max_seconds: u32,
    /// Longest accepted clip in milliseconds, a little past `max_seconds` because recorders overshoot.
    pub max_duration_ms: u32,
    /// Largest accepted M4A file in bytes.
    pub max_bytes: u32,
}

/// Shared character limits for entry text fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct EntryTextLimits {
    /// Maximum number of characters allowed in an entry title.
    pub max_title_chars: u32,
    /// Maximum number of characters allowed in an entry note.
    pub max_note_chars: u32,
    /// Maximum number of tags on one entry.
    pub max_tags: u32,
    /// Maximum number of characters in one tag.
    pub max_tag_chars: u32,
}

/// A checked photo edit as an update request carries it.
#[derive(Debug, Default)]
pub struct PhotoRequest {
    /// Photos to keep in order, or `None` to keep all of them.
    pub keep_photo_ids: Option<Vec<Uuid>>,
    /// New JPEGs added after the kept photos.
    pub add: Vec<Vec<u8>>,
}

/// How to change a note's photos when saving it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EntryPhotoEdit {
    /// Keep every current photo in its order, including photos another device added meanwhile.
    Keep,
    /// Keep the listed photos in that order, remove the others, and add new JPEGs after them.
    /// A new note has no photos to keep.
    Change {
        /// IDs of current photos to keep, in display order.
        keep_photo_ids: Vec<String>,
        /// JPEGs prepared by the native app without source metadata, in display order.
        add: Vec<Vec<u8>>,
    },
}

/// How to change a note's audio clip when saving it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EntryAudioEdit {
    /// Keep the current clip, if any, including one another device added meanwhile.
    /// A new note saved with `Keep` has no clip.
    Keep,
    /// Remove the current clip.
    Remove,
    /// Replace any current clip with a new recording.
    Replace {
        /// AAC audio in an MPEG-4 container, as [`crate::inspect_entry_audio`] accepts it.
        clip: Vec<u8>,
    },
}

/// What [`crate::inspect_entry_audio`] found out about a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EntryAudioCheck {
    /// The clip can be saved.
    Valid {
        /// Playing time in milliseconds.
        duration_ms: u32,
    },
    /// The clip has no playing time or plays longer than the limit.
    InvalidDuration,
    /// The file is larger than the limit.
    TooLarge,
    /// The file is not AAC audio in an MPEG-4 container.
    Unsupported,
}

/// Validation issues that native editors can map to localized copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DraftIssue {
    /// Title is blank.
    EmptyTitle,
    /// Title exceeds the shared limit.
    TitleTooLong,
    /// Note exceeds the shared limit.
    NoteTooLong,
    /// Latitude is outside the supported range.
    InvalidLatitude,
    /// Longitude is outside the supported range.
    InvalidLongitude,
    /// Title or note contains a character that cannot be stored, such as a NUL byte.
    InvalidCharacters,
    /// Observation time is before 1900 or ahead of the device clock.
    InvalidObservedAt,
    /// More photos than one note holds, or one photo listed twice.
    InvalidPhotoList,
    /// A tag is blank, too long, or contains a comma or control character.
    InvalidTag,
    /// More tags than one note holds.
    TooManyTags,
}

/// Errors surfaced to Swift (as a thrown `Error`) and Kotlin (as an exception).
///
/// Fields must not be called `message`: that clashes with `Exception.message` in the Kotlin bindings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum FieldlogError {
    /// Input failed shared validation before anything was sent.
    #[error("{detail}")]
    InvalidInput {
        /// Validation message.
        detail: String,
    },
    /// The backend rejected the access token or no signed-in session is available.
    #[error("sign-in is required")]
    Unauthenticated,
    /// The request failed or the response could not be decoded.
    #[error("network error: {detail}")]
    Network {
        /// Underlying error message.
        detail: String,
    },
    /// An entry write returned a transient HTTP error. Retry the original payload, not a new save.
    #[error("temporary server error {status}: {detail}")]
    RetryableServer {
        /// HTTP status code.
        status: u16,
        /// Error message from the backend.
        detail: String,
        /// ID of the failed request in the backend log, when the backend sent one.
        request_id: Option<String>,
    },
    /// The entry changed on the server since the revision the edit was based on.
    /// Reload the entry and let the user decide how to merge their changes.
    #[error("conflict: {detail}")]
    Conflict {
        /// Error message from the backend.
        detail: String,
    },
    /// The backend returned an error status.
    #[error("server error {status}: {detail}")]
    Server {
        /// HTTP status code.
        status: u16,
        /// Error message from the backend.
        detail: String,
        /// ID of the failed request in the backend log, when the backend sent one.
        request_id: Option<String>,
    },
    /// The backend answered a write with an entry that does not match the request.
    /// Replaying the same request returns the same answer, so it is not retried automatically.
    #[error("unexpected response: {detail}")]
    UnexpectedResponse {
        /// What did not match.
        detail: String,
    },
    /// Signing in cannot work until the configuration or platform storage is fixed,
    /// such as an invalid identity provider or an unusable secure store.
    #[error("authentication failed: {detail}")]
    AuthenticationFailed {
        /// The authentication error.
        detail: String,
    },
}

/// What an app can do about a [`FieldlogError`], so it never decodes HTTP statuses itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ErrorKind {
    /// The draft or input was rejected. Changing it may help, retrying it unchanged will not.
    Invalid,
    /// The entry changed on the server since the revision the edit was based on.
    StaleRevision,
    /// The request ID was already used for a different entry or payload.
    RequestReused,
    /// The entry no longer exists on the server.
    Missing,
    /// The user must sign in again.
    Unauthorized,
    /// Sign-in cannot work until its configuration or secure storage is fixed.
    Authentication,
    /// The request may have failed in transit. Retry the same request later.
    Retryable,
    /// The backend could not complete the request, and retrying it unchanged is not expected to help.
    Failed,
}

/// What an app shows about a [`FieldlogError`] to help find its cause, next to its own localized text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ErrorReport {
    /// Stable name of the error kind, which is never translated.
    pub code: String,
    /// HTTP status code, when the backend answered.
    pub status: Option<u16>,
    /// Technical description in English. Show it only in debug builds.
    pub detail: String,
    /// ID of the failed request in the backend log, when the backend sent one.
    pub request_id: Option<String>,
}

impl TryFrom<Entry> for LogEntry {
    type Error = FieldlogError;

    fn try_from(entry: Entry) -> Result<Self, Self::Error> {
        Ok(Self {
            id: entry.id.to_string(),
            revision: entry.revision,
            title: entry.title,
            note: entry.note,
            location: entry.location.map(EntryLocation::from),
            photos: entry.photos.into_iter().map(EntryPhoto::from).collect(),
            audio: entry.audio.map(EntryAudio::from),
            tags: entry.tags,
            observed_at: Some(
                SystemTime::try_from(entry.observed_at).map_err(|err| FieldlogError::Network {
                    detail: format!("invalid observation timestamp: {err}"),
                })?,
            ),
            created_at: SystemTime::try_from(entry.created_at).map_err(|err| FieldlogError::Network {
                detail: format!("invalid entry timestamp: {err}"),
            })?,
        })
    }
}

impl From<api_types::EntryPhoto> for EntryPhoto {
    fn from(photo: api_types::EntryPhoto) -> Self {
        Self {
            id: photo.id.to_string(),
            byte_size: photo.byte_size,
        }
    }
}

impl From<api_types::EntryAudio> for EntryAudio {
    fn from(audio: api_types::EntryAudio) -> Self {
        Self {
            id: audio.id.to_string(),
            byte_size: audio.byte_size,
            duration_ms: audio.duration_ms,
        }
    }
}

impl From<api_types::EntryLocation> for EntryLocation {
    fn from(location: api_types::EntryLocation) -> Self {
        Self {
            latitude: location.latitude,
            longitude: location.longitude,
        }
    }
}

impl From<EntryLocation> for api_types::EntryLocation {
    fn from(location: EntryLocation) -> Self {
        Self {
            latitude: location.latitude,
            longitude: location.longitude,
        }
    }
}

#[cfg(debug_assertions)]
impl DevelopmentTls {
    pub(super) fn allows(&self, url: &Url) -> bool {
        let Ok(origin) = Url::parse(&self.origin) else {
            return false;
        };
        origin.scheme() == "https"
            && origin.host().is_some()
            && origin.username().is_empty()
            && origin.password().is_none()
            && origin.path() == "/"
            && origin.query().is_none()
            && origin.fragment().is_none()
            && !self.root_pem.is_empty()
            && self.root_pem.len() <= 65_536
            && matches!(reqwest::Certificate::from_pem_bundle(&self.root_pem), Ok(certs) if certs.len() == 1)
            && url.origin() == origin.origin()
    }
}

impl EntryPhotoEdit {
    /// Check the edit and read its photo IDs, the way an update request carries them.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for an unknown photo ID, an invalid JPEG,
    /// or more photos than one entry holds.
    pub(crate) fn into_request(self) -> Result<PhotoRequest, FieldlogError> {
        let Self::Change { keep_photo_ids, add } = self else {
            return Ok(PhotoRequest::default());
        };
        let keep = keep_photo_ids
            .iter()
            .map(|id| crate::parse_entry_id(id))
            .collect::<Result<Vec<_>, _>>()?;
        Self::check_photos(keep.len(), &add)?;
        Ok(PhotoRequest {
            keep_photo_ids: Some(keep),
            add,
        })
    }

    /// Check that an entry may hold `kept` saved photos together with the new `jpegs`.
    ///
    /// # Errors
    /// Returns [`FieldlogError::InvalidInput`] for an invalid JPEG or more photos than one entry holds.
    pub(crate) fn check_photos(kept: usize, jpegs: &[Vec<u8>]) -> Result<(), FieldlogError> {
        if kept.saturating_add(jpegs.len()) > MAX_PHOTOS_PER_ENTRY {
            return Err(ValidationError::InvalidPhotoList.into());
        }
        jpegs
            .iter()
            .try_for_each(|jpeg| crate::upload::validate_upload_photo(jpeg))
    }
}

impl EntryAudioEdit {
    /// The `keep_audio` field an update request carries for this edit.
    pub(crate) const fn keep_audio(&self) -> Option<bool> {
        match self {
            Self::Keep => None,
            Self::Remove | Self::Replace { .. } => Some(false),
        }
    }

    /// Whether the entry has a clip after this edit, or `None` when the edit keeps what the entry has.
    pub(crate) const fn leaves_clip(&self) -> Option<bool> {
        match self {
            Self::Keep => None,
            Self::Remove => Some(false),
            Self::Replace { .. } => Some(true),
        }
    }

    /// The new clip this edit stores, if any.
    pub(crate) fn clip(&self) -> Option<&[u8]> {
        match self {
            Self::Replace { clip } => Some(clip),
            Self::Keep | Self::Remove => None,
        }
    }

    /// The new clip this edit uploads, if any, without copying it.
    pub(crate) fn into_clip(self) -> Option<Vec<u8>> {
        match self {
            Self::Replace { clip } => Some(clip),
            Self::Keep | Self::Remove => None,
        }
    }
}

impl EntryAudioCheck {
    /// Check a recording with the rules the backend applies on receipt.
    pub(crate) fn of(clip: &[u8]) -> Self {
        match api_types::inspect_m4a(clip) {
            Ok(info) => Self::Valid {
                duration_ms: info.duration_ms,
            },
            Err(AudioError::InvalidDuration) => Self::InvalidDuration,
            Err(AudioError::InvalidSize) if clip.len() > api_types::AUDIO_MAX_BYTES => Self::TooLarge,
            Err(AudioError::InvalidSize | AudioError::NotMp4 | AudioError::NotAac) => Self::Unsupported,
        }
    }
}

impl DraftIssue {
    pub(super) const fn from_validation(issue: &ValidationError) -> Self {
        match issue {
            ValidationError::EmptyTitle => Self::EmptyTitle,
            ValidationError::TitleTooLong => Self::TitleTooLong,
            ValidationError::NoteTooLong => Self::NoteTooLong,
            ValidationError::InvalidLatitude => Self::InvalidLatitude,
            ValidationError::InvalidLongitude => Self::InvalidLongitude,
            ValidationError::InvalidCharacters => Self::InvalidCharacters,
            ValidationError::InvalidObservedAt => Self::InvalidObservedAt,
            ValidationError::InvalidPhotoList => Self::InvalidPhotoList,
            ValidationError::InvalidTag => Self::InvalidTag,
            ValidationError::TooManyTags => Self::TooManyTags,
        }
    }
}

impl FieldlogError {
    /// Classifies this error for the app.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        match self {
            Self::InvalidInput { .. } | Self::Server { status: 413 | 422, .. } => ErrorKind::Invalid,
            Self::Unauthenticated => ErrorKind::Unauthorized,
            Self::Network { .. } | Self::RetryableServer { .. } => ErrorKind::Retryable,
            Self::Conflict { .. } => ErrorKind::StaleRevision,
            Self::Server { status: 409, .. } => ErrorKind::RequestReused,
            Self::Server { status: 404, .. } => ErrorKind::Missing,
            Self::AuthenticationFailed { .. } => ErrorKind::Authentication,
            Self::Server { .. } | Self::UnexpectedResponse { .. } => ErrorKind::Failed,
        }
    }
}

impl ErrorKind {
    /// The name shown in an [`ErrorReport`]. People quote it in support requests, so it must not change.
    const fn code(self) -> &'static str {
        match self {
            Self::Invalid => "INVALID_INPUT",
            Self::StaleRevision => "STALE_REVISION",
            Self::RequestReused => "REQUEST_REUSED",
            Self::Missing => "NOT_FOUND",
            Self::Unauthorized => "SIGN_IN_REQUIRED",
            Self::Authentication => "SIGN_IN_FAILED",
            Self::Retryable => "UNAVAILABLE",
            Self::Failed => "SERVER_ERROR",
        }
    }
}

impl From<&FieldlogError> for ErrorReport {
    fn from(error: &FieldlogError) -> Self {
        let (status, request_id) = match error {
            FieldlogError::Server { status, request_id, .. }
            | FieldlogError::RetryableServer { status, request_id, .. } => (Some(*status), request_id.clone()),
            _ => (None, None),
        };
        Self {
            code: error.kind().code().to_owned(),
            status,
            detail: error.to_string(),
            request_id,
        }
    }
}

impl From<AuthError> for FieldlogError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::NotSignedIn => Self::Unauthenticated,
            AuthError::InvalidProvider | AuthError::Platform => Self::AuthenticationFailed {
                detail: error.to_string(),
            },
            error => Self::Network {
                detail: error.to_string(),
            },
        }
    }
}

impl From<reqwest::Error> for FieldlogError {
    fn from(err: reqwest::Error) -> Self {
        Self::Network {
            detail: err.to_string(),
        }
    }
}

impl From<api_types::ValidationError> for FieldlogError {
    fn from(err: api_types::ValidationError) -> Self {
        Self::InvalidInput {
            detail: err.to_string(),
        }
    }
}

impl TryFrom<EntryDraft> for NewEntry {
    type Error = FieldlogError;

    fn try_from(draft: EntryDraft) -> Result<Self, Self::Error> {
        let observed_at = observation_timestamp(draft.observed_at)?;
        Ok(Self {
            title: draft.title,
            note: draft.note,
            location: draft.location.map(Into::into),
            tags: draft.tags,
            observed_at,
            request_id: None,
        })
    }
}

impl TryFrom<EntryDraft> for UpdateEntry {
    type Error = FieldlogError;

    fn try_from(draft: EntryDraft) -> Result<Self, Self::Error> {
        let observed_at = observation_timestamp(draft.observed_at)?;
        Ok(Self {
            title: draft.title,
            note: draft.note,
            location: draft.location.map(Into::into),
            tags: draft.tags,
            observed_at,
            keep_photo_ids: None,
            keep_audio: None,
            request_id: None,
        })
    }
}

/// Converts a draft's observation time, rejecting a time no timestamp can represent.
fn observation_timestamp(time: Option<SystemTime>) -> Result<Option<jiff::Timestamp>, FieldlogError> {
    time.map(TryInto::try_into)
        .transpose()
        .map_err(|_| FieldlogError::InvalidInput {
            detail: "observation time is out of range".to_owned(),
        })
}

#[cfg(test)]
mod tests {
    use super::{EntryPhotoEdit, FieldlogError};

    const SHORTEST_JPEG: [u8; 5] = [0xff, 0xd8, 0x00, 0xff, 0xd9];

    #[test]
    fn an_entry_holds_four_photos_and_only_jpegs() {
        let jpeg = SHORTEST_JPEG.to_vec();
        assert!(EntryPhotoEdit::check_photos(3, std::slice::from_ref(&jpeg)).is_ok());
        assert!(EntryPhotoEdit::check_photos(0, &[jpeg.clone(), jpeg.clone(), jpeg.clone(), jpeg.clone()]).is_ok());
        assert!(matches!(
            EntryPhotoEdit::check_photos(4, std::slice::from_ref(&jpeg)),
            Err(FieldlogError::InvalidInput { .. })
        ));
        assert!(matches!(
            EntryPhotoEdit::check_photos(5, &[]),
            Err(FieldlogError::InvalidInput { .. })
        ));
        assert!(matches!(
            EntryPhotoEdit::check_photos(0, &[b"not a jpeg".to_vec()]),
            Err(FieldlogError::InvalidInput { .. })
        ));
    }
}
