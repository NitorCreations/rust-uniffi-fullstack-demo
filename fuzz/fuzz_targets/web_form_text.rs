//! Fuzzes the text fields of the browser note forms and the language switch's return path.
//!
//! Tag text never yields a blank tag or one holding a comma,
//! and a return path is always a local absolute path that cannot leave the site.
#![no_main]

use fieldlog_web::fuzzing::safe_return_path;
use fieldlog_web::{parse_observed_time, parse_tag_text};
use jiff::tz::TimeZone;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (&str, &str)| {
    let (text, original) = input;
    if let Ok(None) = parse_observed_time(text, original, &TimeZone::UTC) {
        assert!(text.trim().is_empty() || text.trim() == original.trim());
    }
    for tag in parse_tag_text(text) {
        assert!(!tag.is_empty() && !tag.contains(',') && tag == tag.trim());
    }
    let path = safe_return_path(text);
    assert!(path.starts_with('/') && !path.starts_with("//"));
    assert!(!path.contains('\\') && !path.contains('?') && !path.contains('#'));
    assert!(path.split('/').all(|segment| segment != ".."));
    assert!(path.bytes().all(|byte| byte >= 0x20 && byte != 0x7f));
});
