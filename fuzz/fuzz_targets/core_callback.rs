//! Fuzzes parsing of the sign-in callback URL that the system browser hands back to the app.
//!
//! An accepted callback must be the registered redirect itself, without a fragment.
#![no_main]

use fieldlog_core::fuzzing::parse_sign_in_callback;
use libfuzzer_sys::fuzz_target;

const REDIRECT: &str = "dev.fieldlog.ios:/oauth2redirect";

fuzz_target!(|callback: &str| {
    if parse_sign_in_callback(callback, REDIRECT).is_some() {
        // URL parsing drops tabs and line breaks anywhere, and control characters and spaces at the ends.
        let cleaned: String = callback
            .chars()
            .filter(|character| !matches!(character, '\t' | '\n' | '\r'))
            .collect();
        let cleaned = cleaned.trim_matches(|character: char| character <= ' ');
        assert!(cleaned.to_ascii_lowercase().starts_with(REDIRECT));
        assert!(!cleaned.contains('#'));
    }
});
