//! Shared mobile core.
//!
//! The native apps call the HTTP client and shared validation through `UniFFI`.
//! Run `scripts/build-ios.sh` or `scripts/build-android.sh` to build the library and generate bindings.

// UniFFI's generated scaffolding uses `extern "C"` / `no_mangle`,
// which the workspace-wide `unsafe_code` lint would otherwise reject.
// Our own code here has no `unsafe`.
#![allow(unsafe_code, reason = "UniFFI scaffolding generates extern C functions")]

#[cfg(all(fieldlog_release_artifact, debug_assertions))]
compile_error!("A mobile release core must not enable debug assertions");

use api_types::{
    AUDIO_MAX_BYTES, AUDIO_MAX_DURATION_MS, AUDIO_MAX_SECONDS, MAX_PHOTOS_PER_ENTRY, NOTE_MAX_CHARS, NewEntry,
    PHOTO_MAX_BYTES, PHOTO_MAX_DIMENSION, TITLE_MAX_CHARS,
};
use uuid::Uuid;

mod auth;
mod client;
mod erase;
#[cfg(feature = "fuzzing")]
pub mod fuzzing;
mod local;
mod offline;
#[cfg(test)]
mod offline_queue_tests;
mod query;
mod release_config;
mod sync;
mod types;
mod upload;

pub use auth::{
    AccountProfile, AuthError, AuthPlatform, AuthSession, BrokerOptions, SignInIntent, broker_options,
    native_callback_url, native_issuer, validate_native_client,
};
pub use client::FieldlogClient;
pub(crate) use client::{
    AuthenticatedTransport, build_http_client, parse_backend_url, parse_entry_id, read_bounded_body, submission_time,
};
pub use erase::{EraseError, EraseState, account_erasure_pending};
pub use local::LocalNotebook;
pub use offline::{LocalDraft, OfflineError, OfflineStore, PendingMetadata, PendingSave};
pub(crate) use query::sort_newest_first;
pub use query::{
    EntryFilter, EntryQuery, EntrySection, EntrySectionGroup, EntrySort, ExportFormat, display_time, export_entries,
    export_file_name, export_media_type, group_entries, merge_entries, query_entries,
};
pub use release_config::{ReleaseConfiguration, release_configuration};
pub use sync::{
    ConflictResolution, ConflictResolutionOutcome, SyncEngine, SyncError, SyncFailureKind, SyncOutcome, SyncRunStatus,
    SyncSnapshot, SyncTrigger,
};
pub use types::{
    DevelopmentTls, DraftIssue, EntryAudio, EntryAudioCheck, EntryAudioEdit, EntryAudioLimits, EntryDraft,
    EntryLocation, EntryPhoto, EntryPhotoEdit, EntryPhotoLimits, EntryTextLimits, ErrorKind, ErrorReport,
    FieldlogError, LogEntry,
};
pub(crate) use upload::has_jpeg_markers;

uniffi::setup_scaffolding!();

/// The most characters of a note title a shared photo's file name keeps.
const SHARED_PHOTO_NAME_CHARS: usize = 60;

/// Validate an entry title with the same rules the backend uses.
///
/// Returns an error message to show in the UI, or `None` if the title is valid.
/// Lets callers validate a title locally without a network round-trip.
#[must_use]
pub fn validate_title(title: String) -> Option<String> {
    NewEntry::new(title, None).normalized().err().map(|err| err.to_string())
}

/// Validate a draft without sending any data to the backend.
///
/// An observation time is checked against this device's clock.
#[uniffi::export]
#[must_use]
pub fn validate_draft(draft: EntryDraft) -> Vec<DraftIssue> {
    // Only an observation time that no timestamp can represent fails the conversion.
    let issues = NewEntry::try_from(draft.clone()).map_or_else(
        |_| {
            let mut issues = NewEntry::try_from(EntryDraft {
                observed_at: None,
                ..draft
            })
            .map_or_else(|_| Vec::new(), |entry| entry.validation_issues());
            issues.push(api_types::ValidationError::InvalidObservedAt);
            issues
        },
        |entry| entry.validation_issues(),
    );
    issues.iter().map(DraftIssue::from_validation).collect()
}

/// Formats coordinates as "latitude, longitude" with five decimals and a decimal point in every locale.
///
/// Five decimals locate a point to about one meter.
/// A locale-independent form keeps copied or shared coordinates readable by maps and other apps,
/// where a Finnish decimal comma would be mistaken for the separator between the two numbers.
#[uniffi::export]
#[must_use]
pub fn format_coordinates(location: EntryLocation) -> String {
    api_types::format_coordinates(location.into())
}

/// Builds the plain text a note is shared as: its title, observation date, note, and coordinates.
///
/// `observed_date` is the date as the app shows it, so the shared text follows the user's locale.
/// Parts are separated by blank lines, and a missing or blank note is left out.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI lowers records and strings as owned values"
)]
pub fn share_text(entry: LogEntry, observed_date: String) -> String {
    api_types::share_text(
        &entry.title,
        &observed_date,
        entry.note.as_deref(),
        entry.location.map(Into::into),
    )
}

/// The file name a shared note photo gets: the title without path or control characters, or "note".
///
/// Letters, digits, spaces, hyphens, and underscores are kept, so the name is safe on every file system
/// and an app receiving the photo shows which note it came from.
#[uniffi::export]
#[must_use]
pub fn shared_photo_name(title: &str) -> String {
    let kept: String = title
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect();
    let base: String = kept.trim().chars().take(SHARED_PHOTO_NAME_CHARS).collect();
    let base = base.trim();
    format!("{}.jpg", if base.is_empty() { "note" } else { base })
}

