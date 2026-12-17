//! Authenticated browser OIDC login, callback, logout, and router assembly.

mod account;
mod oidc;
mod session;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Json, Router};
use fieldlog_web::{Language, LanguageForm, StatusPage};
use fieldlog_web_common::{has_cookie, matches_origin_header};
use jsonwebtoken::{Algorithm, decode_header};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient};
use openidconnect::{ClientId, CsrfToken, Nonce, PkceCodeChallenge, Scope};
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::upload::UploadPolicy;
use crate::web::WebState;
use crate::{AppState, config::WebConfig};

pub use session::{SESSION_IDLE_SECONDS, SESSION_LIFETIME_SECONDS, Session, valid_form};

use account::{account, confirm_deletion, delete_account, deletion_entry, deletion_status, reauth};
use oidc::{
    LoginBudget, OidcHttp, ProviderCache, VerifiedIdToken, build_oidc_http, unix_seconds, validate_logout_token,
    verify_callback_id_token,
};
use session::{
    BROWSER, LOGGED_OUT, SESSION, authenticate, clear_session_and_mark_logged_out, config_origin, cookie,
    detect_session, digest, issue_session, private_headers, random_secret, web_origin, with_cookie,
};

#[cfg(test)]
mod notebook_tests;
#[cfg(test)]
mod sign_in_tests;
#[cfg(test)]
mod test_provider;
#[cfg(test)]
mod tests;

#[derive(Clone)]
struct BrowserState {
    pool: PgPool,
    photo_delete_notify: Arc<Notify>,
    config: WebConfig,
    http: OidcHttp,
    provider: Arc<ProviderCache>,
    login_budget: Arc<LoginBudget>,
}

#[derive(serde::Deserialize)]
struct Callback {
    code: Option<String>,
    state: String,
}

#[derive(serde::Deserialize)]
struct CsrfForm {
    csrf: String,
}

#[derive(serde::Deserialize)]
struct BackChannelForm {
    logout_token: String,
}

/// Optional query of `GET /auth/login`.
#[derive(serde::Deserialize)]
struct LoginQuery {
    /// Note form to return to after signing in, accepted only if it passes [`session::draft_return_path`].
    return_to: Option<String>,
}

#[derive(Debug)]
enum BrowserError {
    Busy,
    Invalid,
    Unavailable,
}

enum LoginMode<'a> {
    Standard {
        force_login: bool,
        destination: &'a str,
    },
    Reauth {
        session_hash: &'a [u8],
        destination: &'a str,
    },
}

impl BrowserError {
    fn into_localized_response(self, lang: Language) -> Response {
        match self {
            Self::Busy => fieldlog_web::status_page(StatusPage::SignInBusy, lang),
            Self::Invalid => fieldlog_web::status_page(StatusPage::SignInInvalid, lang),
            Self::Unavailable => {
                tracing::warn!("browser service temporarily unavailable");
                fieldlog_web::status_page(StatusPage::ServiceUnavailable, lang)
            }
        }
    }

    /// Answer the provider's back-channel logout request, which no person reads.
    /// The body is the JSON error of OpenID Connect Back-Channel Logout 1.0, section 2.8.
    fn into_backchannel_response(self) -> Response {
        let (status, error) = match self {
            Self::Invalid => (StatusCode::BAD_REQUEST, "invalid_request"),
            Self::Busy => (StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable"),
            Self::Unavailable => {
                tracing::warn!("back-channel logout temporarily unavailable");
                (StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable")
            }
        };
        (status, Json(serde_json::json!({ "error": error }))).into_response()
    }
}

impl From<sqlx::Error> for BrowserError {
    fn from(_: sqlx::Error) -> Self {
        Self::Unavailable
    }
}

pub async fn router(
    app: AppState,
    config: WebConfig,
    request_timeout: Duration,
    upload_policy: UploadPolicy,
) -> Result<Router, ()> {
    let http = build_oidc_http(&config)?;
    let state = BrowserState {
        pool: app.pool,
        photo_delete_notify: Arc::clone(&app.photo_delete_notify),
        config,
        http,
        provider: Arc::default(),
        login_budget: Arc::default(),
    };
    state.metadata().await.map_err(|_| ())?;
    let origin = config_origin(&state);
    let notebook = WebState {
        pool: state.pool.clone(),
        photos: app.photos,
        photo_delete_notify: app.photo_delete_notify,
        origin,
    };
    let protected = crate::web::owned_router(notebook.clone())
        .route("/auth/logout", post(logout).with_state(state.clone()))
        .route("/account", get(account).with_state(state.clone()))
        .route("/account/delete/reauth", post(reauth).with_state(state.clone()))
        .route(
            "/account/delete/confirm",
            get(confirm_deletion).post(delete_account).with_state(state.clone()),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));
    let protected_uploads = crate::web::owned_upload_router(notebook, upload_policy)
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));
    let auth_routes = Router::new()
        .route("/auth/login", get(login))
        .route("/auth/callback", get(callback))
        .route("/auth/backchannel-logout", post(backchannel_logout))
        .route("/account/delete", get(deletion_entry))
        .route("/account/delete/status", get(deletion_status))
        .route("/language", post(switch_language))
        .with_state(state.clone())
        .merge(protected)
        .merge(fieldlog_web::notebook_assets())
        .layer(DefaultBodyLimit::max(32 * 1024))
        .layer(middleware::from_fn_with_state(
            request_timeout,
            crate::middleware::limit_request_time,
        ))
        .merge(protected_uploads)
        .layer(middleware::from_fn_with_state(state.clone(), web_origin))
        .layer(middleware::from_fn(private_headers));
    let marketing = fieldlog_web::marketing_router(false)
        .layer(middleware::from_fn_with_state(state, detect_session))
        .layer(middleware::from_fn_with_state(
            request_timeout,
            crate::middleware::limit_request_time,
        ));
    Ok(marketing.merge(auth_routes))
}

