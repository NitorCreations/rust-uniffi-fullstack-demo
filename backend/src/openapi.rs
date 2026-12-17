//! `OpenAPI` specification and documentation UIs for the Fieldlog backend.
//!
//! Documentation UI assets (`utoipa-scalar`, `utoipa-redoc`, `utoipa-swagger-ui`)
//! are compiled in only when the `docs` Cargo feature is enabled.
//! Production binaries omit that feature so UI assets are excluded at compile time in addition to runtime route gating.

use axum::Router;
#[cfg(feature = "docs")]
use axum::response::Redirect;
#[cfg(feature = "docs")]
use axum::routing::get;
#[cfg(feature = "docs")]
use utoipa::openapi::path::{HttpMethod, OperationBuilder, PathItemBuilder};
#[cfg(feature = "docs")]
use utoipa::openapi::response::ResponseBuilder;
#[cfg(feature = "docs")]
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
#[cfg(feature = "docs")]
use utoipa::{Modify, OpenApi};
#[cfg(feature = "docs")]
use utoipa_redoc::{Redoc, Servable as _};
#[cfg(feature = "docs")]
use utoipa_scalar::{Scalar, Servable as _};
#[cfg(feature = "docs")]
use utoipa_swagger_ui::{Config, SwaggerUi};

#[cfg(feature = "docs")]
use crate::routes;

#[cfg(feature = "docs")]
const SPEC_PATH: &str = "/api-docs/openapi.json";
#[cfg(feature = "docs")]
const WEB_ROUTE_SPECS: &[(&str, HttpMethod, &str, &str, &str)] = &[
    // Browser authentication routes
    (
        "/auth/login",
        HttpMethod::Get,
        "web-auth",
        "Start browser OIDC sign-in",
        "303",
    ),
    (
        "/auth/callback",
        HttpMethod::Get,
        "web-auth",
        "Handle OIDC authorization code callback",
        "303",
    ),
    (
        "/auth/logout",
        HttpMethod::Post,
        "web-auth",
        "Sign out browser session",
        "303",
    ),
    (
        "/auth/backchannel-logout",
        HttpMethod::Post,
        "web-auth",
        "Handle OIDC back-channel logout token",
        "200",
    ),
    // Browser account management routes
    (
        "/account",
        HttpMethod::Get,
        "web-account",
        "Render signed-in account page",
        "200",
    ),
    (
        "/account/delete",
        HttpMethod::Get,
        "web-account",
        "Render account deletion entry page",
        "200",
    ),
    (
        "/account/delete/reauth",
        HttpMethod::Post,
        "web-account",
        "Reauthenticate before confirming account deletion",
        "303",
    ),
    (
        "/account/delete/confirm",
        HttpMethod::Get,
        "web-account",
        "Render account deletion confirmation form",
        "200",
    ),
    (
        "/account/delete/confirm",
        HttpMethod::Post,
        "web-account",
        "Submit confirmed browser account deletion",
        "303",
    ),
    (
        "/account/delete/status",
        HttpMethod::Get,
        "web-account",
        "Render browser account deletion receipt status",
        "200",
    ),
    // Server-rendered notebook routes
    (
        "/notes",
        HttpMethod::Get,
        "web-notebook",
        "Render notebook note list page or htmx fragment",
        "200",
    ),
    (
        "/notes",
        HttpMethod::Post,
        "web-notebook",
        "Search notebook notes via htmx or form POST",
        "200",
    ),
    (
        "/notes/new",
        HttpMethod::Get,
        "web-notebook",
        "Render new note form",
        "200",
    ),
    (
        "/notes/new",
        HttpMethod::Post,
        "web-notebook",
        "Create a new note via multipart form upload",
        "303",
    ),
    (
        "/notes/{id}",
        HttpMethod::Get,
        "web-notebook",
        "Render note detail page",
        "200",
    ),
    (
        "/notes/{id}/edit",
        HttpMethod::Get,
        "web-notebook",
        "Render edit note form",
        "200",
    ),
    (
        "/notes/{id}/edit",
        HttpMethod::Post,
        "web-notebook",
        "Save edited note text",
        "303",
    ),
    (
        "/notes/{id}/delete",
        HttpMethod::Get,
        "web-notebook",
        "Render note deletion confirmation page",
        "200",
    ),
    (
        "/notes/{id}/delete",
        HttpMethod::Post,
        "web-notebook",
        "Delete a note",
        "303",
    ),
    (
        "/notes/{id}/photos/{photo_id}",
        HttpMethod::Get,
        "web-notebook",
        "Stream one of a note's JPEG photos",
        "200",
    ),
    (
        "/language",
        HttpMethod::Post,
        "web-notebook",
        "Persist preferred EN/FI UI language cookie",
        "303",
    ),
    // Public marketing, legal, and static asset routes
    (
        "/",
        HttpMethod::Get,
        "web-public",
        "Render English marketing home page",
        "200",
    ),
    (
        "/fi",
        HttpMethod::Get,
        "web-public",
        "Redirect to Finnish marketing home page",
        "308",
    ),
    (
        "/fi/",
        HttpMethod::Get,
        "web-public",
        "Render Finnish marketing home page",
        "200",
    ),
    (
        "/privacy",
        HttpMethod::Get,
        "web-public",
        "Render English privacy notice",
        "200",
    ),
    (
        "/fi/privacy",
        HttpMethod::Get,
        "web-public",
        "Render Finnish privacy notice",
        "200",
    ),
    (
        "/terms",
        HttpMethod::Get,
        "web-public",
        "Render English terms of service",
        "200",
    ),
    (
        "/fi/terms",
        HttpMethod::Get,
        "web-public",
        "Render Finnish terms of service",
        "200",
    ),
    (
        "/support",
        HttpMethod::Get,
        "web-public",
        "Render English support page",
        "200",
    ),
    (
        "/fi/support",
        HttpMethod::Get,
        "web-public",
        "Render Finnish support page",
        "200",
    ),
    (
        "/assets/{asset}",
        HttpMethod::Get,
        "web-public",
        "Serve embedded marketing static asset",
        "200",
    ),
    (
        "/static/{asset}",
        HttpMethod::Get,
        "web-public",
        "Serve embedded notebook static asset",
        "200",
    ),
];