/// Classifies an error from a direct client call, such as a save or an edit, for the app.
#[uniffi::export]
#[must_use]
#[expect(clippy::needless_pass_by_value, reason = "UniFFI lowers errors as owned values")]
pub fn error_kind(error: FieldlogError) -> ErrorKind {
    error.kind()
}

/// Describes an error from a direct client call for the support details in the app.
#[uniffi::export]
#[must_use]
#[expect(clippy::needless_pass_by_value, reason = "UniFFI lowers errors as owned values")]
pub fn error_report(error: FieldlogError) -> ErrorReport {
    ErrorReport::from(&error)
}

/// The most saves an offline queue holds before it refuses new ones with a full-queue error.
///
/// A local notebook moving to an account sends at most this many notes per batch.
#[uniffi::export]
#[must_use]
pub fn pending_save_limit() -> u32 {
    u32::try_from(offline::MAX_PENDING).unwrap_or(u32::MAX)
}

/// The length a title or note counter shows, counted the way the shared limits count it.
///
/// Surrounding whitespace is not counted, and every Unicode scalar value counts as one,
/// so an emoji with a skin tone modifier counts as two.
#[uniffi::export]
#[must_use]
#[expect(clippy::needless_pass_by_value, reason = "UniFFI lowers strings as owned values")]
pub fn entry_text_length(text: String) -> u32 {
    u32::try_from(api_types::text_length(&text)).unwrap_or(u32::MAX)
}

/// Generate a fresh UUID v7 for a create request.
#[uniffi::export]
#[must_use]
pub fn new_entry_id() -> String {
    Uuid::now_v7().to_string()
}

/// Build identity of the shared core: package version, Git branch, short commit SHA, and UTC build time.
#[uniffi::export]
#[must_use]
pub fn core_version() -> String {
    env!("VERSION_STRING").to_owned()
}

/// Return the shared server and client limits for JPEG attachments.
#[uniffi::export]
#[must_use]
pub fn entry_photo_limits() -> EntryPhotoLimits {
    EntryPhotoLimits {
        max_bytes: u32::try_from(PHOTO_MAX_BYTES).unwrap_or(u32::MAX),
        max_dimension: u32::from(PHOTO_MAX_DIMENSION),
        max_photos: u32::try_from(MAX_PHOTOS_PER_ENTRY).unwrap_or(u32::MAX),
    }
}

/// Return the shared server and client limits for audio clips.
#[uniffi::export]
#[must_use]
pub fn entry_audio_limits() -> EntryAudioLimits {
    EntryAudioLimits {
        max_seconds: AUDIO_MAX_SECONDS,
        max_duration_ms: AUDIO_MAX_DURATION_MS,
        max_bytes: u32::try_from(AUDIO_MAX_BYTES).unwrap_or(u32::MAX),
    }
}

/// Check a recording before saving it, with the rules the backend applies on receipt,
/// and read its playing time.
///
/// The check reads only the file's container structure and never decodes the audio.
#[uniffi::export]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "UniFFI lowers byte arrays as an owned value"
)]
pub fn inspect_entry_audio(clip: Vec<u8>) -> EntryAudioCheck {
    EntryAudioCheck::of(&clip)
}

/// Return the shared server and client character limits for entry text fields.
#[uniffi::export]
#[must_use]
pub fn entry_text_limits() -> EntryTextLimits {
    EntryTextLimits {
        max_title_chars: u32::try_from(TITLE_MAX_CHARS).unwrap_or(u32::MAX),
        max_note_chars: u32::try_from(NOTE_MAX_CHARS).unwrap_or(u32::MAX),
        max_tags: u32::try_from(api_types::MAX_TAGS_PER_ENTRY).unwrap_or(u32::MAX),
        max_tag_chars: u32::try_from(api_types::TAG_MAX_CHARS).unwrap_or(u32::MAX),
    }
}

