//! Fuzzes the viewer time zone cookie, which must resolve to a zone or fall back to UTC for any header.
#![no_main]

use axum::http::{HeaderMap, HeaderValue, header};
use fieldlog_web::viewer_time_zone;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|raw: &[u8]| {
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_bytes(raw) {
        headers.insert(header::COOKIE, value);
    }
    let _ = viewer_time_zone(&headers);
});
