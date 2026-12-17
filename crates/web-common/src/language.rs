//! English and Finnish language negotiation for Fieldlog web services.

use axum::http::{HeaderMap, header};

use crate::cookies::cookie_pairs;

/// Cookie storing an explicit browser language preference (`en` or `fi`).
pub const LANGUAGE_COOKIE: &str = "fieldlog-lang";

/// Supported Fieldlog web display languages.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// English (default fallback).
    #[default]
    En,
    /// Finnish.
    Fi,
}

impl Language {
    /// Parse an explicit language tag (`en` or `fi`), ignoring case and surrounding whitespace.
    #[must_use]
    pub fn from_code(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("fi") {
            Some(Self::Fi)
        } else if trimmed.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else {
            None
        }
    }

    /// Resolve display language from the `fieldlog-lang` cookie first, then `Accept-Language`, defaulting to English.
    #[must_use]
    pub fn from_headers(headers: &HeaderMap) -> Self {
        if let Some(cookie) = language_cookie(headers) {
            return cookie;
        }
        Self::from_accept_language_headers(headers)
    }

    /// Resolve display language from `Accept-Language` headers only, defaulting to English.
    #[must_use]
    pub fn from_accept_language_headers(headers: &HeaderMap) -> Self {
        headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok())
            .map_or(Self::En, Self::from_accept_language)
    }

    /// Parse an HTTP `Accept-Language` header value with q-values and pick the highest-ranked supported language.
    #[must_use]
    pub fn from_accept_language(header_value: &str) -> Self {
        let mut best: Option<(u16, Self)> = None;
        for part in header_value.split(',') {
            let mut segments = part.split(';');
            let Some(raw_tag) = segments.next().map(str::trim) else {
                continue;
            };
            let primary = raw_tag.split('-').next().unwrap_or_default().trim();
            let Some(candidate) = Self::from_code(primary) else {
                continue;
            };
            let Some(weight) = parse_quality(segments) else {
                continue;
            };
            if weight == 0 {
                continue;
            }
            if best.is_none_or(|(current_weight, _)| weight > current_weight) {
                best = Some((weight, candidate));
            }
        }
        best.map_or(Self::En, |(_, lang)| lang)
    }

    /// BCP 47 language code for `<html lang="...">` and form payloads.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Fi => "fi",
        }
    }

    /// The opposite language offered by the EN/FI switcher.
    #[must_use]
    pub const fn alternate(self) -> Self {
        match self {
            Self::En => Self::Fi,
            Self::Fi => Self::En,
        }
    }

    /// Base path prefix for public marketing and legal pages (`""` for English, `"/fi"` for Finnish).
    #[must_use]
    pub const fn site_prefix(self) -> &'static str {
        match self {
            Self::En => "",
            Self::Fi => "/fi",
        }
    }

    /// Root path of the public marketing home page for this language.
    #[must_use]
    pub const fn site_home(self) -> &'static str {
        match self {
            Self::En => "/",
            Self::Fi => "/fi/",
        }
    }
}

fn language_cookie(headers: &HeaderMap) -> Option<Language> {
    cookie_pairs(headers)
        .find_map(|(name, value)| (name == LANGUAGE_COOKIE).then(|| Language::from_code(value)).flatten())
}

/// Parse optional `;q=...` quality parameters into a millesimal integer in `0..=1000`.
fn parse_quality<'a>(parameters: impl Iterator<Item = &'a str>) -> Option<u16> {
    let mut weight = 1000_u16;
    for parameter in parameters {
        let Some((name, raw_value)) = parameter.trim().split_once('=') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("q") {
            continue;
        }
        weight = parse_qvalue(raw_value.trim())?;
    }
    Some(weight)
}