#[cfg(feature = "docs")]
#[derive(OpenApi)]
#[openapi(
    info(title = "Fieldlog API", description = "Field notes with optional locations and photos."),
    paths(
        routes::health,
        routes::version,
        routes::me,
        routes::delete_account,
        routes::deletion_status,
        routes::list_entries,
        routes::entry_changes,
        routes::export_entries,
        routes::get_entry,
        routes::create_entry,
        routes::update_entry,
        routes::delete_entry,
        routes::restore_entry,
        routes::get_entry_photo,
        routes::get_entry_audio,
    ),
    modifiers(&BearerAuth, &WebRoutesDoc),
    tags(
        (name = "account", description = "The signed-in account"),
        (name = "entries", description = "Create, list, update, and delete the account's notes"),
        (name = "service", description = "Backend health and build metadata"),
        (name = "web-auth", description = "Browser OIDC sign-in, logout, and back-channel logout"),
        (name = "web-account", description = "Browser account overview and deletion pages"),
        (name = "web-notebook", description = "Server-rendered HTML notebook and htmx search routes"),
        (name = "web-public", description = "Public marketing, legal, and static asset routes"),
    ),
)]
struct ApiDoc;

#[cfg(feature = "docs")]
/// Declares the OpenID Connect access token that entry and account routes require.
struct BearerAuth;

#[cfg(feature = "docs")]
/// Registers server-rendered web, browser-auth, and public marketing routes in the `OpenAPI` document.
struct WebRoutesDoc;

#[cfg(feature = "docs")]
impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .description(Some("OpenID Connect access token for the Fieldlog API audience"))
                    .build(),
            ),
        );
    }
}

#[cfg(feature = "docs")]
impl Modify for WebRoutesDoc {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        for &(route_path, ref method, tag, summary, status) in WEB_ROUTE_SPECS {
            let operation = OperationBuilder::new()
                .tag(tag)
                .summary(Some(summary))
                .response(status, ResponseBuilder::new().description(summary).build())
                .build();
            let entry = openapi
                .paths
                .paths
                .entry(route_path.to_owned())
                .or_insert_with(|| PathItemBuilder::new().build());
            match method {
                HttpMethod::Get => entry.get = Some(operation),
                HttpMethod::Post => entry.post = Some(operation),
                HttpMethod::Put => entry.put = Some(operation),
                HttpMethod::Delete => entry.delete = Some(operation),
                _ => {}
            }
        }
    }
}

/// Build the `OpenAPI` documentation UI router when the `docs` feature is enabled,
/// or an empty router when compiled out for production.
#[cfg(feature = "docs")]
pub(super) fn docs_router() -> Router {
    let spec = ApiDoc::openapi();
    let title = spec.info.title.clone();
    Router::new()
        .merge(Scalar::with_url("/docs", spec.clone()).title(title))
        .merge(Redoc::with_url("/redoc", SPEC_PATH))
        .merge(
            SwaggerUi::new("/doc")
                .url(SPEC_PATH, spec)
                .config(Config::default().validator_url("none")),
        )
        .route("/scalar", get(|| async { Redirect::temporary("/docs") }))
}

/// Build an empty router when `OpenAPI` documentation UI assets are compiled out.
#[cfg(not(feature = "docs"))]
pub(super) fn docs_router() -> Router {
    Router::new()
}
