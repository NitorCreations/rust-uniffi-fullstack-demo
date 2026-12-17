//! Fieldlog backend library: router, handlers and database access.
//!
//! `main.rs` only wires configuration, logging and shutdown signals,
//! so the router can be reused later from an AWS Lambda entrypoint (`lambda_http`)
//! or in integration tests.

mod admission;
pub mod auth;
pub mod config;
pub mod db;
mod entry_storage;
pub mod errors;
#[cfg(feature = "fuzzing")]
pub mod fuzzing;
mod middleware;
pub mod openapi;
mod photo;
pub mod photo_store;
pub mod routes;
pub mod server;
pub mod telemetry;
mod upload;
pub mod version;
mod web;
mod web_auth;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::middleware::from_fn_with_state;
use axum::routing::{delete, get, post, put};
use axum::{Extension, Router};
use sqlx::PgPool;
use tokio::sync::Notify;

#[cfg(feature = "local-dev")]
pub use auth::DEV_ACCOUNT_ID;
pub use auth::{AuthenticatedAccount, Authenticator};
pub use config::{AuthConfig, Config, OidcConfig, PhotoStoreConfig, RouterConfig, S3PhotoStoreConfig, UploadTimeouts};
use errors::ApiError;
pub(crate) use fieldlog_web_common::{BoundedBodyError, read_bounded_bytes};
pub use photo_store::{ObjectKind, PhotoStore, PhotoStoreError};
pub use server::{MaintenanceReport, Server, ServerError};
use telemetry::Telemetry;
use upload::UploadPolicy;

const ACCOUNT_ACTION_BODY_LIMIT: usize = 4096;

/// Shared application state.
#[derive(Clone)]
pub struct AppState {
    /// Postgres connection pool.
    pub pool: PgPool,
    /// Verifies access tokens and resolves them to accounts.
    pub auth: Arc<Authenticator>,
    /// Private object storage for validated entry JPEG photos.
    pub photos: Arc<PhotoStore>,
    /// Wakes the background photo-deletion worker after commits that remove or replace photos.
    pub(crate) photo_delete_notify: Arc<Notify>,
}

impl AppState {
    /// Construct shared application state from the Postgres pool, authenticator, and photo store.
    #[must_use]
    pub fn new(pool: PgPool, auth: Arc<Authenticator>, photos: Arc<PhotoStore>) -> Self {
        Self {
            pool,
            auth,
            photos,
            photo_delete_notify: Arc::new(Notify::new()),
        }
    }
}

/// Build the public HTTP router with request observability, separate transfer and processing deadlines,
/// and the marketing site. Development also serves `OpenAPI` docs and the local web notebook.
///
/// Entry routes require an authenticated account.
/// Entry uploads in excess of the shared admission limit are rejected instead of queued.
/// When browser sign-in is configured, mount its routes under the same deadlines and observability as other pages.
pub fn build_router(
    state: AppState,
    telemetry: Arc<Telemetry>,
    config: &RouterConfig,
    browser: Option<Router>,
) -> Router {
    let request_timeout = config.request_timeout;
    #[cfg(feature = "local-dev")]
    let anonymous_pages = web::router(
        state.pool.clone(),
        Arc::clone(&state.photos),
        request_timeout,
        config.docs_enabled && state.auth.dev_anonymous(),
    );
    #[cfg(not(feature = "local-dev"))]
    let anonymous_pages = fieldlog_web::marketing_router(false);
    let uploads = Router::new()
        .route("/entries", post(routes::create_entry))
        .route("/entries/{id}", put(routes::update_entry))
        .route_layer(Extension(UploadPolicy::with_telemetry(
            config.upload_timeouts,
            request_timeout,
            Arc::clone(&telemetry),
        )));
    let deadline = from_fn_with_state(request_timeout, middleware::limit_request_time);
    // Authentication runs outside the request deadline, bounded by its own timeout.
    let authenticated = Router::new()
        .route("/me", get(routes::me))
        .route("/entries", get(routes::list_entries))
        .route("/entries/changes", get(routes::entry_changes))
        .route("/entries/export", get(routes::export_entries))
        .route("/entries/{id}", get(routes::get_entry).delete(routes::delete_entry))
        .route("/entries/{id}/restore", post(routes::restore_entry))
        .route("/entries/{id}/photos/{photo_id}", get(routes::get_entry_photo))
        .route("/entries/{id}/audio/{audio_id}", get(routes::get_entry_audio))
        .layer(deadline.clone())
        .route_layer(from_fn_with_state(state.clone(), auth::authenticate_before_deadline));
    let account_actions = Router::new()
        .route(
            "/account",
            delete(routes::delete_account)
                .layer(deadline.clone())
                .layer(from_fn_with_state(state.clone(), auth::verify_deletion_before_deadline)),
        )
        .route(
            "/account/deletion-status",
            post(routes::deletion_status).layer(deadline.clone()),
        )
        .layer(DefaultBodyLimit::max(ACCOUNT_ACTION_BODY_LIMIT));
    let router = Router::new()
        .route("/health", get(routes::health))
        .route("/version", get(routes::version))
        .fallback(|| async { ApiError::NotFound })
        .layer(deadline)
        .merge(authenticated)
        .merge(account_actions)
        .merge(uploads)
        .with_state(state);
    let api = middleware::with_api_cors(router, &config.cors_allowed_origins);
    let pages = browser.map_or_else(
        || {
            let mut pages = anonymous_pages;
            if config.docs_enabled {
                pages = pages.merge(openapi::docs_router());
            }
            pages.layer(from_fn_with_state(request_timeout, middleware::limit_request_time))
        },
        |browser| {
            if config.docs_enabled {
                browser.merge(
                    openapi::docs_router().layer(from_fn_with_state(request_timeout, middleware::limit_request_time)),
                )
            } else {
                browser
            }
        },
    );
    middleware::with_request_middleware(
        api.merge(pages)
            .layer(Extension(Arc::new(admission::Admission::with_telemetry(Arc::clone(
                &telemetry,
            ))))),
        telemetry,
        config.hsts_enabled,
    )
}

/// Build the admin router that serves Prometheus metrics at `/metrics`.
///
/// Serve it on a separate listener that is not exposed to the public internet.
pub fn build_admin_router(telemetry: &Telemetry) -> Router {
    fieldlog_service_runtime::prometheus_admin_router(telemetry.registry())
}
