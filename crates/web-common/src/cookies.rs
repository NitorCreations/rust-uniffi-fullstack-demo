//! Strict HTTP `Cookie` header parsing and `Set-Cookie` formatting helpers.

use axum::http::{HeaderMap, HeaderValue, header};

use crate::language::{LANGUAGE_COOKIE, Language};

const LANGUAGE_MAX_AGE_SECONDS: u64 = 31_536_000;

/// Iterate all `(name, value)` pairs across valid UTF-8 `Cookie` headers.
pub fn cookie_pairs(headers: &HeaderMap) -> impl Iterator<Item = (&str, &str)> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|raw| raw.split(';'))
        .filter_map(|item| item.trim().split_once('='))
        .map(|(name, value)| (name.trim(), value.trim()))
}

/// Return the unique non-empty value for `name` across all `Cookie` headers.
///
/// Returns `None` if any `Cookie` header is not valid UTF-8, if `name` is missing or empty,
/// or if `name` appears more than once.
#[must_use]
pub fn single_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut matched: Option<&'a str> = None;
    for header_value in headers.get_all(header::COOKIE) {
        let Ok(raw) = header_value.to_str() else {
            return None;
        };
        for pair in raw.split(';') {
            let Some((key, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if key.trim() == name {
                if matched.is_some() {
                    return None;
                }
                matched = Some(value.trim());
            }
        }
    }
    matched.filter(|value| !value.is_empty())
}

/// Return `true` if any `Cookie` header contains `name=expected`.
#[must_use]
pub fn has_cookie(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    cookie_pairs(headers).any(|(key, value)| key == name && value == expected)
}

/// Build a `Set-Cookie` header value with `HttpOnly`, `SameSite=Lax`, optional `Secure`, `Path`, and `Max-Age`.
#[must_use]
pub fn session_cookie_header(
    name: &str,
    value: &str,
    path: &str,
    max_age_seconds: u64,
    secure: bool,
) -> Option<HeaderValue> {
    let cookie = if secure {
        format!("{name}={value}; Path={path}; Max-Age={max_age_seconds}; HttpOnly; Secure; SameSite=Lax")
    } else {
        format!("{name}={value}; Path={path}; Max-Age={max_age_seconds}; HttpOnly; SameSite=Lax")
    };
    HeaderValue::from_str(&cookie).ok()
}

/// Build the `Set-Cookie` header value persisting the chosen UI language for one year.
#[must_use]
pub fn language_cookie_header(lang: Language, secure: bool) -> Option<HeaderValue> {
    session_cookie_header(LANGUAGE_COOKIE, lang.code(), "/", LANGUAGE_MAX_AGE_SECONDS, secure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_cookie_rejects_duplicates_and_empty_values() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_static("a=1; b=hello"));
        assert_eq!(single_cookie(&headers, "b"), Some("hello"));
        assert_eq!(single_cookie(&headers, "missing"), None);

        let mut dup = HeaderMap::new();
        dup.insert(header::COOKIE, HeaderValue::from_static("a=1; a=2"));
        assert_eq!(single_cookie(&dup, "a"), None);

        let mut empty = HeaderMap::new();
        empty.insert(header::COOKIE, HeaderValue::from_static("a="));
        assert_eq!(single_cookie(&empty, "a"), None);
    }

    #[test]
    fn has_cookie_matches_exact_name_and_value() {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_static("other=abc; flag=1"));
        assert!(has_cookie(&headers, "flag", "1"));
        assert!(!has_cookie(&headers, "flag", "0"));
    }

    #[test]
    fn language_cookie_header_sets_secure_flag_when_requested() {
        let secure = language_cookie_header(Language::Fi, true).unwrap();
        let secure_str = secure.to_str().unwrap();
        assert!(secure_str.starts_with("fieldlog-lang=fi;"));
        assert!(secure_str.contains("; Secure;"));

        let insecure = language_cookie_header(Language::En, false).unwrap();
        let insecure_str = insecure.to_str().unwrap();
        assert!(insecure_str.starts_with("fieldlog-lang=en;"));
        assert!(!insecure_str.contains("Secure"));
    }
}
