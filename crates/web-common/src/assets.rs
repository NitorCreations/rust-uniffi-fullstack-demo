//! Embedded static assets with compile-time FNV-1a `ETag` hashing, `304 Not Modified` handling,
//! and content-hashed URLs that browsers may keep without asking again.

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

const STATIC_ASSET_CACHE: &str = "public, no-cache";
/// Sent for a URL that names the asset's content hash.
/// A changed asset has a different URL, so the old one never goes stale.
const VERSIONED_ASSET_CACHE: &str = "public, max-age=31536000, immutable";
/// The query parameter that carries an asset's content hash.
const VERSION_PARAMETER: &str = "v";

/// Shared Fieldlog design tokens and theme stylesheet.
pub const THEME_ASSET: StaticAsset = StaticAsset::new(
    "text/css; charset=utf-8",
    include_str!("../../../web/site/assets/theme.css"),
);

/// Shared Fieldlog SVG brand icon.
pub const ICON_ASSET: StaticAsset = StaticAsset::new(
    "image/svg+xml",
    include_str!("../../../web/site/assets/fieldlog-icon.svg"),
);

/// An embedded static text asset with a precomputed 64-bit FNV-1a `ETag` digest.
#[derive(Clone, Copy, Debug)]
pub struct StaticAsset {
    content_type: &'static str,
    body: &'static str,
    etag_hash: u64,
}

impl StaticAsset {
    /// Construct a static asset and compute its `ETag` hash at compile time.
    #[must_use]
    pub const fn new(content_type: &'static str, body: &'static str) -> Self {
        Self {
            content_type,
            body,
            etag_hash: fnv1a_64(body.as_bytes()),
        }
    }

    /// Return the asset's `Content-Type` header value.
    #[must_use]
    pub const fn content_type(self) -> &'static str {
        self.content_type
    }

    /// Return the asset's raw text body.
    #[must_use]
    pub const fn body(self) -> &'static str {
        self.body
    }

    /// Format the strong `ETag` header value for this asset.
    #[must_use]
    pub fn etag(self) -> String {
        format!("\"{:016x}\"", self.etag_hash)
    }

    /// Return `path` with this asset's content hash as its query, for pages to link to.
    ///
    /// [`StaticAsset::response`] lets browsers keep the answer to such a URL without checking it again.
    #[must_use]
    pub fn versioned_url(self, path: &str) -> String {
        format!("{path}?{VERSION_PARAMETER}={:016x}", self.etag_hash)
    }

    /// Build a `200 OK` or `304 Not Modified` response for this asset using `If-None-Match`.
    ///
    /// `query` is the request's raw query string.
    /// When it names this asset's content hash, as [`StaticAsset::versioned_url`] does,
    /// the response may be cached for a year. Any other request is revalidated on every use.
    #[must_use]
    pub fn response(self, headers: &HeaderMap, query: Option<&str>) -> Response {
        let etag = self.etag();
        let cache = if self.is_versioned(query) {
            VERSIONED_ASSET_CACHE
        } else {
            STATIC_ASSET_CACHE
        };
        static_asset_with_etag(headers, self.content_type, self.body, &etag, cache)
    }

    /// Whether the query's version parameter is this asset's content hash.
    fn is_versioned(self, query: Option<&str>) -> bool {
        let hash = format!("{:016x}", self.etag_hash);
        query.is_some_and(|query| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .any(|(name, value)| name == VERSION_PARAMETER && value == hash)
        })
    }
}

const fn fnv1a_64(mut bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    while let Some((&byte, rest)) = bytes.split_first() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(PRIME);
        bytes = rest;
    }
    hash
}

fn static_asset_with_etag(
    headers: &HeaderMap,
    content_type: &'static str,
    body: &'static str,
    etag: &str,
    cache: &'static str,
) -> Response {
    let mut out = HeaderMap::new();
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if let Ok(value) = HeaderValue::from_str(etag) {
        out.insert(header::ETAG, value);
    }
    if crate::if_none_match_holds(headers, etag) {
        return (StatusCode::NOT_MODIFIED, out).into_response();
    }
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    (StatusCode::OK, out, body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_asset_returns_etag_and_handles_if_none_match() {
        let asset = StaticAsset::new("text/css; charset=utf-8", "body {}");
        let first = asset.response(&HeaderMap::new(), None);
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers()[header::CACHE_CONTROL], STATIC_ASSET_CACHE);
        let etag = first.headers()[header::ETAG].to_str().unwrap().to_owned();
        assert_eq!(etag, asset.etag());

        let mut conditional = HeaderMap::new();
        conditional.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag).unwrap());
        let second = asset.response(&conditional, None);
        assert_eq!(second.status(), StatusCode::NOT_MODIFIED);

        let mut weak = HeaderMap::new();
        weak.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&format!("W/{etag}")).unwrap(),
        );
        assert_eq!(asset.response(&weak, None).status(), StatusCode::NOT_MODIFIED);
    }

    #[test]
    fn etags_are_the_fnv1a_64_hash_of_the_body() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(StaticAsset::new("text/plain", "a").etag(), "\"af63dc4c8601ec8c\"");
    }

    #[tokio::test]
    async fn assets_are_served_with_their_type_and_body() {
        let asset = StaticAsset::new("text/css; charset=utf-8", "body {}");
        assert_eq!(asset.content_type(), "text/css; charset=utf-8");
        assert_eq!(asset.body(), "body {}");
        let response = asset.response(&HeaderMap::new(), None);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/css; charset=utf-8");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&body[..], b"body {}");
    }

    #[test]
    fn only_a_url_naming_the_content_hash_is_cached_for_good() {
        let asset = StaticAsset::new("text/css; charset=utf-8", "body {}");
        let url = asset.versioned_url("/static/app.css");
        let (path, query) = url.split_once('?').unwrap();
        assert_eq!(path, "/static/app.css");
        let cache = |query: Option<&str>| {
            asset.response(&HeaderMap::new(), query).headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(cache(Some(query)), VERSIONED_ASSET_CACHE);
        assert_eq!(cache(Some(&format!("theme=dark&{query}"))), VERSIONED_ASSET_CACHE);
        for stale in [None, Some(""), Some("v=2"), Some("v="), Some("v")] {
            assert_eq!(cache(stale), STATIC_ASSET_CACHE, "{stale:?}");
        }
        let other = StaticAsset::new("text/css; charset=utf-8", "body { color: red }");
        let other_url = other.versioned_url("/static/app.css");
        assert_ne!(other_url, url);
        assert_eq!(
            cache(other_url.split_once('?').map(|(_, query)| query)),
            STATIC_ASSET_CACHE
        );
    }
}
