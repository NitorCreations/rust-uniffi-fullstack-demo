//! API contract shared by the backend and the mobile core.
//!
//! Both sides depend on this crate, so request and response shapes,
//! and the validation rules for them, can't drift apart.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod audio;
mod export;
mod listing;

pub use audio::{AudioClipInfo, AudioError, inspect_m4a};
pub use export::{EXPORT_FILE_STEM, ExportFormat, ExportQuery, ExportedNote, export_entries, export_notes};
pub use listing::{
    DateSection, EntrySort, ListKey, compare_listed, date_section, format_coordinates, natural_title_cmp, share_text,
    text_matches,
};

/// Automatic replay is valid for seven days from the UUID v7 timestamp, not from first receipt.
pub const MUTATION_LIFETIME_SECONDS: i32 = 7 * 24 * 60 * 60;

/// Accept up to five minutes of positive clock skew when receiving a mutation key.
pub const MUTATION_CLOCK_SKEW_SECONDS: i32 = 5 * 60;

/// The earliest accepted observation time, 1900-01-01T00:00:00Z.
/// Anything older is a broken clock or a typing slip rather than a field observation.
pub const OBSERVED_AT_EARLIEST: Timestamp = Timestamp::constant(-2_208_988_800, 0);

/// How long a deleted entry can be restored, in seconds.
/// Maintenance then removes it and its photo for good.
pub const DELETION_UNDO_SECONDS: u32 = 600;

/// How long the server remembers deleted entry IDs for change listings.
/// A change token older than this is refused, and the client lists everything again.
pub const DELETION_RETENTION_DAYS: u16 = 30;

/// Longest search text that a listing accepts, in characters after trimming.
pub const ENTRY_SEARCH_MAX_CHARS: usize = 120;

/// Maximum entry title length in characters.
pub const TITLE_MAX_CHARS: usize = 120;

/// Maximum entry note length in characters.
pub const NOTE_MAX_CHARS: usize = 2000;

/// Maximum size in bytes of a normalized JPEG attachment.
pub const PHOTO_MAX_BYTES: usize = 3_000_000;

/// Most photos one entry holds.
pub const MAX_PHOTOS_PER_ENTRY: usize = 4;

/// Maximum number of tags on an entry.
pub const MAX_TAGS_PER_ENTRY: usize = 10;

/// Maximum Unicode scalar values in one normalized tag.
pub const TAG_MAX_CHARS: usize = 32;

/// Maximum width or height in pixels of a normalized JPEG attachment.
pub const PHOTO_MAX_DIMENSION: u16 = 2560;

/// Name of the required JSON part of an entry write.
pub const ENTRY_METADATA_PART: &str = "metadata";

/// Name of each JPEG part of an entry write, repeated once per new photo.
pub const ENTRY_PHOTO_PART: &str = "photo";

/// Name of the optional audio clip part of an entry write.
pub const ENTRY_AUDIO_PART: &str = "audio";

/// Media type of an audio clip part and of a served clip.
pub const AUDIO_CONTENT_TYPE: &str = "audio/mp4";

/// Longest audio clip a note holds, in seconds, as the apps' recorders enforce it.
pub const AUDIO_MAX_SECONDS: u32 = 30;

/// Extra playing time accepted past [`AUDIO_MAX_SECONDS`], because recorders stop slightly after their limit.
pub const AUDIO_DURATION_TOLERANCE_MS: u32 = 500;

/// Longest accepted audio clip in milliseconds, including [`AUDIO_DURATION_TOLERANCE_MS`].
pub const AUDIO_MAX_DURATION_MS: u32 = AUDIO_MAX_SECONDS * 1000 + AUDIO_DURATION_TOLERANCE_MS;

/// Maximum size in bytes of an audio clip.
/// Thirty seconds of AAC at 128 kbps fits, well above the apps' recording bit rate.
pub const AUDIO_MAX_BYTES: usize = 640_000;

/// Maximum size in bytes of the JSON metadata part, including JSON escaping.
pub const ENTRY_METADATA_MAX_BYTES: usize = 16 * 1024;

/// Carries the fresh, signed native ID token separately from the original bearer session.
pub const DELETION_REAUTH_HEADER: &str = "x-fieldlog-reauth";

/// Native sync fetches at most this many metadata records per request, without attachments.
pub const ENTRY_PAGE_SIZE: u16 = 50;

/// Maximum stored entries per account and maximum entries in a complete native sync.
pub const ACCOUNT_ENTRY_LIMIT: u16 = 500;

/// Total UTF-8 title and note bytes plus stored photo and audio bytes allowed per account.
/// Deleted notes count until the server removes them for good.
pub const ACCOUNT_CONTENT_BYTE_LIMIT: i64 = 32 * 1024 * 1024;

