//! Fuzzes byte range handling for private media downloads.
//!
//! A partial response must carry exactly the bytes its `Content-Range` names,
//! and every other response is either the whole body or an empty "not satisfiable" answer.
#![no_main]

use std::sync::LazyLock;

use axum::body::to_bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use fieldlog_web_common::download::private_media;
use libfuzzer_sys::fuzz_target;
use tokio::runtime::{Builder, Runtime};

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Builder::new_current_thread().build().expect("runtime builds"));

fuzz_target!(|input: (Vec<u8>, Vec<u8>)| {
    let (body, range) = input;
    let mut headers = HeaderMap::new();
    if let Ok(value) = HeaderValue::from_bytes(&range) {
        headers.insert(header::RANGE, value);
    }
    let response = private_media(body.clone(), "audio/mp4", &headers);
    let status = response.status();
    let content_range = response
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let sent = RUNTIME
        .block_on(to_bytes(response.into_body(), usize::MAX))
        .expect("an in-memory body reads");
    match status {
        StatusCode::OK => assert_eq!(sent, body),
        StatusCode::PARTIAL_CONTENT => {
            let described = content_range.expect("a partial response names its range");
            let (range, length) = described
                .strip_prefix("bytes ")
                .and_then(|rest| rest.split_once('/'))
                .expect("a content range has a range and a length");
            let (start, end) = range.split_once('-').expect("a range has two ends");
            let start: usize = start.parse().expect("the start is a number");
            let end: usize = end.parse().expect("the end is a number");
            assert_eq!(length.parse::<usize>().ok(), Some(body.len()));
            assert!(start <= end && end < body.len());
            assert_eq!(sent, body[start..=end]);
        }
        StatusCode::RANGE_NOT_SATISFIABLE => {
            assert!(sent.is_empty());
            assert_eq!(content_range, Some(format!("bytes */{}", body.len())));
        }
        other => panic!("unexpected status {other}"),
    }
});
