//! File download and private media responses.

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// The byte range a request asked for, resolved against the body length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ByteRange {
    /// First byte, inclusive.
    start: usize,
    /// Last byte, inclusive.
    end: usize,
}

/// How a request's `Range` header applies to a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeRequest {
    /// No usable single range, so the whole body is sent.
    Whole,
    /// One satisfiable range.
    Part(ByteRange),
    /// A well-formed range that starts past the end of the body.
    Unsatisfiable,
}

/// Serve generated text as a private file download.
///
/// The response asks the browser to save the body as `file_name`, which must be plain ASCII without quotes,
/// and forbids caching, because a download holds the account's notes.
#[must_use]
pub fn attachment(body: String, media_type: &'static str, file_name: &str) -> Response {
    let disposition = HeaderValue::try_from(format!("attachment; filename=\"{file_name}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(media_type)),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        body,
    )
        .into_response()
}

/// Serve private media bytes, such as an audio clip, honoring a single byte range.
///
/// Browsers fetch `<audio>` and `<video>` sources in ranges, and Safari plays nothing without range support.
/// The response answers one `bytes=` range of `request_headers` with `206 Partial Content`
/// and a range past the end with `416 Range Not Satisfiable`.
/// It sends the whole body for no range, multiple ranges, or a malformed header, as RFC 9110 allows.
/// The response is never cached, because the media belongs to an account.
#[must_use]
pub fn private_media(bytes: Vec<u8>, media_type: &'static str, request_headers: &HeaderMap) -> Response {
    let length = bytes.len();
    let range = request_headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map_or(RangeRequest::Whole, |value| parse_range(value, length));
    let common = [
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        (header::ACCEPT_RANGES, HeaderValue::from_static("bytes")),
    ];
    match range {
        RangeRequest::Whole => (
            common,
            [(header::CONTENT_TYPE, HeaderValue::from_static(media_type))],
            bytes,
        )
            .into_response(),
        RangeRequest::Part(ByteRange { start, end }) => {
            let content_range = HeaderValue::try_from(format!("bytes {start}-{end}/{length}"))
                .unwrap_or_else(|_| HeaderValue::from_static("bytes */0"));
            let part = bytes.get(start..=end).unwrap_or_default().to_vec();
            (
                StatusCode::PARTIAL_CONTENT,
                common,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(media_type)),
                    (header::CONTENT_RANGE, content_range),
                ],
                part,
            )
                .into_response()
        }
        RangeRequest::Unsatisfiable => {
            let content_range = HeaderValue::try_from(format!("bytes */{length}"))
                .unwrap_or_else(|_| HeaderValue::from_static("bytes */0"));
            (
                StatusCode::RANGE_NOT_SATISFIABLE,
                common,
                [(header::CONTENT_RANGE, content_range)],
            )
                .into_response()
        }
    }
}

/// Resolve a `Range` header value against a body of `length` bytes.
fn parse_range(value: &str, length: usize) -> RangeRequest {
    let Some(spec) = value.trim().strip_prefix("bytes=") else {
        return RangeRequest::Whole;
    };
    if spec.contains(',') {
        return RangeRequest::Whole;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return RangeRequest::Whole;
    };
    let Some(final_byte) = length.checked_sub(1) else {
        // Every range of an empty body is unsatisfiable, but a suffix of nothing is the whole empty body.
        return if first.is_empty() {
            RangeRequest::Whole
        } else {
            RangeRequest::Unsatisfiable
        };
    };
    let parse = |digits: &str| -> Option<usize> {
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        // A position past `usize::MAX` is still past the end of any body.
        Some(digits.parse().unwrap_or(usize::MAX))
    };
    if first.is_empty() {
        // A suffix range names the last bytes of the body.
        return match parse(last) {
            Some(0) | None => RangeRequest::Whole,
            Some(suffix) => RangeRequest::Part(ByteRange {
                start: length.saturating_sub(suffix),
                end: final_byte,
            }),
        };
    }
    let Some(start) = parse(first) else {
        return RangeRequest::Whole;
    };
    let end = if last.is_empty() {
        final_byte
    } else {
        match parse(last) {
            Some(end) if end >= start => end.min(final_byte),
            _ => return RangeRequest::Whole,
        }
    };
    if start > final_byte {
        RangeRequest::Unsatisfiable
    } else {
        RangeRequest::Part(ByteRange { start, end })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranged(range: Option<&str>) -> Response {
        let mut headers = HeaderMap::new();
        if let Some(range) = range {
            headers.insert(header::RANGE, HeaderValue::from_str(range).unwrap());
        }
        private_media(b"0123456789".to_vec(), "audio/mp4", &headers)
    }

    async fn body(response: Response) -> Vec<u8> {
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn media_without_a_range_is_whole_private_and_advertises_ranges() {
        let response = ranged(None);
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers[header::CONTENT_TYPE], "audio/mp4");
        assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body(response).await, b"0123456789");
    }

    #[tokio::test]
    async fn media_answers_one_range_with_partial_content() {
        for (range, expected, content_range) in [
            ("bytes=0-1", &b"01"[..], "bytes 0-1/10"),
            ("bytes=8-", b"89", "bytes 8-9/10"),
            ("bytes=9-", b"9", "bytes 9-9/10"),
            ("bytes=-3", b"789", "bytes 7-9/10"),
            ("bytes=5-100", b"56789", "bytes 5-9/10"),
            ("bytes=-100", b"0123456789", "bytes 0-9/10"),
        ] {
            let response = ranged(Some(range));
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT, "{range}");
            assert_eq!(response.headers()[header::CONTENT_RANGE], content_range, "{range}");
            assert_eq!(body(response).await, expected, "{range}");
        }
    }

    #[tokio::test]
    async fn media_refuses_ranges_past_the_end_and_ignores_unusable_ones() {
        let response = ranged(Some("bytes=10-"));
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */10");
        for unusable in [
            "bytes=0-1,4-5",
            "items=0-1",
            "bytes=4-2",
            "bytes=x-",
            "bytes=-0",
            "bytes=-",
        ] {
            let response = ranged(Some(unusable));
            assert_eq!(response.status(), StatusCode::OK, "{unusable}");
            assert_eq!(body(response).await, b"0123456789", "{unusable}");
        }
    }

    #[test]
    fn attachments_name_the_file_and_are_not_cached() {
        let response = attachment("a,b\r\n".to_owned(), "text/csv; charset=utf-8", "notes.csv");
        let headers = response.headers();
        assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
        assert_eq!(
            headers[header::CONTENT_DISPOSITION],
            "attachment; filename=\"notes.csv\""
        );
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}