/// Maximum outstanding replay receipts per account, independently of current entry count.
pub const ACCOUNT_RECEIPT_LIMIT: i64 = 4096;

/// Keyset listing parameters and filters. Omit everything to start at the newest entry of all.
///
/// Pass the same filters with each continuation, because the cursor records only the position.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryPageQuery {
    /// Opaque continuation returned by the previous page of this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Number to return, between one and [`ENTRY_PAGE_SIZE`], defaulting to the maximum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
    /// Case-insensitive text that the title or note must contain,
    /// at most [`ENTRY_SEARCH_MAX_CHARS`] after trimming. Blank text matches every entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Only entries observed at or after this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_from: Option<Timestamp>,
    /// Only entries observed before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_to: Option<Timestamp>,
    /// Only entries with a photo when true, or without one when false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_photo: Option<bool>,
    /// Only entries with a location when true, or without one when false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_location: Option<bool>,
    /// Only entries carrying this tag, compared after the same normalization as stored tags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// One owner-scoped page in descending creation time and UUID order.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EntryPage {
    /// Metadata only. Fetch a photo separately when needed.
    pub entries: Vec<Entry>,
    /// Pass back unchanged as `cursor` to continue. Null at the end.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<String>,
}

/// Parameters of a change listing. Omit `since` to list every entry.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryChangesQuery {
    /// `next_since` from the previous listing of this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}

/// The account's entries created or changed, and the IDs deleted, since a change token.
///
/// A listing may repeat changes the previous one already returned, so apply it as a merge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EntryChanges {
    /// Entries written since the token, or every entry without one, in no particular order.
    pub entries: Vec<Entry>,
    /// Entries deleted since the token. Empty without one.
    pub deleted_ids: Vec<Uuid>,
    /// Opaque token to pass as `since` in the next listing.
    pub next_since: String,
}

/// Capability generated and durably saved by the client before requesting deletion.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct DeletionReceipt {
    /// Cryptographically random UUID v4. Treat this value as a secret.
    pub receipt: Uuid,
}

/// Only returned once deletion of the live account has committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DeletionStatus {
    /// Whether identity-provider removal still needs confirmation by the cleanup worker.
    pub provider_pending: bool,
}

/// WGS84 coordinates attached to an entry.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EntryLocation {
    /// Latitude in decimal degrees, between -90 and 90 inclusive.
    #[cfg_attr(feature = "openapi", schema(minimum = -90, maximum = 90))]
    pub latitude: f64,
    /// Longitude in decimal degrees, between -180 and 180 inclusive.
    #[cfg_attr(feature = "openapi", schema(minimum = -180, maximum = 180))]
    pub longitude: f64,
}

/// A stored entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Entry {
    /// Entry id, generated by the server.
    pub id: Uuid,
    /// Positive revision that increases on every update.
    /// Send it back as `If-Match: "<revision>"` to update the entry.
    pub revision: u64,
    /// Short title, always non-empty.
    pub title: String,
    /// Optional free-form note.
    pub note: Option<String>,
    /// Field observation time, independent of upload time. An edit may correct it.
    #[cfg_attr(feature = "openapi", schema(value_type = String, format = DateTime))]
    pub observed_at: Timestamp,
    /// Server receipt time, serialized as a UTC RFC 3339 string.
    #[cfg_attr(feature = "openapi", schema(value_type = String, format = DateTime))]
    pub created_at: Timestamp,
    /// Where the entry was made, if the author attached a location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<EntryLocation>,
    /// The entry's photos in display order, each fetched separately by its ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub photos: Vec<EntryPhoto>,
    /// The entry's audio clip, fetched separately by its ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<EntryAudio>,
    /// Normalized tags in the order the author gave them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// A photo attached to an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EntryPhoto {
    /// Photo ID, generated by the server. Fetch the JPEG from `GET /entries/{id}/photos/{photo_id}`.
    pub id: Uuid,
    /// Size of the JPEG in bytes.
    pub byte_size: u32,
}

/// An audio clip attached to an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct EntryAudio {
    /// Clip ID, generated by the server. Fetch the clip from `GET /entries/{id}/audio/{audio_id}`.
    pub id: Uuid,
    /// Size of the clip in bytes.
    pub byte_size: u32,
    /// Playing time in milliseconds.
    pub duration_ms: u32,
}

/// Request body for creating an entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct NewEntry {
    /// Original field observation time. Omit to use the server's creation time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, format = DateTime))]
    pub observed_at: Option<Timestamp>,
    /// Short title.
    pub title: String,
    /// Optional free-form note.
    pub note: Option<String>,
    /// Optional location captured by the author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<EntryLocation>,
    /// Tags, at most [`MAX_TAGS_PER_ENTRY`], normalized by [`normalize_tag`] and deduplicated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Stable client-generated UUID to reuse when retrying the same create request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
}

