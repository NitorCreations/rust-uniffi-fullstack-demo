//! Fuzzes the backend's JPEG metadata stripper against its own marker check.
//!
//! Browser uploads are stripped and then validated like any other photo,
//! so stripped output must pass the marker check, and stripping it again must change nothing.
#![no_main]

use backend::fuzzing::{check_photo_markers, strip_photo_metadata};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(stripped) = strip_photo_metadata(data) {
        assert!(stripped.len() <= data.len());
        assert!(
            check_photo_markers(&stripped).is_ok(),
            "stripped output fails the marker check"
        );
        assert_eq!(strip_photo_metadata(&stripped).ok(), Some(stripped));
    }
});
