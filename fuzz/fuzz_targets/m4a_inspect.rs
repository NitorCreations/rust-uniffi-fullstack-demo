//! Fuzzes the MPEG-4 audio clip check that the mobile core and the backend share.
//!
//! An accepted clip must respect the size and duration limits the rest of the system relies on.
#![no_main]

use api_types::inspect_m4a;
use api_types::{AUDIO_MAX_BYTES, AUDIO_MAX_DURATION_MS};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(info) = inspect_m4a(data) {
        assert!(!data.is_empty() && data.len() <= AUDIO_MAX_BYTES);
        assert!((1..=AUDIO_MAX_DURATION_MS).contains(&info.duration_ms));
    }
});