/// Replacement content for an existing entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct UpdateEntry {
    /// Short title.
    pub title: String,
    /// Optional note. A missing or null value clears the existing note.
    pub note: Option<String>,
    /// Optional location. A missing or null value clears the existing location.
    pub location: Option<EntryLocation>,
    /// Tags as for a new entry. A missing or empty list clears the existing tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Corrected field observation time, bounded as for a new entry. Omit it to keep the stored time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "openapi", schema(value_type = Option<String>, format = DateTime))]
    pub observed_at: Option<Timestamp>,
    /// Stable UUID v7 generated when the edit is queued. Reuse only for this exact mutation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
    /// The existing photos to keep, in their new order, before any photos sent with the edit.
    /// Omit it to keep every photo in its current order. An empty list removes them all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_photo_ids: Option<Vec<Uuid>>,
    /// Whether to keep the existing audio clip when the edit sends none. Omit it to keep the clip.
    /// An audio part sent with the edit always replaces the clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_audio: Option<bool>,
}

/// The signed-in account returned by `GET /me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AccountResponse {
    /// Stable Fieldlog account ID, independent of the identity provider.
    pub id: Uuid,
}

/// JSON error body rendered by the backend's application errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ErrorResponse {
    /// Human-readable error message.
    pub error: String,
}

/// Compile-time build identity returned by `GET /version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VersionResponse {
    /// Cargo package name.
    pub package: String,
    /// Cargo package version.
    pub version: String,
    /// Human-readable version, branch, short commit SHA, and build time.
    pub version_string: String,
    /// UTC timestamp recorded when Cargo generated the build metadata.
    pub build_time: String,
    /// Git branch at build time, or `detached` for a detached checkout.
    pub git_branch: String,
    /// Full Git commit SHA at build time, or `unknown` if unavailable.
    pub git_commit: String,
    /// Version of the Rust compiler used to build the service.
    pub rust_version: String,
    /// Deployment tag supplied at build time (defaults to `local`).
    pub deploy_tag: String,
}

/// Validation failures for [`NewEntry`] and [`UpdateEntry`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    /// Title is empty after trimming whitespace.
    #[error("title must not be empty")]
    EmptyTitle,
    /// Title is longer than [`TITLE_MAX_CHARS`].
    #[error("title must be at most {TITLE_MAX_CHARS} characters")]
    TitleTooLong,
    /// Note is longer than [`NOTE_MAX_CHARS`].
    #[error("note must be at most {NOTE_MAX_CHARS} characters")]
    NoteTooLong,
    /// Latitude is not finite or is outside the WGS84 range.
    #[error("latitude must be between -90 and 90 degrees")]
    InvalidLatitude,
    /// Longitude is not finite or is outside the WGS84 range.
    #[error("longitude must be between -180 and 180 degrees")]
    InvalidLongitude,
    /// Title or note contains a NUL byte that cannot be stored in Postgres `TEXT`.
    #[error("text must not contain NUL characters")]
    InvalidCharacters,
    /// Observation time is before [`OBSERVED_AT_EARLIEST`]
    /// or more than [`MUTATION_CLOCK_SKEW_SECONDS`] ahead of the validating clock.
    #[error("observation time must be after 1900 and not in the future")]
    InvalidObservedAt,
    /// The photos to keep list more than [`MAX_PHOTOS_PER_ENTRY`] or name one photo twice.
    #[error("an entry keeps at most {MAX_PHOTOS_PER_ENTRY} different photos")]
    InvalidPhotoList,
    /// A tag is empty, longer than [`TAG_MAX_CHARS`], or contains a comma or control character.
    #[error("tags must be 1 to {TAG_MAX_CHARS} characters without commas or control characters")]
    InvalidTag,
    /// The entry has more than [`MAX_TAGS_PER_ENTRY`] different tags.
    #[error("an entry has at most {MAX_TAGS_PER_ENTRY} tags")]
    TooManyTags,
}

impl NewEntry {
    /// Create a new entry request.
    #[must_use]
    pub const fn new(title: String, note: Option<String>) -> Self {
        Self {
            observed_at: None,
            title,
            note,
            location: None,
            tags: Vec::new(),
            request_id: None,
        }
    }

    /// Report all invalid fields using the same trimmed values that would be stored.
    /// The observation time is checked against this machine's clock.
    #[must_use]
    pub fn validation_issues(&self) -> Vec<ValidationError> {
        content_issues(
            &self.title,
            self.note.as_deref(),
            self.location,
            &self.tags,
            self.observed_at,
        )
    }

