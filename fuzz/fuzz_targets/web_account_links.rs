//! Fuzzes the account link markers of the marketing pages.
//!
//! Text without a marker passes through unchanged,
//! and with sign-in unavailable the page never gains an account link.
#![no_main]

use fieldlog_web::fuzzing::resolve_account_links;
use libfuzzer_sys::fuzz_target;

const MARKER_PREFIX: &str = "<!-- fieldlog:account-";
const CLOSING_MARKER_PREFIX: &str = "<!-- /fieldlog:account-";

fuzz_target!(|input: (&str, bool)| {
    let (html, enabled) = input;
    let resolved = resolve_account_links(html, enabled);
    if !html.contains(MARKER_PREFIX) && !html.contains(CLOSING_MARKER_PREFIX) {
        assert_eq!(resolved, html);
    }
    if !enabled {
        assert!(resolved.matches("href=\"/account").count() <= html.matches("href=\"/account").count());
    }
});
