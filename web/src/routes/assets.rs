//! Static asset routers and shared security headers for `fieldlog-web`.

use axum::Router;
use axum::extract::{RawQuery, Request};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use fieldlog_web_common::{ICON_ASSET, NOTEBOOK_CONTENT_SECURITY_POLICY, StaticAsset, THEME_ASSET};

pub(super) const MARKETING_ASSETS: [(&str, StaticAsset); 5] = [
    ("/assets/theme.css", THEME_ASSET),
    (
        "/assets/theme.js",
        StaticAsset::new(
            "text/javascript; charset=utf-8",
            include_str!("../../site/assets/theme.js"),
        ),
    ),
    (
        "/assets/site.css",
        StaticAsset::new("text/css; charset=utf-8", include_str!("../../site/assets/site.css")),
    ),
    ("/assets/fieldlog-icon.svg", ICON_ASSET),
    (
        "/assets/pine-ridge.svg",
        StaticAsset::new("image/svg+xml", include_str!("../../site/assets/pine-ridge.svg")),
    ),
];

const NOTEBOOK_ASSETS: [(&str, StaticAsset); 6] = [
    // Installs the notebook as an app, with a New note shortcut to the editor.
    (
        "/static/manifest.webmanifest",
        StaticAsset::new(
            "application/manifest+json",
            include_str!("../../static/manifest.webmanifest"),
        ),
    ),
    (
        "/static/app.css",
        StaticAsset::new("text/css; charset=utf-8", include_str!("../../static/app.css")),
    ),
    (
        "/static/htmx.min.js",
        StaticAsset::new(
            "text/javascript; charset=utf-8",
            include_str!("../../static/htmx.min.js"),
        ),
    ),
    (
        "/static/leaflet.css",
        StaticAsset::new("text/css; charset=utf-8", include_str!("../../static/leaflet.css")),
    ),
    (
        "/static/leaflet.js",
        StaticAsset::new(
            "text/javascript; charset=utf-8",
            include_str!("../../static/leaflet.js"),
        ),
    ),
    (
        "/static/notes.js",
        StaticAsset::new("text/javascript; charset=utf-8", include_str!("../../static/notes.js")),
    ),
];

/// Serve the notebook's local static assets.
pub fn notebook_assets() -> Router {
    NOTEBOOK_ASSETS
        .into_iter()
        .fold(Router::new(), mount_asset)
        .layer(middleware::from_fn(security_headers))
}

/// The URL a notebook page links a static asset by.
/// It carries the asset's content hash, so browsers keep the file until it changes.
/// A path that is not an embedded asset is returned as it is.
pub(super) fn asset_url(path: &str) -> String {
    MARKETING_ASSETS
        .iter()
        .chain(&NOTEBOOK_ASSETS)
        .find(|(asset_path, _)| *asset_path == path)
        .map_or_else(
            || path.to_owned(),
            |(asset_path, asset)| asset.versioned_url(asset_path),
        )
}

pub(super) fn mount_asset<S: Clone + Send + Sync + 'static>(
    router: Router<S>,
    (path, asset): (&'static str, StaticAsset),
) -> Router<S> {
    router.route(
        path,
        get(move |RawQuery(query): RawQuery, headers: HeaderMap| async move {
            asset.response(&headers, query.as_deref())
        }),
    )
}

pub(super) async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert_with(|| HeaderValue::from_static("no-referrer"));
    // A page that needs more, such as the notes map, sets its own policy.
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert_with(|| HeaderValue::from_static(NOTEBOOK_CONTENT_SECURITY_POLICY));
    response
}