    /// Validate and normalize the entry: trim whitespace, turn a blank note into `None`,
    /// and store each line break in the note as a single newline.
    ///
    /// # Errors
    /// Returns the first [`ValidationError`] if any field is invalid.
    pub fn normalized(self) -> Result<Self, ValidationError> {
        // The content check runs once, inside the shared normalization.
        let content = UpdateEntry {
            title: self.title,
            note: self.note,
            location: self.location,
            tags: self.tags,
            observed_at: self.observed_at,
            keep_photo_ids: None,
            keep_audio: None,
            request_id: self.request_id,
        }
        .normalized()?;
        Ok(Self {
            observed_at: self.observed_at,
            title: content.title,
            note: content.note,
            location: content.location,
            tags: content.tags,
            request_id: self.request_id,
        })
    }
}

impl UpdateEntry {
    /// Report all invalid fields using the same trimmed values that would be stored.
    /// The observation time is checked against this machine's clock.
    #[must_use]
    pub fn validation_issues(&self) -> Vec<ValidationError> {
        let mut issues = content_issues(
            &self.title,
            self.note.as_deref(),
            self.location,
            &self.tags,
            self.observed_at,
        );
        if let Some(keep) = &self.keep_photo_ids {
            let distinct: HashSet<&Uuid> = keep.iter().collect();
            if keep.len() > MAX_PHOTOS_PER_ENTRY || distinct.len() != keep.len() {
                issues.push(ValidationError::InvalidPhotoList);
            }
        }
        issues
    }

    /// Validate and normalize replacement content as for a new entry.
    ///
    /// # Errors
    /// Returns the first [`ValidationError`] if any field is invalid.
    pub fn normalized(mut self) -> Result<Self, ValidationError> {
        if let Some(issue) = self.validation_issues().into_iter().next() {
            return Err(issue);
        }
        let trimmed_title = self.title.trim();
        if trimmed_title.len() != self.title.len() {
            self.title = trimmed_title.to_owned();
        }
        self.note = self.note.and_then(|note| {
            let note = with_lf_line_breaks(note);
            let trimmed = note.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() == note.len() {
                Some(note)
            } else {
                Some(trimmed.to_owned())
            }
        });
        self.tags = normalize_tags(&self.tags)?;
        Ok(self)
    }
}

/// The length that the title and note limits count: Unicode scalar values after trimming surrounding whitespace.
///
/// A line break counts as one in every form, as it is stored.
/// An emoji with a skin tone modifier counts as two, although it shows as one character.
#[must_use]
pub fn text_length(text: &str) -> usize {
    let text = text.trim();
    let pairs = text.matches("\r\n").count();
    text.chars().count().saturating_sub(pairs)
}

