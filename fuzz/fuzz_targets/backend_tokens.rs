//! Fuzzes the small text tokens the backend parses from requests and storage:
//! change tokens, page cursors, object keys, and `If-Match` revisions.
//!
//! An accepted object key must be exactly its canonical form, because it names a file or a bucket object.
#![no_main]

use axum::http::HeaderValue;
use backend::fuzzing::{canonical_object_key, if_match_revision, is_change_token, is_page_cursor};
use libfuzzer_sys::fuzz_target;
use uuid::Uuid;

fuzz_target!(|text: &str| {
    let _ = is_change_token(text);
    let _ = is_page_cursor(text, Uuid::nil());
    if let Some(canonical) = canonical_object_key(text) {
        assert_eq!(canonical, text);
        assert_eq!(text.matches('/').count(), 1);
        assert!(!text.contains(".."));
    }
    if let Ok(value) = HeaderValue::from_str(text)
        && let Ok(Some(revision)) = if_match_revision(&value)
    {
        assert!(revision > 0);
        assert_eq!(text.trim(), format!("\"{revision}\""));
    }
});