/// Parse an RFC 9110 qvalue (`0`..=`1` with up to 3 decimal places, or none after the point) into `0..=1000`.
fn parse_qvalue(value: &str) -> Option<u16> {
    if value == "1" {
        return Some(1000);
    }
    if value == "0" {
        return Some(0);
    }
    if let Some(frac) = value.strip_prefix("1.") {
        if frac.len() <= 3 && frac.bytes().all(|byte| byte == b'0') {
            return Some(1000);
        }
        return None;
    }
    let frac = value.strip_prefix("0.")?;
    if frac.len() > 3 || !frac.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut scaled = 0_u16;
    let mut place = 100_u16;
    for byte in frac.bytes() {
        let digit = u16::from(byte.checked_sub(b'0')?);
        scaled = scaled.checked_add(digit.checked_mul(place)?)?;
        place /= 10;
    }
    Some(scaled)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn q_values_may_end_in_a_decimal_point() {
        assert_eq!(Language::from_accept_language("en;q=0.5,fi;q=1."), Language::Fi);
    }

    #[test]
    fn accept_language_respects_q_values_and_falls_back_to_english() {
        assert_eq!(Language::from_accept_language("fi-FI,fi;q=0.9,en;q=0.8"), Language::Fi);
        assert_eq!(Language::from_accept_language("sv-SE,fi;q=0.7,en;q=0.9"), Language::En);
        assert_eq!(Language::from_accept_language("sv-SE,fi;q=0.8,en;q=0.5"), Language::Fi);
        assert_eq!(Language::from_accept_language("fi;q=0,en;q=0.5"), Language::En);
        assert_eq!(Language::from_accept_language("de-DE,fr;q=0.8"), Language::En);
        assert_eq!(Language::from_accept_language("fi;q=invalid,en;q=0.5"), Language::En);
        assert_eq!(Language::from_accept_language("fi;q=1.000,en;q=0.9"), Language::Fi);
    }

    #[test]
    fn q_values_have_at_most_three_decimals_and_never_exceed_one() {
        let cases = [
            ("1", Some(1000)),
            ("0", Some(0)),
            ("1.0", Some(1000)),
            ("1.000", Some(1000)),
            ("1.", Some(1000)),
            ("1.0000", None),
            ("1.001", None),
            ("0.5", Some(500)),
            ("0.05", Some(50)),
            ("0.123", Some(123)),
            ("0.", Some(0)),
            (".5", None),
            ("0.1234", None),
            ("0.1x", None),
            ("2", None),
        ];
        for (value, expected) in cases {
            assert_eq!(parse_qvalue(value), expected, "{value}");
        }
    }

    #[test]
    fn the_first_of_equally_ranked_languages_wins() {
        assert_eq!(Language::from_accept_language("fi;q=0.5,en;q=0.5"), Language::Fi);
        assert_eq!(Language::from_accept_language("en,fi"), Language::En);
        assert_eq!(Language::from_accept_language("fi;q=0.001,en;q=0"), Language::Fi);
    }

    #[test]
    fn languages_link_to_their_own_marketing_pages() {
        assert_eq!([Language::En.site_prefix(), Language::Fi.site_prefix()], ["", "/fi"]);
        assert_eq!([Language::En.site_home(), Language::Fi.site_home()], ["/", "/fi/"]);
        assert_eq!(
            [
                Language::En.code(),
                Language::Fi.code(),
                Language::Fi.alternate().code()
            ],
            ["en", "fi", "en"]
        );
    }

    #[test]
    fn accept_language_headers_alone_ignore_the_cookie() {
        let mut headers = HeaderMap::new();
        assert_eq!(Language::from_accept_language_headers(&headers), Language::En);
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fi"));
        headers.insert(header::COOKIE, HeaderValue::from_static("fieldlog-lang=en"));
        assert_eq!(Language::from_accept_language_headers(&headers), Language::Fi);
    }

    #[test]
    fn cookie_overrides_accept_language_header() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fi-FI,fi;q=0.9"));
        headers.insert(header::COOKIE, HeaderValue::from_static("fieldlog-lang=en"));
        assert_eq!(Language::from_headers(&headers), Language::En);

        headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("en-US"));
        headers.insert(header::COOKIE, HeaderValue::from_static("other=1; fieldlog-lang=fi"));
        assert_eq!(Language::from_headers(&headers), Language::Fi);
    }
}