/// Turns every line break into a single newline.
///
/// Browsers submit a line break in a text area as CRLF, and pasted text can hold CRLF or a lone CR,
/// while the apps and the character limit count one character.
#[must_use]
pub fn with_lf_line_breaks(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/// Normalize one tag as stored: trim whitespace and fold to lowercase.
///
/// # Errors
/// Returns [`ValidationError::InvalidTag`] when the tag is empty, longer than [`TAG_MAX_CHARS`],
/// or contains a comma or control character.
pub fn normalize_tag(tag: &str) -> Result<String, ValidationError> {
    let tag = tag.trim().to_lowercase();
    let length = tag.chars().count();
    if length == 0 || length > TAG_MAX_CHARS || tag.chars().any(|c| c == ',' || c.is_control()) {
        return Err(ValidationError::InvalidTag);
    }
    Ok(tag)
}

/// Normalize every tag and drop repeats, keeping the first occurrence of each.
///
/// # Errors
/// Returns [`ValidationError::InvalidTag`] for an invalid tag,
/// or [`ValidationError::TooManyTags`] when more than [`MAX_TAGS_PER_ENTRY`] different tags remain.
pub fn normalize_tags(tags: &[String]) -> Result<Vec<String>, ValidationError> {
    let mut normalized: Vec<String> = Vec::with_capacity(tags.len());
    for tag in tags {
        let tag = normalize_tag(tag)?;
        if !normalized.contains(&tag) {
            normalized.push(tag);
        }
    }
    if normalized.len() > MAX_TAGS_PER_ENTRY {
        return Err(ValidationError::TooManyTags);
    }
    Ok(normalized)
}

/// Whether an observation time lies between [`OBSERVED_AT_EARLIEST`]
/// and [`MUTATION_CLOCK_SKEW_SECONDS`] past `now`, inclusive.
#[must_use]
pub fn observed_at_is_valid(observed_at: Timestamp, now: Timestamp) -> bool {
    let latest = now
        .checked_add(jiff::SignedDuration::from_secs(i64::from(MUTATION_CLOCK_SKEW_SECONDS)))
        .unwrap_or(Timestamp::MAX);
    (OBSERVED_AT_EARLIEST..=latest).contains(&observed_at)
}

/// List every invalid field of an entry's content, checking the observation time against this machine's clock.
fn content_issues(
    title: &str,
    note: Option<&str>,
    location: Option<EntryLocation>,
    tags: &[String],
    observed_at: Option<Timestamp>,
) -> Vec<ValidationError> {
    let mut issues = entry_issues(title, note, location, tags);
    if observed_at.is_some_and(|observed_at| !observed_at_is_valid(observed_at, Timestamp::now())) {
        issues.push(ValidationError::InvalidObservedAt);
    }
    issues
}

/// List every invalid field of trimmed entry content.
/// The order is the order of precedence, so the first issue is the one [`UpdateEntry::normalized`] reports.
fn entry_issues(
    title: &str,
    note: Option<&str>,
    location: Option<EntryLocation>,
    tags: &[String],
) -> Vec<ValidationError> {
    let mut issues = Vec::new();
    let title = title.trim();
    if title.is_empty() {
        issues.push(ValidationError::EmptyTitle);
    }
    if title.contains('\0') || note.is_some_and(|note| note.contains('\0')) {
        issues.push(ValidationError::InvalidCharacters);
    }
    if text_length(title) > TITLE_MAX_CHARS {
        issues.push(ValidationError::TitleTooLong);
    }
    if note.is_some_and(|note| text_length(note) > NOTE_MAX_CHARS) {
        issues.push(ValidationError::NoteTooLong);
    }
    if let Some(location) = location {
        if !(-90.0..=90.0).contains(&location.latitude) {
            issues.push(ValidationError::InvalidLatitude);
        }
        if !(-180.0..=180.0).contains(&location.longitude) {
            issues.push(ValidationError::InvalidLongitude);
        }
    }
    if let Err(issue) = normalize_tags(tags) {
        issues.push(issue);
    }
    issues
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Text from a few characters, so that line breaks, blanks, and tags that change when lowercased are common.
    fn text() -> impl Strategy<Value = String> {
        prop_oneof!["[\\r\\n\\t aAÄİΣ,]{0,8}", any::<String>()]
    }

    proptest! {
        #[test]
        fn normalization_is_idempotent_and_leaves_no_carriage_returns(
            title in text(),
            note in prop::option::of(text()),
            tags in prop::collection::vec(text(), 0..3),
        ) {
            let entry = NewEntry { tags, ..NewEntry::new(title, note) };
            let issues = entry.validation_issues();
            match entry.normalized() {
                Ok(once) => {
                    prop_assert_eq!(issues, []);
                    prop_assert!(!once.note.as_deref().unwrap_or_default().contains('\r'));
                    prop_assert_eq!(once.clone().normalized().unwrap(), once);
                }
                Err(error) => prop_assert_eq!(issues.first(), Some(&error)),
            }
        }
    }

    #[test]
    fn coordinates_survive_a_json_round_trip_exactly() {
        // Queued saves and server responses are compared for equality after being stored as JSON.
        for json in [
            r#"{"latitude":68.42,"longitude":28.3E-41}"#,
            r#"{"latitude":60.169855699999996,"longitude":24.938379000000001}"#,
        ] {
            let decoded: EntryLocation = serde_json::from_str(json).unwrap();
            let stored = serde_json::to_string(&decoded).unwrap();
            assert_eq!(
                serde_json::from_str::<EntryLocation>(&stored).unwrap(),
                decoded,
                "{json}"
            );
        }
    }

    #[test]
    fn every_line_break_in_a_note_is_stored_as_one_newline() {
        let entry = NewEntry::new("Lake".into(), Some("one\r\ntwo\rthree\r\r\nfour\n".into()));
        let note = entry.normalized().unwrap().note;
        assert_eq!(note.as_deref(), Some("one\ntwo\nthree\n\nfour"));

        // A line break counts once towards the limit, however a client sends it.
        let longest = "\r\n".repeat(NOTE_MAX_CHARS - 2);
        let entry = NewEntry::new("Lake".into(), Some(format!("a{longest}b")));
        assert_eq!(entry.validation_issues(), []);
        assert_eq!(text_length(&entry.normalized().unwrap().note.unwrap()), NOTE_MAX_CHARS);
    }

    #[test]
    fn observation_times_before_1900_or_ahead_of_the_clock_are_rejected() {
        let observed = |at: &str| NewEntry {
            observed_at: Some(at.parse().unwrap()),
            ..NewEntry::new("Lake".into(), None)
        };
        let ahead = Timestamp::now()
            .checked_add(jiff::SignedDuration::from_secs(
                i64::from(MUTATION_CLOCK_SKEW_SECONDS) + 60,
            ))
            .unwrap()
            .to_string();
        assert_eq!(
            observed("1899-12-31T23:59:59Z").normalized(),
            Err(ValidationError::InvalidObservedAt)
        );
        assert_eq!(observed(&ahead).normalized(), Err(ValidationError::InvalidObservedAt));
        assert!(observed("1900-01-01T00:00:00Z").normalized().is_ok());
        assert_eq!(
            observed(&ahead).validation_issues(),
            [ValidationError::InvalidObservedAt]
        );
    }

    #[test]
    fn text_length_counts_trimmed_scalar_values() {
        assert_eq!(text_length("  Lake \n"), 4);
        assert_eq!(text_length("\u{1F44D}\u{1F3FD} ä"), 4);
        let at_limit = format!(" {} ", "ä".repeat(TITLE_MAX_CHARS));
        assert_eq!(text_length(&at_limit), TITLE_MAX_CHARS);
        assert!(NewEntry::new(at_limit, None).normalized().is_ok());
    }

    #[test]
    fn tags_are_trimmed_folded_and_deduplicated_in_order() {
        let entry = NewEntry {
            tags: vec![" Birds ".into(), "ÄKÄS".into(), "birds".into()],
            ..NewEntry::new("Lake".into(), None)
        }
        .normalized()
        .unwrap();
        assert_eq!(entry.tags, ["birds", "äkäs"]);
    }

    #[test]
    fn updates_may_correct_the_observation_time_within_bounds() {
        let update = |observed_at: &str| UpdateEntry {
            title: "Heron".into(),
            note: None,
            location: None,
            tags: Vec::new(),
            observed_at: Some(observed_at.parse().unwrap()),
            request_id: None,
            keep_photo_ids: None,
            keep_audio: None,
        };
        assert_eq!(
            update("2025-11-14T12:34:56Z").normalized().unwrap().observed_at,
            Some("2025-11-14T12:34:56Z".parse().unwrap())
        );
        assert_eq!(
            update("1899-12-31T23:59:59Z").normalized(),
            Err(ValidationError::InvalidObservedAt)
        );
        let future = Timestamp::now() + jiff::SignedDuration::from_hours(1);
        assert_eq!(
            update(&future.to_string()).validation_issues(),
            [ValidationError::InvalidObservedAt]
        );
        let omitted: UpdateEntry = serde_json::from_value(serde_json::json!({"title": "Heron"})).unwrap();
        assert_eq!(omitted.observed_at, None);
    }

    #[test]
    fn rejects_invalid_or_too_many_tags() {
        for tag in ["", "  ", "a,b", "tab\tbed", &"x".repeat(TAG_MAX_CHARS + 1)] {
            assert_eq!(normalize_tag(tag), Err(ValidationError::InvalidTag), "{tag:?}");
        }
        assert_eq!(
            normalize_tag(&"ä".repeat(TAG_MAX_CHARS)).map(|tag| tag.chars().count()),
            Ok(TAG_MAX_CHARS)
        );
        let many: Vec<String> = (0..=MAX_TAGS_PER_ENTRY).map(|index| format!("tag{index}")).collect();
        assert_eq!(
            NewEntry {
                tags: many.clone(),
                ..NewEntry::new("Lake".into(), None)
            }
            .validation_issues(),
            [ValidationError::TooManyTags]
        );
        let repeated: Vec<String> = many.iter().take(MAX_TAGS_PER_ENTRY).cycle().take(30).cloned().collect();
        assert_eq!(normalize_tags(&repeated).map(|tags| tags.len()), Ok(MAX_TAGS_PER_ENTRY));
    }

    #[test]
    fn trims_and_drops_blank_note() {
        let entry = NewEntry::new("  Great tit  ".into(), Some("   ".into()))
            .normalized()
            .unwrap();
        assert_eq!(entry.title, "Great tit");
        assert_eq!(entry.note, None);
    }

    #[test]
    fn rejects_empty_title() {
        let result = NewEntry::new("   ".into(), None).normalized();
        assert_eq!(result, Err(ValidationError::EmptyTitle));
    }

    #[test]
    fn rejects_nul_characters() {
        assert_eq!(
            NewEntry::new("bad\0title".into(), None).normalized(),
            Err(ValidationError::InvalidCharacters)
        );
        assert_eq!(
            NewEntry::new("ok".into(), Some("bad\0note".into())).normalized(),
            Err(ValidationError::InvalidCharacters)
        );
    }

    #[test]
    fn rejects_long_title() {
        let result = NewEntry::new("x".repeat(TITLE_MAX_CHARS + 1), None).normalized();
        assert_eq!(result, Err(ValidationError::TitleTooLong));
    }

    #[test]
    fn counts_characters_not_bytes() {
        // "ä" is two bytes in UTF-8, but one character.
        let result = NewEntry::new("ä".repeat(TITLE_MAX_CHARS), None).normalized();
        assert!(result.is_ok());
    }

    #[test]
    fn reports_all_invalid_fields_including_non_finite_coordinates() {
        let mut draft = NewEntry::new("  ".into(), Some("x".repeat(NOTE_MAX_CHARS + 1)));
        draft.location = Some(EntryLocation {
            latitude: f64::NAN,
            longitude: f64::INFINITY,
        });
        assert_eq!(
            draft.validation_issues(),
            [
                ValidationError::EmptyTitle,
                ValidationError::NoteTooLong,
                ValidationError::InvalidLatitude,
                ValidationError::InvalidLongitude,
            ]
        );
    }

    #[test]
    fn the_first_reported_issue_is_the_one_normalization_rejects() {
        let long_title = "x".repeat(TITLE_MAX_CHARS + 1);
        let long_note = "x".repeat(NOTE_MAX_CHARS + 1);
        let titles = ["", "  ", "Field note", "bad\0title", long_title.as_str(), "x\0"];
        let notes = [
            None,
            Some("   "),
            Some("ok"),
            Some("bad\0note"),
            Some(long_note.as_str()),
        ];
        let coordinates = [0.0, 90.0, 90.5, -180.0, 180.5, f64::NAN, f64::INFINITY];
        let long_title_with_nul = format!("{long_title}\0");
        for title in titles.into_iter().chain([long_title_with_nul.as_str()]) {
            for note in notes {
                for latitude in coordinates {
                    for longitude in coordinates {
                        let location = (latitude != 0.0).then_some(EntryLocation { latitude, longitude });
                        let mut draft = NewEntry::new(title.into(), note.map(str::to_owned));
                        draft.location = location;
                        assert_eq!(
                            draft.validation_issues().first().cloned(),
                            draft.normalized().err(),
                            "title of {} chars, note of {:?} chars, {location:?}",
                            title.chars().count(),
                            note.map(|note| note.chars().count())
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn accepts_wgs84_edges_and_optional_create_fields() {
        let plain: NewEntry = serde_json::from_str(r#"{"title":"Field note"}"#).unwrap();
        assert_eq!(plain.location, None);
        assert_eq!(plain.request_id, None);

        let located: NewEntry =
            serde_json::from_str(r#"{"title":"Field note","location":{"latitude":-90,"longitude":180}}"#).unwrap();
        assert!(located.normalized().is_ok());
    }

    #[test]
    fn replacement_normalizes_text_and_accepts_missing_or_null_fields() {
        for wire in [
            r#"{"title":" Edit "}"#,
            r#"{"title":" Edit ","note":" ","location":null}"#,
        ] {
            let draft: UpdateEntry = serde_json::from_str(wire).unwrap();
            let normalized = draft.normalized().unwrap();
            assert_eq!(normalized.title, "Edit");
            assert_eq!(normalized.note, None);
            assert_eq!(normalized.location, None);
            assert_eq!(normalized.keep_photo_ids, None);
        }
    }

    #[test]
    fn kept_photo_lists_round_trip_and_reject_repeats_or_too_many() {
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        let draft: UpdateEntry =
            serde_json::from_value(serde_json::json!({"title": "Edit", "keep_photo_ids": [second, first]})).unwrap();
        let normalized = draft.normalized().unwrap();
        assert_eq!(normalized.keep_photo_ids, Some(vec![second, first]));
        assert_eq!(
            serde_json::to_value(&normalized).unwrap()["keep_photo_ids"],
            serde_json::json!([second, first])
        );

        let keep_all: UpdateEntry = serde_json::from_str(r#"{"title":"Edit"}"#).unwrap();
        assert!(serde_json::to_value(keep_all).unwrap().get("keep_photo_ids").is_none());

        for keep in [
            vec![first, first],
            (0..=MAX_PHOTOS_PER_ENTRY).map(|_| Uuid::now_v7()).collect(),
        ] {
            let draft: UpdateEntry =
                serde_json::from_value(serde_json::json!({"title": "Edit", "keep_photo_ids": keep})).unwrap();
            assert_eq!(draft.normalized(), Err(ValidationError::InvalidPhotoList));
        }
    }

    #[test]
    fn kept_audio_is_omitted_unless_given() {
        let keep: UpdateEntry = serde_json::from_str(r#"{"title":"Edit"}"#).unwrap();
        assert_eq!(keep.keep_audio, None);
        assert!(serde_json::to_value(keep).unwrap().get("keep_audio").is_none());
        let remove: UpdateEntry = serde_json::from_str(r#"{"title":"Edit","keep_audio":false}"#).unwrap();
        assert_eq!(remove.clone().normalized().unwrap().keep_audio, Some(false));
        assert_eq!(serde_json::to_value(remove).unwrap()["keep_audio"], false);
    }

    #[test]
    fn entry_audio_round_trips_and_is_omitted_without_a_clip() {
        let id = Uuid::now_v7();
        let wire = serde_json::json!({
            "id": Uuid::now_v7(),
            "revision": 1,
            "title": "Song thrush",
            "note": null,
            "created_at": "2026-03-14T12:34:56Z",
            "observed_at": "2026-03-14T12:34:56Z",
            "audio": {"id": id, "byte_size": 12_699, "duration_ms": 2_043},
        });
        let entry: Entry = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            entry.audio,
            Some(EntryAudio {
                id,
                byte_size: 12_699,
                duration_ms: 2_043
            })
        );
        assert_eq!(serde_json::to_value(&entry).unwrap(), wire);
        let silent = Entry { audio: None, ..entry };
        assert!(serde_json::to_value(silent).unwrap().get("audio").is_none());
    }

    #[test]
    fn entry_json_roundtrip() {
        let timestamp = "2026-03-14T12:34:56.123456Z";
        let wire = serde_json::json!({
            "id": Uuid::now_v7(),
            "revision": 3,
            "title": "Waxwing",
            "note": "Flock of 30",
            "created_at": timestamp,
            "observed_at": "2025-11-14T12:34:56Z",
        });
        let entry: Entry = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(entry.created_at, timestamp.parse::<Timestamp>().unwrap());
        assert_eq!(serde_json::to_value(entry).unwrap(), wire);
    }

    #[test]
    fn replay_size_and_quota_limits_have_their_documented_values() {
        assert_eq!(MUTATION_LIFETIME_SECONDS, 604_800);
        assert_eq!(MUTATION_CLOCK_SKEW_SECONDS, 300);
        assert_eq!(AUDIO_MAX_DURATION_MS, 30_500);
        assert_eq!(ENTRY_METADATA_MAX_BYTES, 16_384);
        assert_eq!(ACCOUNT_CONTENT_BYTE_LIMIT, 33_554_432);
    }

    #[test]
    fn observation_times_up_to_five_minutes_ahead_are_valid() {
        let now: Timestamp = "2026-06-01T12:00:00Z".parse().unwrap();
        assert!(observed_at_is_valid("2026-06-01T12:05:00Z".parse().unwrap(), now));
        assert!(!observed_at_is_valid("2026-06-01T12:05:01Z".parse().unwrap(), now));
    }

    #[test]
    fn western_and_southern_coordinates_are_valid() {
        for longitude in [-180.0, -120.5, -0.5] {
            let mut draft = NewEntry::new("Lake".into(), None);
            draft.location = Some(EntryLocation {
                latitude: -45.0,
                longitude,
            });
            assert_eq!(draft.validation_issues(), [], "{longitude}");
        }
        let mut draft = NewEntry::new("Lake".into(), None);
        draft.location = Some(EntryLocation {
            latitude: 0.0,
            longitude: -180.1,
        });
        assert_eq!(draft.validation_issues(), [ValidationError::InvalidLongitude]);
    }

    #[test]
    fn a_note_of_exactly_the_longest_length_is_accepted() {
        let longest = NewEntry::new("Lake".into(), Some("x".repeat(2000)));
        assert_eq!(longest.validation_issues(), []);
        let too_long = NewEntry::new("Lake".into(), Some("x".repeat(2001)));
        assert_eq!(too_long.validation_issues(), [ValidationError::NoteTooLong]);
    }

    #[test]
    fn replacements_keep_up_to_four_photos_and_trim_their_note() {
        let keep: Vec<Uuid> = (1..=4).map(Uuid::from_u128).collect();
        let draft = UpdateEntry {
            title: "Heron".into(),
            note: Some("  At dawn \n".into()),
            location: None,
            tags: Vec::new(),
            observed_at: None,
            request_id: None,
            keep_photo_ids: Some(keep.clone()),
            keep_audio: None,
        };
        assert_eq!(draft.validation_issues(), []);
        let normalized = draft.normalized().unwrap();
        assert_eq!(normalized.note.as_deref(), Some("At dawn"));
        assert_eq!(normalized.keep_photo_ids, Some(keep));
        let untrimmed = UpdateEntry {
            note: Some("At dusk".into()),
            ..normalized
        };
        assert_eq!(untrimmed.normalized().unwrap().note.as_deref(), Some("At dusk"));
    }
}
