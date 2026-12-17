//! Fuzzes full photo validation, including the JPEG decoder, which must reject bad input without panicking.
#![no_main]

use backend::fuzzing::{check_photo_markers, validate_photo};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if validate_photo(data).is_ok() {
        assert!(check_photo_markers(data).is_ok());
    }
});