async fn switch_language(
    State(state): State<BrowserState>,
    headers: HeaderMap,
    Form(form): Form<LanguageForm>,
) -> Response {
    if !matches_origin_header(&headers, &config_origin(&state)) {
        return StatusCode::FORBIDDEN.into_response();
    }
    fieldlog_web::language_switch(&form, true)
}

async fn login(State(state): State<BrowserState>, Query(query): Query<LoginQuery>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    let force_login = has_cookie(&headers, LOGGED_OUT, "1");
    let destination = query
        .return_to
        .as_deref()
        .and_then(session::draft_return_path)
        .unwrap_or("/notes");
    start_login(
        &state,
        LoginMode::Standard {
            force_login,
            destination,
        },
        lang,
    )
    .await
    .unwrap_or_else(|error| error.into_localized_response(lang))
}

async fn start_login(state: &BrowserState, mode: LoginMode<'_>, lang: Language) -> Result<Response, BrowserError> {
    // Bound anonymous provider traffic and outstanding login attempts without storing IP addresses.
    let _permit = state.login_budget.admit()?;
    let provider = state.metadata().await?;
    let client = CoreClient::from_provider_metadata(provider, ClientId::new(state.config.client_id.clone()), None)
        .set_redirect_uri(state.callback_uri()?);
    let browser = random_secret()?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let authorize = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .add_scope(Scope::new("email".into()))
        .set_pkce_challenge(challenge)
        .add_extra_param("ui_locales", lang.code());
    let (reauth, destination, authorize) = match mode {
        LoginMode::Reauth {
            session_hash,
            destination,
        } => (
            Some(session_hash),
            destination,
            authorize
                .add_extra_param("prompt", "login")
                .add_extra_param("max_age", "0"),
        ),
        LoginMode::Standard {
            force_login: true,
            destination,
        } => (None, destination, authorize.add_extra_param("prompt", "login")),
        LoginMode::Standard {
            force_login: false,
            destination,
        } => (None, destination, authorize),
    };
    let (authorization_url, csrf, nonce) = authorize.url();
    sqlx::query!(
        "DELETE FROM web_login_attempts WHERE state_hash IN
         (SELECT state_hash FROM web_login_attempts WHERE expires_at <= now() ORDER BY expires_at LIMIT 50)"
    )
    .execute(&state.pool)
    .await?;
    sqlx::query!(
        "INSERT INTO web_login_attempts (state_hash, browser_hash, nonce, verifier, destination, reauth_session)
         VALUES ($1, $2, $3, $4, $6, $5)",
        &digest(csrf.secret())[..],
        &digest(&browser)[..],
        nonce.secret(),
        verifier.secret(),
        reauth,
        destination,
    )
    .execute(&state.pool)
    .await?;
    let response = if reauth.is_some() {
        provider_redirect(state, &authorization_url, lang)
    } else {
        Redirect::to(authorization_url.as_str()).into_response()
    };
    with_cookie(response, BROWSER, &browser, 600)
}

async fn callback(State(state): State<BrowserState>, Query(input): Query<Callback>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    complete_callback(&state, input, &headers)
        .await
        .unwrap_or_else(|error| error.into_localized_response(lang))
}

