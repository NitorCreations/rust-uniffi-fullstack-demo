//! Fuzzes strict `Cookie` header lookup.
//!
//! A returned value is never empty and always appears in a header next to the requested name.
#![no_main]

use axum::http::{HeaderMap, HeaderValue, header};
use fieldlog_web_common::single_cookie;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: (Vec<Vec<u8>>, String)| {
    let (raw_headers, name) = input;
    let mut headers = HeaderMap::new();
    for raw in &raw_headers {
        if let Ok(value) = HeaderValue::from_bytes(raw) {
            headers.append(header::COOKIE, value);
        }
    }
    if let Some(value) = single_cookie(&headers, &name) {
        assert_ne!(value, "");
        assert!(headers.get_all(header::COOKIE).iter().any(|header_value| {
            header_value
                .to_str()
                .is_ok_and(|text| text.contains(&name) && text.contains(value))
        }));
    }
});
