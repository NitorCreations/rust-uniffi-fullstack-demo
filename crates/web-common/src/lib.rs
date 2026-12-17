//! Shared HTTP language negotiation, cookie helpers, file downloads, and static assets for Fieldlog web services.

use axum::http::{HeaderMap, header};

pub mod assets;
pub mod cookies;
pub mod download;
#[cfg(feature = "reqwest")]
pub mod http;
pub mod language;
#[cfg(feature = "tokens")]
pub mod tokens;

pub use assets::{ICON_ASSET, StaticAsset, THEME_ASSET};
pub use cookies::{cookie_pairs, has_cookie, language_cookie_header, session_cookie_header, single_cookie};
#[cfg(feature = "reqwest")]
pub use http::{BoundedBodyError, read_bounded_bytes};
pub use language::{LANGUAGE_COOKIE, Language};
#[cfg(feature = "tokens")]
pub use tokens::random_token;

/// Content security policy of the notebook pages, which load only their own scripts, styles, and images.
pub const NOTEBOOK_CONTENT_SECURITY_POLICY: &str = "default-src 'self'; img-src 'self' blob:; base-uri 'none'; frame-ancestors 'none'; form-action 'self'; object-src 'none'";

/// Return `true` if the request `Origin` header exactly matches `expected_origin`.
#[must_use]
pub fn matches_origin_header(headers: &HeaderMap, expected_origin: &str) -> bool {
    headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|origin| origin == expected_origin)
}

/// Return `true` if htmx sent the request, which then expects a page fragment and not a full page.
#[must_use]
pub fn is_htmx_request(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some_and(|value| value == "true")
}

/// Return `true` for a list refresh that a page starts on a timer, marked with the `Fieldlog-Poll` header.
///
/// No person is behind such a request, so it does not count as activity and cannot lead to a sign-in page.
#[must_use]
pub fn is_list_poll(headers: &HeaderMap) -> bool {
    headers.get("fieldlog-poll").is_some_and(|value| value == "1")
}

/// Return `true` if `If-None-Match` lists `etag` or is `*`, using the weak comparison HTTP specifies for it.
///
/// A missing or malformed header holds nothing, so the caller sends the full response.
#[must_use]
pub fn if_none_match_holds(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|candidate| {
                let token = candidate.trim();
                token == "*" || token == etag || token.strip_prefix("W/") == Some(etag)
            })
        })
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue, header};

    use super::{if_none_match_holds, is_htmx_request, is_list_poll, matches_origin_header};

    #[test]
    fn matches_origin_header_checks_exact_origin() {
        let mut headers = HeaderMap::new();
        assert!(!matches_origin_header(&headers, "https://app.example.test"));

        headers.insert(header::ORIGIN, HeaderValue::from_static("https://app.example.test"));
        assert!(matches_origin_header(&headers, "https://app.example.test"));
        assert!(!matches_origin_header(&headers, "https://other.example.test"));
    }

    #[test]
    fn only_the_htmx_marker_makes_a_fragment_request() {
        let mut headers = HeaderMap::new();
        assert!(!is_htmx_request(&headers));
        headers.insert("hx-request", HeaderValue::from_static("false"));
        assert!(!is_htmx_request(&headers));
        headers.insert("hx-request", HeaderValue::from_static("true"));
        assert!(is_htmx_request(&headers));
    }

    #[test]
    fn list_polls_carry_the_marker_header() {
        let mut headers = HeaderMap::new();
        assert!(!is_list_poll(&headers));
        headers.insert("fieldlog-poll", HeaderValue::from_static("0"));
        assert!(!is_list_poll(&headers));
        headers.insert("fieldlog-poll", HeaderValue::from_static("1"));
        assert!(is_list_poll(&headers));
    }

    #[test]
    fn if_none_match_compares_weakly_and_ignores_malformed_values() {
        let etag = "\"7\"";
        let mut headers = HeaderMap::new();
        assert!(!if_none_match_holds(&headers, etag));
        for held in ["\"7\"", "W/\"7\"", "*", "\"6\" , W/\"7\"", " \"7\" "] {
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static(held));
            assert!(if_none_match_holds(&headers, etag), "{held}");
        }
        for other in ["\"6\"", "7", "\"77\"", "W/\"6\"", ""] {
            headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static(other));
            assert!(!if_none_match_holds(&headers, etag), "{other}");
        }
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_bytes(b"\"7\"\xff").unwrap());
        assert!(!if_none_match_holds(&headers, etag));
    }
}
