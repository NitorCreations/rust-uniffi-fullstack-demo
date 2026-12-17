//! Public static marketing and legal pages in English and Finnish.

#[cfg(feature = "local-dev")]
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::middleware;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Router};

use crate::i18n::{Language, WebLanguage};

use super::assets::{MARKETING_ASSETS, mount_asset, security_headers};
use super::pages::SignedIn;

pub(super) const VARY_COOKIE: &str = "Cookie";
pub(super) const SIGNED_IN_NAV_PLACEHOLDER: &str = "<!-- signed-in-nav -->";
/// Marks an Account navigation link, as `<!-- fieldlog:account-nav Link text -->`. It renders nothing when served raw.
const ACCOUNT_NAV_MARKER: &str = "<!-- fieldlog:account-nav ";
/// Wraps text that links to account deletion. Served raw, the text stays and the link is left out.
const ACCOUNT_DELETE_START: &str = "<!-- fieldlog:account-delete -->";
const ACCOUNT_DELETE_END: &str = "<!-- /fieldlog:account-delete -->";
const MARKER_END: &str = " -->";

/// Serve the public static site in English and Finnish.
/// The optional local notebook link is never added to `web/site/` itself.
pub fn marketing_router(notebook_enabled: bool) -> Router {
    let pages = Router::new()
        .route(
            "/",
            get(
                move |headers: HeaderMap, signed_in: Option<Extension<SignedIn>>| async move {
                    home(notebook_enabled, Language::En, &headers, signed_in)
                },
            ),
        )
        .route(
            "/fi/",
            get(
                move |headers: HeaderMap, signed_in: Option<Extension<SignedIn>>| async move {
                    home(notebook_enabled, Language::Fi, &headers, signed_in)
                },
            ),
        )
        .route(
            "/terms/",
            get(|signed_in: Option<Extension<SignedIn>>| async move {
                render_marketing_page(include_str!("../../site/terms/index.html"), Language::En, signed_in)
            }),
        )
        .route(
            "/fi/terms/",
            get(|signed_in: Option<Extension<SignedIn>>| async move {
                render_marketing_page(include_str!("../../site/fi/terms/index.html"), Language::Fi, signed_in)
            }),
        );
    let pages = [
        ("/fi", "/fi/"),
        ("/privacy", "/privacy/"),
        ("/support", "/support/"),
        ("/terms", "/terms/"),
        ("/fi/privacy", "/fi/privacy/"),
        ("/fi/support", "/fi/support/"),
        ("/fi/terms", "/fi/terms/"),
    ]
    .into_iter()
    .fold(pages, permanent_redirect);
    let pages = [
        ("/privacy/", include_str!("../../site/privacy/index.html"), Language::En),
        ("/support/", include_str!("../../site/support/index.html"), Language::En),
        (
            "/fi/privacy/",
            include_str!("../../site/fi/privacy/index.html"),
            Language::Fi,
        ),
        (
            "/fi/support/",
            include_str!("../../site/fi/support/index.html"),
            Language::Fi,
        ),
    ]
    .into_iter()
    .fold(pages, static_page_route);
    MARKETING_ASSETS
        .into_iter()
        .fold(pages, mount_asset)
        .layer(middleware::from_fn(security_headers))
}

#[cfg(feature = "local-dev")]
pub(super) fn is_loopback_host(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| host.parse::<Authority>().ok())
        .is_some_and(|authority| {
            let host = authority.host();
            host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]")
        })
}

fn render_marketing_page(html: &str, lang: Language, signed_in: Option<Extension<SignedIn>>) -> Response {
    let is_signed_in = signed_in.is_some_and(|Extension(SignedIn(active))| active);
    let signed_in_nav = if is_signed_in {
        format!("<a href=\"/notes\">{}</a>", lang.copy().nav_notes)
    } else {
        String::new()
    };
    // The session layer runs only when web sign-in is configured, and only then does the notebook serve /account.
    let html = resolve_account_links(html, signed_in.is_some());
    let mut response = Html(html.replacen(SIGNED_IN_NAV_PLACEHOLDER, &signed_in_nav, 1)).into_response();
    if signed_in.is_some() {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static(VARY_COOKIE));
    }
    response
}

/// Replace the static site's account markers with same-origin links, or remove them when sign-in is unavailable.
///
/// `web/scripts/build-site.ts` resolves the same markers to a configured notebook URL for standalone hosting.
pub fn resolve_account_links(html: &str, enabled: bool) -> String {
    let mut resolved = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find(ACCOUNT_NAV_MARKER) {
        let (before, marker) = rest.split_at(start);
        resolved.push_str(before);
        let Some(end) = marker.find(MARKER_END) else {
            resolved.push_str(marker);
            return resolved;
        };
        let text = marker.get(ACCOUNT_NAV_MARKER.len()..end).unwrap_or_default().trim();
        if enabled {
            resolved.push_str("<a href=\"/account\">");
            resolved.push_str(text);
            resolved.push_str("</a>");
        }
        rest = marker.get(end.saturating_add(MARKER_END.len())..).unwrap_or_default();
    }
    resolved.push_str(rest);
    let link = if enabled {
        ("<a href=\"/account/delete\">", "</a>")
    } else {
        ("", "")
    };
    resolved
        .replace(ACCOUNT_DELETE_START, link.0)
        .replace(ACCOUNT_DELETE_END, link.1)
}

fn permanent_redirect(router: Router, (from, to): (&'static str, &'static str)) -> Router {
    router.route(from, get(move || async move { Redirect::permanent(to) }))
}

fn static_page_route(router: Router, (path, content, lang): (&'static str, &'static str, Language)) -> Router {
    router.route(
        path,
        get(move |signed_in: Option<Extension<SignedIn>>| async move {
            render_marketing_page(content, lang, signed_in)
        }),
    )
}

#[cfg(feature = "local-dev")]
fn local_notebook_link(notebook_enabled: bool, lang: Language, headers: &HeaderMap) -> String {
    if notebook_enabled && is_loopback_host(headers) {
        let copy = lang.copy();
        format!(
            "<p class=\"local-preview\">{}: <a href=\"/notes\">{}</a></p>",
            copy.preview_local, copy.open_notebook
        )
    } else {
        String::new()
    }
}

#[cfg(not(feature = "local-dev"))]
const fn local_notebook_link(_notebook_enabled: bool, _lang: Language, _headers: &HeaderMap) -> String {
    String::new()
}

fn home(
    notebook_enabled: bool,
    lang: Language,
    headers: &HeaderMap,
    signed_in: Option<Extension<SignedIn>>,
) -> Response {
    let notebook_link = local_notebook_link(notebook_enabled, lang, headers);
    let template = match lang {
        Language::En => include_str!("../../site/index.html"),
        Language::Fi => include_str!("../../site/fi/index.html"),
    };
    let html = template.replacen("<!-- local-preview -->", &notebook_link, 1);
    render_marketing_page(&html, lang, signed_in)
}