async fn complete_callback(
    state: &BrowserState,
    input: Callback,
    headers: &HeaderMap,
) -> Result<Response, BrowserError> {
    let browser = cookie(headers, BROWSER).ok_or(BrowserError::Invalid)?;
    let attempt = sqlx::query!(
        "DELETE FROM web_login_attempts WHERE state_hash = $1 AND browser_hash = $2 AND expires_at > now()
         RETURNING nonce, verifier, destination, reauth_session",
        &digest(&input.state)[..],
        &digest(browser)[..],
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(BrowserError::Invalid)?;
    let code = input.code.ok_or(BrowserError::Invalid)?;
    let verified = verify_callback_id_token(state, code, attempt.nonce, attempt.verifier).await?;
    if let Some(reauth_session) = attempt.reauth_session {
        return complete_reauth(state, headers, &reauth_session, &verified, &attempt.destination).await;
    }
    issue_session(
        &state.pool,
        &verified.issuer,
        &verified.subject,
        verified.sid,
        headers,
        &attempt.destination,
    )
    .await
}

async fn complete_reauth(
    state: &BrowserState,
    headers: &HeaderMap,
    reauth_session: &[u8],
    verified: &VerifiedIdToken,
    destination: &str,
) -> Result<Response, BrowserError> {
    let token = cookie(headers, SESSION).ok_or(BrowserError::Invalid)?;
    let now = unix_seconds()?;
    let authenticated_at = verified
        .auth_time
        .filter(|time| crate::auth::recent_authentication(now, *time))
        .ok_or(BrowserError::Invalid)?;
    let changed = sqlx::query!(
        "UPDATE web_sessions SET reauth_at = to_timestamp($5::bigint) WHERE token_hash = $1 AND token_hash = $2
             AND issuer = $3 AND subject = $4 AND last_seen > now() - make_interval(secs => $6::int)
             AND created_at > now() - make_interval(secs => $7::int)
             AND to_timestamp($5::bigint) >= now() - interval '5 minutes'",
        &digest(token)[..],
        reauth_session,
        verified.issuer,
        verified.subject,
        i64::try_from(authenticated_at).map_err(|_| BrowserError::Invalid)?,
        SESSION_IDLE_SECONDS,
        SESSION_LIFETIME_SECONDS,
    )
    .execute(&state.pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(BrowserError::Invalid);
    }
    let target = if destination == "/account" {
        "/account"
    } else {
        "/account/delete/confirm"
    };
    with_cookie(Redirect::to(target).into_response(), BROWSER, "", 0)
}

async fn backchannel_logout(State(state): State<BrowserState>, Form(form): Form<BackChannelForm>) -> Response {
    let mut response = end_provider_sessions(&state, &form)
        .await
        .map_or_else(BrowserError::into_backchannel_response, |()| {
            StatusCode::OK.into_response()
        });
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Delete the browser sessions named by a verified logout token.
async fn end_provider_sessions(state: &BrowserState, form: &BackChannelForm) -> Result<(), BrowserError> {
    let header = decode_header(&form.logout_token).map_err(|_| BrowserError::Invalid)?;
    let kid = header.kid.ok_or(BrowserError::Invalid)?;
    if !matches!(header.alg, Algorithm::RS256 | Algorithm::ES256) {
        return Err(BrowserError::Invalid);
    }
    let provider = state.provider(Some(&kid)).await?;
    let verified = validate_logout_token(
        &form.logout_token,
        header.alg,
        &kid,
        &provider.jwks,
        &state.config,
        unix_seconds()?,
    )?;
    sqlx::query!(
        "DELETE FROM web_sessions WHERE issuer = $1 AND ($2::text IS NULL OR provider_id = $2)
           AND ($3::text IS NULL OR subject = $3) AND created_at < to_timestamp($4::bigint) + interval '1 second'",
        state.config.issuer.as_str(),
        verified.sid,
        verified.sub,
        verified.issued,
    )
    .execute(&state.pool)
    .await?;
    Ok(())
}

async fn logout(
    State(state): State<BrowserState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let lang = Language::from_headers(&headers);
    complete_logout(&state, &session, &headers, &form, lang)
        .await
        .unwrap_or_else(|error| error.into_localized_response(lang))
}

async fn complete_logout(
    state: &BrowserState,
    session: &Session,
    headers: &HeaderMap,
    form: &CsrfForm,
    lang: Language,
) -> Result<Response, BrowserError> {
    if !valid_form(headers, &config_origin(state), session, &form.csrf) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let token = cookie(headers, SESSION).ok_or(BrowserError::Invalid)?;
    sqlx::query!("DELETE FROM web_sessions WHERE token_hash = $1", &digest(token)[..])
        .execute(&state.pool)
        .await?;
    let endpoint = state.metadata().await.ok().and_then(|provider| {
        provider
            .additional_metadata()
            .end_session_endpoint
            .as_ref()
            .map(|url| url.url().clone())
    });
    let Some(mut endpoint) = endpoint.filter(|url| state.http.allows(url)) else {
        return clear_session_and_mark_logged_out(fieldlog_web::status_page(StatusPage::SignedOut, lang));
    };
    endpoint
        .query_pairs_mut()
        .append_pair("client_id", &state.config.client_id)
        .append_pair("post_logout_redirect_uri", state.config.origin.as_str())
        .append_pair("ui_locales", lang.code());
    // A browser enforces form-action on redirects too. End the local POST before leaving the app origin.
    clear_session_and_mark_logged_out(provider_redirect(state, &endpoint, lang))
}

fn provider_redirect(state: &BrowserState, destination: &url::Url, lang: Language) -> Response {
    if state.config.origin.origin() == destination.origin() {
        Redirect::to(destination.as_str()).into_response()
    } else {
        fieldlog_web::provider_handoff(destination.as_str(), lang)
    }
}