/// Normalize a typed tag the way saving stores it: trimmed and in lowercase.
///
/// Returns `None` for a tag that saving would reject:
/// a blank tag, one longer than the tag limit, or one with a comma or control character.
#[uniffi::export]
#[must_use]
#[expect(clippy::needless_pass_by_value, reason = "UniFFI lowers strings as owned values")]
pub fn normalized_tag(tag: String) -> Option<String> {
    api_types::normalize_tag(&tag).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use api_types::ENTRY_METADATA_MAX_BYTES;
    #[cfg(not(debug_assertions))]
    use reqwest::Url;

    use crate::client::*;
    use crate::upload::*;

    #[test]
    fn titles_are_checked_with_the_backend_rules() {
        assert_eq!(validate_title("Wren".into()), None);
        assert_eq!(validate_title("  ".into()).as_deref(), Some("title must not be empty"));
    }

    #[test]
    fn offline_queues_hold_100_saves() {
        assert_eq!(pending_save_limit(), 100);
    }

    #[test]
    fn an_unrepresentable_observation_time_is_reported_with_the_other_issues() {
        let far_future = UNIX_EPOCH.checked_add(Duration::from_secs(1_000_000_000_000)).unwrap();
        let draft = EntryDraft {
            title: " ".into(),
            note: None,
            observed_at: Some(far_future),
            location: None,
            tags: Vec::new(),
        };
        assert_eq!(
            validate_draft(draft),
            [DraftIssue::EmptyTitle, DraftIssue::InvalidObservedAt]
        );
    }

    #[test]
    fn recordings_are_too_large_only_past_the_byte_limit() {
        assert_eq!(EntryAudioCheck::of(&[]), EntryAudioCheck::Unsupported);
        assert_eq!(EntryAudioCheck::of(&vec![0; 640_000]), EntryAudioCheck::Unsupported);
        assert_eq!(EntryAudioCheck::of(&vec![0; 640_001]), EntryAudioCheck::TooLarge);
    }

    #[test]
    fn counters_count_like_the_shared_limits() {
        assert_eq!(entry_text_length("  \u{1F44D}\u{1F3FD} note \n".to_owned()), 7);
        assert_eq!(entry_text_length(String::new()), 0);
    }

    #[test]
    fn errors_are_classified_without_the_app_reading_statuses() {
        let server = |status| FieldlogError::Server {
            status,
            detail: String::new(),
            request_id: None,
        };
        let detail = String::new;
        let cases = [
            (FieldlogError::InvalidInput { detail: detail() }, ErrorKind::Invalid),
            (server(413), ErrorKind::Invalid),
            (server(422), ErrorKind::Invalid),
            (FieldlogError::Unauthenticated, ErrorKind::Unauthorized),
            (FieldlogError::Network { detail: detail() }, ErrorKind::Retryable),
            (
                FieldlogError::RetryableServer {
                    status: 503,
                    detail: detail(),
                    request_id: None,
                },
                ErrorKind::Retryable,
            ),
            (FieldlogError::Conflict { detail: detail() }, ErrorKind::StaleRevision),
            (server(409), ErrorKind::RequestReused),
            (server(404), ErrorKind::Missing),
            (
                FieldlogError::AuthenticationFailed { detail: detail() },
                ErrorKind::Authentication,
            ),
            (
                FieldlogError::UnexpectedResponse { detail: detail() },
                ErrorKind::Failed,
            ),
            (server(500), ErrorKind::Failed),
        ];
        for (error, kind) in cases {
            assert_eq!(error_kind(error.clone()), kind, "{error:?}");
        }
    }

    #[test]
    fn coordinates_use_a_decimal_point_and_five_decimals() {
        let location = EntryLocation {
            latitude: 60.169_9,
            longitude: -24.938_412_6,
        };
        assert_eq!(format_coordinates(location), "60.16990, -24.93841");
    }

    #[test]
    fn shared_text_lists_title_date_note_and_coordinates() {
        let mut entry = LogEntry {
            id: new_entry_id(),
            revision: 1,
            title: "Trailhead".to_owned(),
            note: Some("Muddy path".to_owned()),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            location: Some(EntryLocation {
                latitude: 61.5,
                longitude: 23.75,
            }),
            photos: Vec::new(),
            observed_at: None,
            tags: Vec::new(),
            audio: None,
        };
        assert_eq!(
            share_text(entry.clone(), "14.3.2026".to_owned()),
            "Trailhead\n\n14.3.2026\n\nMuddy path\n\n61.50000, 23.75000"
        );
        entry.note = Some("  ".to_owned());
        entry.location = None;
        assert_eq!(share_text(entry, "14 Mar 2026".to_owned()), "Trailhead\n\n14 Mar 2026");
    }

    #[test]
    fn core_version_identifies_the_compiled_build() {
        let short_commit: String = env!("GIT_COMMIT").chars().take(12).collect();
        assert_eq!(
            core_version(),
            format!(
                "{} · {} · {short_commit} · {}",
                env!("CARGO_PKG_VERSION"),
                env!("GIT_BRANCH"),
                env!("BUILD_TIME")
            )
        );
    }

    #[test]
    fn rejects_non_jpeg_or_oversized_attachments_before_networking() {
        assert!(matches!(
            validate_upload_photo(b"not jpeg"),
            Err(FieldlogError::InvalidInput { .. })
        ));
        let mut oversized = vec![0; PHOTO_MAX_BYTES + 1];
        oversized[..2].copy_from_slice(&[0xff, 0xd8]);
        oversized[PHOTO_MAX_BYTES - 1..].copy_from_slice(&[0xff, 0xd9]);
        assert!(matches!(
            validate_upload_photo(&oversized),
            Err(FieldlogError::InvalidInput { .. })
        ));
        assert_eq!(entry_photo_limits().max_bytes, 3_000_000);
        assert_eq!(entry_photo_limits().max_dimension, 2560);
    }

    #[test]
    fn recordings_are_checked_like_the_backend_checks_them() {
        let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
        let EntryAudioCheck::Valid { duration_ms } = inspect_entry_audio(clip.clone()) else {
            panic!("the two-second fixture is a valid clip");
        };
        assert!((1_900..=2_200).contains(&duration_ms));
        let long = include_bytes!("../../api-types/tests/fixtures/audio/thirty-one-seconds.m4a").to_vec();
        assert_eq!(inspect_entry_audio(long), EntryAudioCheck::InvalidDuration);
        let video = include_bytes!("../../api-types/tests/fixtures/audio/with-video.mp4").to_vec();
        assert_eq!(inspect_entry_audio(video), EntryAudioCheck::Unsupported);
        assert_eq!(inspect_entry_audio(b"not audio".to_vec()), EntryAudioCheck::Unsupported);
        assert_eq!(
            inspect_entry_audio(vec![0; AUDIO_MAX_BYTES + 1]),
            EntryAudioCheck::TooLarge
        );
        assert!(validate_upload_audio(&clip).is_ok());
        assert_eq!(
            entry_audio_limits(),
            EntryAudioLimits {
                max_seconds: 30,
                max_duration_ms: 30_500,
                max_bytes: 640_000,
            }
        );
    }

    #[test]
    fn only_transient_http_write_errors_are_retryable() {
        for (status, retryable) in [
            (408, true),
            (413, false),
            (422, false),
            (429, true),
            (502, true),
            (503, true),
            (504, true),
            (409, false),
            (412, false),
        ] {
            let error = classify_write_error(FieldlogError::Server {
                status,
                detail: "detail".into(),
                request_id: None,
            });
            assert_eq!(
                matches!(error, FieldlogError::RetryableServer { status: actual, .. } if actual == status),
                retryable
            );
        }
    }

    #[test]
    fn retryable_writes_keep_the_request_id() {
        let error = classify_write_error(FieldlogError::Server {
            status: 503,
            detail: "database error".into(),
            request_id: Some("0f6c1a52-aaaa".into()),
        });
        assert_eq!(
            error_report(error),
            ErrorReport {
                code: "UNAVAILABLE".into(),
                status: Some(503),
                detail: "temporary server error 503: database error".into(),
                request_id: Some("0f6c1a52-aaaa".into()),
            }
        );
    }

    #[test]
    fn errors_without_a_response_report_no_status_or_request_id() {
        let report = error_report(FieldlogError::Unauthenticated);
        assert_eq!(report.code, "SIGN_IN_REQUIRED");
        assert_eq!((report.status, report.request_id), (None, None));
    }

    #[test]
    fn stale_revisions_become_conflicts_and_updates_send_if_match() {
        let error = classify_write_error(FieldlogError::Server {
            status: 412,
            detail: "changed".into(),
            request_id: None,
        });
        assert_eq!(
            error,
            FieldlogError::Conflict {
                detail: "changed".into()
            }
        );
        assert_eq!(if_match(Some(7)), "\"7\"");
        assert_eq!(if_match(None), "*");
    }

    #[test]
    fn statuses_read_as_their_reason_phrase() {
        assert_eq!(status_text(reqwest::StatusCode::NOT_FOUND), "Not Found");
        assert_eq!(
            status_text(reqwest::StatusCode::from_u16(599).unwrap()),
            "unknown error"
        );
    }

    #[test]
    fn development_hosts_are_local_names_or_private_addresses() {
        for host in [
            "http://localhost",
            "http://printer.local",
            "http://mac.LOCAL",
            "http://10.0.0.2",
            "http://169.254.1.2",
            "http://[fd00::2]",
            "http://[fe80::2]",
        ] {
            assert!(is_development_http_host(&reqwest::Url::parse(host).unwrap()), "{host}");
        }
        for host in ["http://example.org", "http://localhost.example.org", "http://8.8.8.8"] {
            assert!(!is_development_http_host(&reqwest::Url::parse(host).unwrap()), "{host}");
        }
    }

    #[test]
    fn test_transports_allow_plain_http_only_on_loopback() {
        let allows = |url: &str| AuthenticatedTransport::TestLoopbackHttp.allows(&reqwest::Url::parse(url).unwrap());
        assert!(allows("http://127.0.0.1:9/"));
        assert!(allows("https://example.org/"));
        assert!(!allows("http://example.org/"));
    }

    #[test]
    fn accepts_local_and_hosted_backend_urls() {
        for (input, entries) in [
            ("http://mac.local:8080", "http://mac.local:8080/entries"),
            ("https://example.com/api", "https://example.com/api/entries"),
        ] {
            assert_eq!(
                parse_backend_url(input).unwrap().join("entries").unwrap().as_str(),
                entries
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_clients_send_plain_http_only_to_development_hosts() {
        for backend in [
            "http://localhost:8080",
            "http://127.0.0.1:8080",
            "http://[::1]:8080",
            "http://10.0.2.2:8080",
            "http://192.168.1.20:8080",
            "http://mac.local:8080",
            "https://api.example",
        ] {
            assert!(FieldlogClient::new(backend).is_ok(), "{backend}");
        }
        for backend in ["http://api.example", "http://8.8.8.8", "http://[2001:db8::1]"] {
            assert!(
                matches!(FieldlogClient::new(backend), Err(FieldlogError::InvalidInput { .. })),
                "{backend}"
            );
        }
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_clients_accept_only_the_configured_backend() {
        if let Ok(configuration) = release_configuration() {
            assert!(FieldlogClient::new(&configuration.api_base_url).is_ok());
            let other = Url::parse(&configuration.api_base_url)
                .unwrap()
                .join("unapproved-backend")
                .unwrap();
            assert!(matches!(
                FieldlogClient::new(other.as_str()),
                Err(FieldlogError::InvalidInput { .. })
            ));
        } else {
            assert!(matches!(
                FieldlogClient::new("https://api.example"),
                Err(FieldlogError::InvalidInput { .. })
            ));
        }
    }

    #[test]
    fn rejects_urls_that_cannot_be_used_as_backend_roots() {
        for input in [
            "not a url",
            "mac.local:8080",
            "file:///tmp",
            "https://user@example.com",
            "https://example.com/?q=1",
            "https://example.com/#fragment",
        ] {
            assert!(
                matches!(parse_backend_url(input), Err(FieldlogError::InvalidInput { .. })),
                "{input}"
            );
        }
    }

    #[test]
    fn draft_validation_maps_each_shared_issue() {
        let valid = EntryDraft {
            observed_at: None,
            title: "Title".into(),
            note: None,
            location: None,
            tags: Vec::new(),
        };
        let location = |latitude, longitude| Some(EntryLocation { latitude, longitude });
        for (draft, issue) in [
            (
                EntryDraft {
                    title: " ".into(),
                    ..valid.clone()
                },
                DraftIssue::EmptyTitle,
            ),
            (
                EntryDraft {
                    title: "t".repeat(api_types::TITLE_MAX_CHARS + 1),
                    ..valid.clone()
                },
                DraftIssue::TitleTooLong,
            ),
            (
                EntryDraft {
                    note: Some("n".repeat(api_types::NOTE_MAX_CHARS + 1)),
                    ..valid.clone()
                },
                DraftIssue::NoteTooLong,
            ),
            (
                EntryDraft {
                    location: location(91.0, 0.0),
                    ..valid.clone()
                },
                DraftIssue::InvalidLatitude,
            ),
            (
                EntryDraft {
                    location: location(0.0, 181.0),
                    ..valid.clone()
                },
                DraftIssue::InvalidLongitude,
            ),
            (
                EntryDraft {
                    title: "Bad\0title".into(),
                    ..valid.clone()
                },
                DraftIssue::InvalidCharacters,
            ),
            (
                EntryDraft {
                    observed_at: SystemTime::now().checked_add(Duration::from_hours(1)),
                    ..valid.clone()
                },
                DraftIssue::InvalidObservedAt,
            ),
            (
                EntryDraft {
                    observed_at: UNIX_EPOCH.checked_sub(Duration::from_hours(80 * 365 * 24)),
                    ..valid.clone()
                },
                DraftIssue::InvalidObservedAt,
            ),
        ] {
            assert_eq!(validate_draft(draft), vec![issue]);
        }
        assert_eq!(validate_draft(valid), Vec::<DraftIssue>::new());
        let limits = entry_text_limits();
        assert_eq!(limits.max_title_chars, u32::try_from(TITLE_MAX_CHARS).unwrap());
        assert_eq!(limits.max_note_chars, u32::try_from(NOTE_MAX_CHARS).unwrap());
    }

    #[test]
    fn rejects_oversized_metadata_and_invalid_ids_before_networking() {
        let metadata = "m".repeat(ENTRY_METADATA_MAX_BYTES);
        assert!(matches!(
            serialize_metadata(&metadata),
            Err(FieldlogError::InvalidInput { .. })
        ));
        assert!(matches!(
            parse_entry_id("not-a-uuid"),
            Err(FieldlogError::InvalidInput { .. })
        ));
    }

    #[test]
    fn only_missing_sign_in_maps_to_unauthenticated() {
        assert_eq!(
            FieldlogError::from(AuthError::NotSignedIn),
            FieldlogError::Unauthenticated
        );
        assert!(matches!(
            FieldlogError::from(AuthError::Provider),
            FieldlogError::Network { .. }
        ));
    }

    /// Client checks against canned loopback responses, which only debug clients may use without HTTPS.
    #[cfg(debug_assertions)]
    mod backend_responses {
        use std::sync::Arc;

        use axum::Router;
        use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
        use axum::http::{HeaderMap, StatusCode};
        use axum::response::IntoResponse as _;
        use serde_json::{Value, json};

        use super::*;

        #[tokio::test]
        async fn creates_reject_responses_that_drop_the_location_or_change_the_photo_state() {
            let id = Uuid::now_v7();
            let located = EntryDraft {
                observed_at: None,
                title: "Title".into(),
                note: None,
                location: Some(EntryLocation {
                    latitude: 1.0,
                    longitude: 2.0,
                }),
                tags: Vec::new(),
            };
            let client = serve("application/json", entry_json(id, 1, false, true)).await;
            assert!(client.save_entry(located.clone(), &id.to_string()).await.is_ok());

            let client = serve("application/json", entry_json(id, 1, false, false)).await;
            assert!(matches!(
                client.save_entry(located, &id.to_string()).await,
                Err(FieldlogError::UnexpectedResponse { .. })
            ));
            let client = serve("application/json", entry_json(id, 1, true, false)).await;
            assert!(matches!(
                client.add_entry("Title".into(), None).await,
                Err(FieldlogError::UnexpectedResponse { .. })
            ));
        }

        #[tokio::test]
        async fn updates_reject_responses_that_do_not_reflect_the_edit() {
            let id = Uuid::now_v7();
            let draft = EntryDraft {
                observed_at: None,
                title: "Title".into(),
                note: None,
                location: None,
                tags: Vec::new(),
            };
            let client = serve("application/json", entry_json(id, 2, false, false)).await;
            assert!(
                client
                    .update_entry_with_media(
                        &id.to_string(),
                        draft.clone(),
                        EntryPhotoEdit::Change {
                            keep_photo_ids: Vec::new(),
                            add: Vec::new()
                        },
                        EntryAudioEdit::Keep,
                        Some(1)
                    )
                    .await
                    .is_ok()
            );
            for (response, photo) in [
                (entry_json(Uuid::now_v7(), 2, false, false), EntryPhotoEdit::Keep),
                (entry_json(id, 2, false, true), EntryPhotoEdit::Keep),
                (
                    entry_json(id, 2, true, false),
                    EntryPhotoEdit::Change {
                        keep_photo_ids: Vec::new(),
                        add: Vec::new(),
                    },
                ),
                (entry_json(id, 1, false, false), EntryPhotoEdit::Keep),
            ] {
                let client = serve("application/json", response).await;
                assert!(matches!(
                    client
                        .update_entry_with_media(&id.to_string(), draft.clone(), photo, EntryAudioEdit::Keep, Some(1))
                        .await,
                    Err(FieldlogError::UnexpectedResponse { .. })
                ));
            }
        }

        #[tokio::test]
        async fn writes_reject_responses_that_do_not_reflect_the_audio_change() {
            let id = Uuid::now_v7();
            let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
            let draft = EntryDraft {
                observed_at: None,
                title: "Title".into(),
                note: None,
                location: None,
                tags: Vec::new(),
            };
            let with_clip = || with_audio(&entry_json(id, 1, false, false));
            let client = serve("application/json", with_clip()).await;
            let saved = client
                .save_entry_with_media(draft.clone(), &id.to_string(), Vec::new(), Some(clip.clone()))
                .await
                .unwrap();
            assert_eq!(saved.audio.map(|audio| audio.duration_ms), Some(2_043));
            let client = serve("application/json", entry_json(id, 1, false, false)).await;
            assert!(matches!(
                client
                    .save_entry_with_media(draft.clone(), &id.to_string(), Vec::new(), Some(clip.clone()))
                    .await,
                Err(FieldlogError::UnexpectedResponse { .. })
            ));
            assert!(matches!(
                client
                    .save_entry_with_media(draft.clone(), &id.to_string(), Vec::new(), Some(b"not audio".to_vec()))
                    .await,
                Err(FieldlogError::InvalidInput { .. })
            ));

            let edited = || with_audio(&entry_json(id, 2, false, false));
            for (response, audio, accepted) in [
                (edited(), EntryAudioEdit::Keep, true),
                (entry_json(id, 2, false, false), EntryAudioEdit::Keep, true),
                (entry_json(id, 2, false, false), EntryAudioEdit::Remove, true),
                (edited(), EntryAudioEdit::Remove, false),
                (edited(), EntryAudioEdit::Replace { clip: clip.clone() }, true),
                (
                    entry_json(id, 2, false, false),
                    EntryAudioEdit::Replace { clip: clip.clone() },
                    false,
                ),
            ] {
                let client = serve("application/json", response).await;
                let result = client
                    .update_entry_with_media(&id.to_string(), draft.clone(), EntryPhotoEdit::Keep, audio, Some(1))
                    .await;
                assert_eq!(result.is_ok(), accepted, "{result:?}");
            }
        }

        #[tokio::test]
        async fn audio_downloads_require_a_valid_clip() {
            let id = Uuid::now_v7().to_string();
            let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
            let client = serve("audio/mp4", clip.clone()).await;
            assert_eq!(client.entry_audio(&id, &id).await, Ok(clip.clone()));
            for (content_type, body) in [("audio/mpeg", clip), ("audio/mp4", b"not audio".to_vec())] {
                let client = serve(content_type, body).await;
                assert!(matches!(
                    client.entry_audio(&id, &id).await,
                    Err(FieldlogError::Network { .. })
                ));
            }
        }

        #[tokio::test]
        async fn restores_return_the_requested_entry() {
            let id = Uuid::now_v7();
            let client = serve("application/json", entry_json(id, 3, true, false)).await;
            let restored = client.restore_entry(&id.to_string()).await.unwrap();
            assert_eq!(
                (restored.id, restored.revision, !restored.photos.is_empty()),
                (id.to_string(), 3, true)
            );

            let client = serve("application/json", entry_json(Uuid::now_v7(), 3, false, false)).await;
            assert!(matches!(
                client.restore_entry(&id.to_string()).await,
                Err(FieldlogError::UnexpectedResponse { .. })
            ));
            assert!(matches!(
                client.restore_entry("not-a-uuid").await,
                Err(FieldlogError::InvalidInput { .. })
            ));
        }

        #[tokio::test]
        async fn restoring_an_entry_passes_proxies_that_require_a_content_length() {
            let id = Uuid::now_v7();
            let entry = entry_json(id, 3, false, false);
            let client = serve_router(Router::new().fallback(move |headers: HeaderMap| async move {
                if headers.get(CONTENT_LENGTH).is_none_or(|length| length != "0") {
                    return StatusCode::LENGTH_REQUIRED.into_response();
                }
                ([(CONTENT_TYPE, "application/json")], entry).into_response()
            }))
            .await;
            assert_eq!(client.restore_entry(&id.to_string()).await.unwrap().id, id.to_string());
        }

        #[tokio::test]
        async fn photo_downloads_require_a_jpeg_response() {
            let id = Uuid::now_v7().to_string();
            let jpeg = vec![0xff, 0xd8, 0, 0xff, 0xd9];
            let client = serve("image/jpeg", jpeg.clone()).await;
            assert_eq!(client.entry_photo(&id, &id).await, Ok(jpeg.clone()));
            for (content_type, body) in [("image/png", jpeg), ("image/jpeg", b"not a jpeg".to_vec())] {
                let client = serve(content_type, body).await;
                assert!(matches!(
                    client.entry_photo(&id, &id).await,
                    Err(FieldlogError::Network { .. })
                ));
            }
        }

        #[tokio::test]
        async fn listings_merge_changes_since_the_last_token_and_start_over_when_it_expires() {
            let entry = |id: u128, revision: u64, created_at: &str| {
                let mut entry: Value =
                    serde_json::from_slice(&entry_json(Uuid::from_u128(id), revision, false, false)).unwrap();
                entry["created_at"] = json!(created_at);
                entry
            };
            let responses = Arc::new(std::sync::Mutex::new(vec![
                (
                    None,
                    StatusCode::OK,
                    json!({"entries": [entry(1, 1, "2026-01-01T00:00:00Z"), entry(2, 1, "2026-01-02T00:00:00Z")], "deleted_ids": [], "next_since": "10:1"}),
                ),
                (
                    Some("10:1"),
                    StatusCode::OK,
                    json!({"entries": [entry(2, 2, "2026-01-02T00:00:00Z"), entry(3, 1, "2026-01-03T00:00:00Z")], "deleted_ids": [Uuid::from_u128(1)], "next_since": "20:2"}),
                ),
                (Some("20:2"), StatusCode::GONE, json!({"error": "change token expired"})),
                (
                    None,
                    StatusCode::OK,
                    json!({"entries": [entry(4, 1, "2026-01-04T00:00:00Z")], "deleted_ids": [], "next_since": "30:3"}),
                ),
            ]));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let served = responses.clone();
            let router = Router::new().route(
                "/entries/changes",
                axum::routing::get(
                    move |axum::extract::Query(query): axum::extract::Query<api_types::EntryChangesQuery>| async move {
                        let (since, status, body) = served.lock().unwrap().remove(0);
                        assert_eq!(query.since.as_deref(), since);
                        (status, axum::Json(body))
                    },
                ),
            );
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = FieldlogClient::new(&base).unwrap();
            let listed = |entries: Vec<LogEntry>| {
                entries
                    .into_iter()
                    .map(|entry| (entry.id, entry.revision))
                    .collect::<Vec<_>>()
            };
            let id = |value: u128| Uuid::from_u128(value).to_string();

            assert_eq!(listed(client.list_entries().await.unwrap()), [(id(2), 1), (id(1), 1)]);
            assert_eq!(listed(client.list_entries().await.unwrap()), [(id(3), 1), (id(2), 2)]);
            assert_eq!(listed(client.list_entries().await.unwrap()), [(id(4), 1)]);
            assert!(responses.lock().unwrap().is_empty());
        }

        #[tokio::test]
        async fn listings_reject_malformed_or_oversized_responses() {
            let entries: Vec<_> = (0..=u128::from(api_types::ACCOUNT_ENTRY_LIMIT))
                .map(|id| serde_json::from_slice::<Value>(&entry_json(Uuid::from_u128(id), 1, false, false)).unwrap())
                .collect();
            for invalid in [
                json!({"entries": entries, "deleted_ids": [], "next_since": "1:1"}),
                json!({"entries": [], "deleted_ids": [], "next_since": ""}),
                json!({"entries": []}),
            ] {
                let client = serve("application/json", serde_json::to_vec(&invalid).unwrap()).await;
                assert!(matches!(
                    client.list_entries().await,
                    Err(FieldlogError::Network { .. })
                ));
            }
        }

        #[tokio::test]
        async fn a_replayed_create_may_return_a_later_edit_of_the_note() {
            let id = Uuid::now_v7();
            let located = EntryDraft {
                observed_at: None,
                title: "Title".into(),
                note: None,
                location: Some(EntryLocation {
                    latitude: 1.0,
                    longitude: 2.0,
                }),
                tags: Vec::new(),
            };
            let client = serve("application/json", entry_json(id, 2, false, false)).await;
            assert!(client.save_entry(located, &id.to_string()).await.is_ok());
        }

        #[tokio::test]
        async fn creates_without_a_field_time_send_the_submission_time() {
            let seen = Arc::new(std::sync::Mutex::new(Value::Null));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let router = Router::new().route(
                "/entries",
                axum::routing::post({
                    let seen = Arc::clone(&seen);
                    move |mut multipart: axum::extract::Multipart| async move {
                        let field = multipart.next_field().await.unwrap().unwrap();
                        let metadata: Value = serde_json::from_slice(&field.bytes().await.unwrap()).unwrap();
                        let id = Uuid::parse_str(metadata["request_id"].as_str().unwrap()).unwrap();
                        *seen.lock().unwrap() = metadata;
                        (
                            StatusCode::CREATED,
                            [(CONTENT_TYPE, "application/json")],
                            entry_json(id, 1, false, false),
                        )
                    }
                }),
            );
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = FieldlogClient::new(&base).unwrap();
            let id = Uuid::now_v7();
            client
                .save_entry_with_media(
                    EntryDraft {
                        observed_at: None,
                        title: "Title".into(),
                        note: None,
                        location: None,
                        tags: Vec::new(),
                    },
                    &id.to_string(),
                    Vec::new(),
                    None,
                )
                .await
                .unwrap();
            let sent = seen.lock().unwrap()["observed_at"]
                .as_str()
                .unwrap()
                .parse::<jiff::Timestamp>()
                .unwrap();
            assert_eq!(
                Some(sent),
                submission_time(id).map(|time| jiff::Timestamp::try_from(time).unwrap())
            );
        }

        #[tokio::test]
        async fn a_replaced_clip_is_uploaded_with_the_edit() {
            let id = Uuid::now_v7();
            let clip = include_bytes!("../../api-types/tests/fixtures/audio/two-seconds.m4a").to_vec();
            let parts = Arc::new(std::sync::Mutex::new(Vec::new()));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let router = Router::new().fallback({
                let parts = Arc::clone(&parts);
                move |mut multipart: axum::extract::Multipart| async move {
                    while let Some(field) = multipart.next_field().await.unwrap() {
                        let name = field.name().unwrap().to_owned();
                        let len = field.bytes().await.unwrap().len();
                        parts.lock().unwrap().push((name, len));
                    }
                    (
                        [(CONTENT_TYPE, "application/json")],
                        with_audio(&entry_json(id, 2, false, false)),
                    )
                }
            });
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = FieldlogClient::new(&base).unwrap();
            let draft = EntryDraft {
                observed_at: None,
                title: "Title".into(),
                note: None,
                location: None,
                tags: Vec::new(),
            };
            client
                .update_entry_with_media(
                    &id.to_string(),
                    draft,
                    EntryPhotoEdit::Keep,
                    EntryAudioEdit::Replace { clip: clip.clone() },
                    Some(1),
                )
                .await
                .unwrap();
            let audio: Vec<_> = parts
                .lock()
                .unwrap()
                .iter()
                .filter(|(name, _)| name == "audio")
                .map(|(_, len)| *len)
                .collect();
            assert_eq!(audio, [clip.len()]);
        }

        #[tokio::test]
        async fn deleting_a_missing_note_fails() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let router = Router::new().fallback(|| async {
                (
                    StatusCode::NOT_FOUND,
                    [(CONTENT_TYPE, "application/json")],
                    r#"{"error":"entry not found"}"#,
                )
            });
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = FieldlogClient::new(&base).unwrap();
            assert!(matches!(
                client.delete_entry(&Uuid::now_v7().to_string()).await,
                Err(FieldlogError::Server { status: 404, .. })
            ));
        }

        #[tokio::test]
        async fn an_expired_change_token_starts_over_but_a_first_listing_does_not_retry() {
            let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let router = Router::new().fallback({
                let calls = Arc::clone(&calls);
                move || async move {
                    if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        (StatusCode::GONE, axum::Json(json!({"error": "change token expired"})))
                    } else {
                        (
                            StatusCode::OK,
                            axum::Json(json!({"entries": [], "deleted_ids": [], "next_since": "1:1"})),
                        )
                    }
                }
            });
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = FieldlogClient::new(&base).unwrap();
            assert!(matches!(
                client.list_entries().await,
                Err(FieldlogError::Server { status: 410, .. })
            ));
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        }

        #[tokio::test]
        async fn listings_hold_at_most_500_notes_and_128_byte_change_tokens() {
            let entries = |from: u128, count: u128| {
                (from..from + count)
                    .map(|id| {
                        serde_json::from_slice::<Value>(&entry_json(Uuid::from_u128(id), 1, false, false)).unwrap()
                    })
                    .collect::<Vec<_>>()
            };
            let pages = Arc::new(std::sync::Mutex::new(vec![
                json!({"entries": entries(1, 500), "deleted_ids": [], "next_since": "a".repeat(128)}),
                json!({"entries": entries(501, 1), "deleted_ids": [], "next_since": "2:2"}),
            ]));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let router = Router::new().fallback({
                let pages = Arc::clone(&pages);
                move || async move { axum::Json(pages.lock().unwrap().remove(0)) }
            });
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let client = FieldlogClient::new(&base).unwrap();
            assert_eq!(client.list_entries().await.unwrap().len(), 500);
            assert!(matches!(
                client.list_entries().await,
                Err(FieldlogError::Network { .. })
            ));

            let long_token = json!({"entries": [], "deleted_ids": [], "next_since": "a".repeat(129)});
            let client = serve("application/json", serde_json::to_vec(&long_token).unwrap()).await;
            assert!(matches!(
                client.list_entries().await,
                Err(FieldlogError::Network { .. })
            ));
        }

        /// Start a loopback backend that answers every request with the same successful response.
        async fn serve(content_type: &'static str, body: Vec<u8>) -> Arc<FieldlogClient> {
            serve_router(Router::new().fallback(move || async move { ([(CONTENT_TYPE, content_type)], body) })).await
        }

        /// The error of a listing that a server answers with a 502, `body`, and `request_id` as its `x-request-id`.
        async fn failed_listing(body: &'static str, request_id: Option<&'static [u8]>) -> ErrorReport {
            let response = move || async move {
                let mut response = (StatusCode::BAD_GATEWAY, body).into_response();
                if let Some(id) = request_id {
                    let id = axum::http::HeaderValue::from_bytes(id).unwrap();
                    response.headers_mut().insert("x-request-id", id);
                }
                response
            };
            let client = serve_router(Router::new().fallback(response)).await;
            error_report(client.list_entries().await.unwrap_err())
        }

        #[tokio::test]
        async fn failed_requests_report_the_status_and_the_request_id() {
            const ID: &str = "0f6c1a52-3b1c-4c56-9c7e-0a4d5d2f8b11";
            let report = failed_listing(r#"{"error":"database error"}"#, Some(ID.as_bytes())).await;
            assert_eq!(
                report,
                ErrorReport {
                    code: "SERVER_ERROR".into(),
                    status: Some(502),
                    detail: "server error 502: database error".into(),
                    request_id: Some(ID.into()),
                }
            );

            // A proxy answers with its own page, and may not pass the ID on.
            let proxy = failed_listing("<h1>upstream down</h1>", Some(ID.as_bytes())).await;
            assert_eq!(proxy.detail, "server error 502: Bad Gateway");
            assert_eq!(proxy.request_id.as_deref(), Some(ID));
            let unknown = failed_listing("<h1>upstream down</h1>", None).await;
            assert_eq!((unknown.status, unknown.request_id), (Some(502), None));
        }

        #[tokio::test]
        async fn unusable_request_ids_are_dropped() {
            for id in [&b""[..], &[b'a'; 65], b"two words", b"<script>", b"id\xff"] {
                let report = failed_listing("{}", Some(id)).await;
                assert_eq!(report.request_id, None, "{id:?}");
                assert_eq!(report.status, Some(502));
            }
            let longest = failed_listing("{}", Some(&[b'a'; 64])).await;
            assert_eq!(longest.request_id, Some("a".repeat(64)));
        }

        /// A client for a local server that answers with `router`.
        async fn serve_router(router: Router) -> Arc<FieldlogClient> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            FieldlogClient::new(&base_url).unwrap()
        }

        fn entry_json(id: Uuid, revision: u64, has_photo: bool, located: bool) -> Vec<u8> {
            let mut entry = json!({
                "id": id,
                "revision": revision,
                "title": "Title",
                "note": null,
                "created_at": "2026-01-01T00:00:00Z",
                "observed_at": "2025-12-31T18:30:00Z",
                "photos": if has_photo { serde_json::json!([{"id": "0190c0de-0000-7000-8000-000000000001", "byte_size": 12}]) } else { serde_json::json!([]) },
            });
            if located {
                entry["location"] = json!({"latitude": 1.0, "longitude": 2.0});
            }
            serde_json::to_vec::<Value>(&entry).unwrap()
        }

        /// An entry response with a two-second audio clip added.
        fn with_audio(entry: &[u8]) -> Vec<u8> {
            let mut entry: Value = serde_json::from_slice(entry).unwrap();
            entry["audio"] =
                json!({"id": "0190c0de-0000-7000-8000-0000000000a1", "byte_size": 12, "duration_ms": 2_043});
            serde_json::to_vec(&entry).unwrap()
        }
    }

    #[test]
    fn shared_photo_names_keep_the_title_without_path_characters() {
        assert_eq!(shared_photo_name("Heron at the lake"), "Heron at the lake.jpg");
        assert_eq!(shared_photo_name("../Kääpä/2"), "Kääpä2.jpg");
        assert_eq!(shared_photo_name("  /\\.. \n"), "note.jpg");
        assert_eq!(shared_photo_name(&"a".repeat(80)), format!("{}.jpg", "a".repeat(60)));
    }
}
