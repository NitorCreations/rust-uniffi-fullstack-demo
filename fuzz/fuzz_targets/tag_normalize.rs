//! Fuzzes tag normalization.
//!
//! Stored tags are normalized once and then compared exactly, so normalizing must be idempotent,
//! and an accepted list must respect the per-entry limits.
#![no_main]

use api_types::{MAX_TAGS_PER_ENTRY, TAG_MAX_CHARS, normalize_tag, normalize_tags};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|tags: Vec<String>| {
    let Ok(normalized) = normalize_tags(&tags) else {
        return;
    };
    assert!(normalized.len() <= MAX_TAGS_PER_ENTRY);
    for tag in &normalized {
        assert!((1..=TAG_MAX_CHARS).contains(&tag.chars().count()));
        assert_eq!(normalize_tag(tag).as_ref(), Ok(tag));
    }
    assert_eq!(normalize_tags(&normalized).as_ref(), Ok(&normalized));
});
