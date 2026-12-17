//! Entry points for the fuzz targets in `fuzz/`, compiled only with the `fuzzing` feature.
//!
//! Each function wraps one parser or decoder that is otherwise private to the core,
//! so the targets can reach it without adding to the API exported to Swift and Kotlin.

use std::time::SystemTime;

use crate::types::LogEntry;
use crate::{auth, client, offline};

/// The code and state of an accepted sign-in callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackParts {
    /// The authorization code to exchange for tokens.
    pub code: String,
    /// The state that ties the callback to the sign-in that started it.
    pub state: String,
}

/// Parse a sign-in callback URL against the registered redirect, or `None` when the core refuses it.
#[must_use]
pub fn parse_sign_in_callback(callback: &str, expected_redirect: &str) -> Option<CallbackParts> {
    auth::callback_parts(callback, expected_redirect)
}

/// The expiry a token claims, read without verifying its signature.
#[must_use]
pub fn token_expiry(token: &str) -> Option<SystemTime> {
    auth::jwt_expiry(token)
}

/// The backend URL as the client stores it, or `None` for text the client refuses.
#[must_use]
pub fn normalized_backend_url(text: &str) -> Option<String> {
    client::parse_backend_url(text).ok().map(String::from)
}

/// Whether an offline journal that decodes from the bytes encodes and decodes back to the same journal.
/// Bytes that do not decode count as a round trip.
#[must_use]
pub fn journal_round_trips(bytes: &[u8]) -> bool {
    offline::journal_round_trips(bytes)
}

/// Whether an entry cache that decodes from the bytes encodes and decodes back to the same entries.
/// Bytes that do not decode count as a round trip.
#[must_use]
pub fn entry_cache_round_trips(bytes: &[u8]) -> bool {
    let Ok(entries) = serde_json::from_slice::<Vec<LogEntry>>(bytes) else {
        return true;
    };
    serde_json::to_vec(&entries)
        .ok()
        .and_then(|json| serde_json::from_slice::<Vec<LogEntry>>(&json).ok())
        .is_some_and(|decoded| decoded == entries)
}

/// Whether a change listing that decodes from the bytes encodes and decodes back to the same listing.
/// Bytes that do not decode count as a round trip.
#[must_use]
pub fn change_listing_round_trips(bytes: &[u8]) -> bool {
    let Ok(changes) = serde_json::from_slice::<api_types::EntryChanges>(bytes) else {
        return true;
    };
    serde_json::to_vec(&changes)
        .ok()
        .and_then(|json| serde_json::from_slice::<api_types::EntryChanges>(&json).ok())
        .is_some_and(|decoded| decoded == changes)
}
