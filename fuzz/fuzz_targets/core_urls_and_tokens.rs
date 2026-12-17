//! Fuzzes backend URL validation and the unverified read of a token's expiry.
//!
//! An accepted backend URL is an HTTP(S) directory URL without credentials, query, or fragment,
//! and accepting it again changes nothing.
#![no_main]

use fieldlog_core::fuzzing::{normalized_backend_url, token_expiry};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let _ = token_expiry(text);
    if let Some(url) = normalized_backend_url(text) {
        let rest = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"))
            .expect("an accepted URL is HTTP or HTTPS");
        let authority = rest.split('/').next().unwrap_or_default();
        assert!(!authority.contains('@'), "an accepted URL carries credentials");
        assert!(url.ends_with('/'));
        assert!(!url.contains('?') && !url.contains('#'));
        assert_eq!(normalized_backend_url(&url), Some(url));
    }
});
