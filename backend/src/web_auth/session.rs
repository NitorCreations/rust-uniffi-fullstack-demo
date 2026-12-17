//! Browser session persistence, middleware, origin checks, and cookie/crypto primitives.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use fieldlog_web::{FormSession, Language, SignedIn};
use fieldlog_web_common::{
    NOTEBOOK_CONTENT_SECURITY_POLICY, is_htmx_request, is_list_poll, matches_origin_header, random_token,
    session_cookie_header, single_cookie,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::db;

use super::{BrowserError, BrowserState};

pub(super) const SESSION: &str = "__Host-fieldlog";
pub(super) const BROWSER: &str = "__Host-fieldlog-login";
pub(super) const LOGGED_OUT: &str = "__Host-fieldlog-logged-out";
pub(super) const RECEIPT: &str = "__Host-fieldlog-deletion";

/// Seconds without a request after which a browser session ends.
pub const SESSION_IDLE_SECONDS: i32 = 30 * 60;
/// Seconds after sign-in at which a browser session ends, however active it is.
pub const SESSION_LIFETIME_SECONDS: i32 = 8 * 60 * 60;
const LOGGED_OUT_MAX_AGE_SECONDS: u32 = 2_592_000;
const CROSS_ORIGIN_RESOURCE_POLICY: HeaderName = HeaderName::from_static("cross-origin-resource-policy");

/// The path segments between a note's ID and the ID of one of its photos or its audio clip.
const MEDIA_PATH_SEGMENTS: [&str; 2] = ["/photos/", "/audio/"];

#[derive(Clone)]
pub struct Session {
    pub(crate) account_id: Uuid,
    pub(crate) csrf: String,
    pub(super) issuer: String,
    pub(super) subject: String,
    pub(super) fresh: bool,
    pub(crate) draft_scope: String,
}

struct SessionRow {
    account_id: Uuid,
    csrf: String,
    issuer: String,
    subject: String,
    fresh: bool,
    needs_touch: bool,
}

impl Session {
    /// The CSRF token and draft key that a note form of this session carries.
    pub(crate) fn form(&self) -> FormSession<'_> {
        FormSession {
            csrf: &self.csrf,
            draft_scope: &self.draft_scope,
        }
    }
}

pub fn valid_form(headers: &HeaderMap, origin: &str, session: &Session, csrf: &str) -> bool {
    matches_origin_header(headers, origin) && digest(csrf) == digest(&session.csrf)
}

pub(super) async fn web_origin(State(state): State<BrowserState>, request: Request, next: Next) -> Response {
    if !matches_web_origin(request.headers(), &state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    next.run(request).await
}

pub(super) async fn detect_session(State(state): State<BrowserState>, mut request: Request, next: Next) -> Response {
    if request.uri().path().starts_with("/assets/") {
        return next.run(request).await;
    }
    let signed_in = if matches_web_origin(request.headers(), &state)
        && let Some(token) = cookie(request.headers(), SESSION)
    {
        match load_session(&state.pool, &digest(token)).await {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(_) => {
                tracing::warn!("could not check browser session on marketing page");
                false
            }
        }
    } else {
        false
    };
    request.extensions_mut().insert(SignedIn(signed_in));
    next.run(request).await
}

pub(super) fn config_origin(state: &BrowserState) -> String {
    state.config.origin.origin().ascii_serialization()
}

pub(super) async fn issue_session(
    pool: &PgPool,
    issuer: &str,
    subject: &str,
    provider_id: Option<String>,
    headers: &HeaderMap,
    destination: &str,
) -> Result<Response, BrowserError> {
    let account_id = db::account_for_identity(pool, issuer, subject)
        .await?
        .ok_or(BrowserError::Invalid)?;
    let session = random_secret()?;
    let csrf = random_secret()?;
    let mut transaction = pool.begin().await?;
    sqlx::query!("SELECT id FROM accounts WHERE id = $1 FOR UPDATE", account_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(BrowserError::Invalid)?;
    if let Some(prior) = cookie(headers, SESSION) {
        sqlx::query!("DELETE FROM web_sessions WHERE token_hash = $1", &digest(prior)[..])
            .execute(&mut *transaction)
            .await?;
    }
    sqlx::query!(
        "DELETE FROM web_sessions WHERE token_hash IN
         (SELECT token_hash FROM web_sessions WHERE account_id = $1
          ORDER BY created_at DESC, token_hash DESC OFFSET 9)",
        account_id,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "DELETE FROM web_sessions WHERE token_hash IN (SELECT token_hash FROM web_sessions
         WHERE last_seen <= now() - make_interval(secs => $1::int) ORDER BY last_seen LIMIT 50)",
        SESSION_IDLE_SECONDS,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "INSERT INTO web_sessions (token_hash, account_id, issuer, subject, csrf, provider_id) VALUES ($1, $2, $3, $4, $5, $6)",
        &digest(&session)[..],
        account_id,
        issuer,
        subject,
        csrf,
        provider_id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    let response = with_cookie(Redirect::to(destination).into_response(), SESSION, &session, 28_800)?;
    let response = with_cookie(response, BROWSER, "", 0)?;
    with_cookie(response, LOGGED_OUT, "", 0)
}

pub(super) async fn authenticate(State(state): State<BrowserState>, mut request: Request, next: Next) -> Response {
    let touch_activity = !is_background_request(&request);
    let session = match resolve_session(&state.pool, request.headers(), touch_activity).await {
        Ok(session) => session,
        Err(error) => {
            return BrowserError::from(error).into_localized_response(Language::from_headers(request.headers()));
        }
    };
    if let Some(session) = session {
        let Some(admission) = request
            .extensions()
            .get::<std::sync::Arc<crate::admission::Admission>>()
        else {
            return crate::errors::ApiError::RequestCapacity.into_response();
        };
        let write = !request.method().is_safe() && request.uri().path() != "/notes";
        let _permit = match admission.admit(session.account_id, write) {
            Ok(permit) => permit,
            Err(error) => return error.into_response(),
        };
        request.extensions_mut().insert(session);
        return next.run(request).await;
    }
    unauthenticated_response(&request)
}

pub(super) async fn private_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    for (name, value) in [
        // Keep private paths and terms out of referrers while preserving Origin on same-origin browser POSTs.
        (header::REFERRER_POLICY, "strict-origin"),
        (CROSS_ORIGIN_RESOURCE_POLICY, "same-origin"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    // A page that needs more, such as the notes map, sets its own policy.
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(NOTEBOOK_CONTENT_SECURITY_POLICY));
    response
}

pub(super) fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    single_cookie(headers, name).filter(|value| value.len() == 43)
}

pub(super) fn with_cookie(mut response: Response, name: &str, value: &str, age: u32) -> Result<Response, BrowserError> {
    let cookie = session_cookie_header(name, value, "/", u64::from(age), true).ok_or(BrowserError::Unavailable)?;
    response.headers_mut().append(header::SET_COOKIE, cookie);
    Ok(response)
}

pub(super) fn clear_session_and_mark_logged_out(response: Response) -> Result<Response, BrowserError> {
    let response = with_cookie(response, SESSION, "", 0)?;
    with_cookie(response, LOGGED_OUT, "1", LOGGED_OUT_MAX_AGE_SECONDS)
}

pub(super) fn random_secret() -> Result<String, BrowserError> {
    random_token().map_err(|_| BrowserError::Unavailable)
}

pub(super) fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}

/// A stable name for the account's browser drafts that does not reveal the account ID.
///
/// Drafts of one account never restore into another account's forms in the same browser.
pub(super) fn draft_scope(account: Uuid) -> String {
    let digest = Sha256::new()
        .chain_update(b"fieldlog-web-draft:")
        .chain_update(account.as_bytes())
        .finalize();
    URL_SAFE_NO_PAD.encode(digest)
}

fn matches_web_origin(headers: &HeaderMap, state: &BrowserState) -> bool {
    let expected = &state.config.origin[url::Position::BeforeHost..url::Position::AfterPort];
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| host.eq_ignore_ascii_case(expected))
}

async fn load_session(pool: &PgPool, token_hash: &[u8]) -> Result<Option<SessionRow>, sqlx::Error> {
    sqlx::query_as!(
        SessionRow,
        "SELECT account_id, csrf, issuer, subject,
                    coalesce(reauth_at > now() - interval '5 minutes', false) AS \"fresh!\",
                    (last_seen < now() - interval '1 minute') AS \"needs_touch!\"
             FROM web_sessions
             WHERE token_hash = $1 AND last_seen > now() - make_interval(secs => $2::int)
               AND created_at > now() - make_interval(secs => $3::int)
               AND NOT EXISTS (SELECT 1 FROM deleted_identities d WHERE d.issuer = web_sessions.issuer AND d.subject = web_sessions.subject)",
        token_hash,
        SESSION_IDLE_SECONDS,
        SESSION_LIFETIME_SECONDS,
    )
    .fetch_optional(pool)
    .await
}

async fn resolve_session(
    pool: &PgPool,
    headers: &HeaderMap,
    touch_activity: bool,
) -> Result<Option<Session>, sqlx::Error> {
    let Some(token) = cookie(headers, SESSION) else {
        return Ok(None);
    };
    let token_hash = digest(token);
    let Some(row) = load_session(pool, &token_hash[..]).await? else {
        return Ok(None);
    };
    if touch_activity
        && row.needs_touch
        && let Err(err) = sqlx::query!(
            "UPDATE web_sessions SET last_seen = now() WHERE token_hash = $1",
            &token_hash[..],
        )
        .execute(pool)
        .await
    {
        tracing::warn!(error = %err, "could not update web session last_seen timestamp");
    }
    Ok(Some(Session {
        account_id: row.account_id,
        draft_scope: draft_scope(row.account_id),
        csrf: row.csrf,
        issuer: row.issuer,
        subject: row.subject,
        fresh: row.fresh,
    }))
}

/// The note form path a sign-in may return to, so the browser can restore a draft saved before the session expired.
///
/// Accepts only `/notes/new` and `/notes/<uuid>/edit`, so the login flow can never redirect elsewhere.
pub(super) fn draft_return_path(path: &str) -> Option<&str> {
    if path == "/notes/new" {
        return Some(path);
    }
    let id = path.strip_prefix("/notes/")?.strip_suffix("/edit")?;
    Uuid::parse_str(id).ok().map(|_| path)
}

/// Whether the path reads one of a note's photos or its audio clip, which a page loads in the background.
fn is_media_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/notes/") else {
        return false;
    };
    MEDIA_PATH_SEGMENTS.iter().any(|segment| {
        rest.split_once(segment)
            .is_some_and(|(note, media)| Uuid::parse_str(note).is_ok() && Uuid::parse_str(media).is_ok())
    })
}

/// Whether the page sent the request by itself, so it says nothing about the person still being there.
fn is_background_request(request: &Request) -> bool {
    is_media_path(request.uri().path()) || is_list_poll(request.headers())
}

fn unauthenticated_response(request: &Request) -> Response {
    if is_background_request(request) {
        StatusCode::UNAUTHORIZED.into_response()
    } else if is_htmx_request(request.headers()) {
        (StatusCode::UNAUTHORIZED, [("HX-Redirect", "/auth/login")]).into_response()
    } else if let Some(path) = draft_return_path(request.uri().path()) {
        Redirect::to(&format!("/auth/login?return_to={path}")).into_response()
    } else {
        Redirect::to("/auth/login").into_response()
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::header;

    use super::*;

    const NOTE: &str = "0190d4c0-0000-7000-8000-000000000001";
    const MEDIA: &str = "0190d4c0-0000-7000-8000-000000000002";

    fn response_for(path: &str, htmx: bool) -> Response {
        let mut request = Request::get(path);
        if htmx {
            request = request.header("hx-request", "true");
        }
        unauthenticated_response(&request.body(Body::empty()).unwrap())
    }

    #[test]
    fn media_requests_without_a_session_get_a_plain_401_instead_of_a_login_page() {
        for kind in ["photos", "audio"] {
            let response = response_for(&format!("/notes/{NOTE}/{kind}/{MEDIA}"), false);
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{kind}");
            assert!(response.headers().get(header::LOCATION).is_none(), "{kind}");
            assert!(response.headers().get("HX-Redirect").is_none(), "{kind}");
        }
    }

    #[test]
    fn paths_that_only_look_like_media_are_sent_to_sign_in() {
        for path in [
            format!("/notes/{NOTE}/audio/not-an-id"),
            format!("/notes/not-an-id/photos/{MEDIA}"),
            format!("/notes/{NOTE}/video/{MEDIA}"),
            format!("/notes/{NOTE}"),
        ] {
            let response = response_for(&path, false);
            assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
            assert_eq!(response.headers()[header::LOCATION], "/auth/login", "{path}");
        }
    }

    #[test]
    fn page_requests_without_a_session_return_to_the_note_form_they_came_from() {
        let edit = format!("/notes/{NOTE}/edit");
        let response = response_for(&edit, false);
        assert_eq!(
            response.headers()[header::LOCATION],
            format!("/auth/login?return_to={edit}")
        );
        let response = response_for("/notes/new", false);
        assert_eq!(response.headers()[header::LOCATION], "/auth/login?return_to=/notes/new");

        let response = response_for("/notes", true);
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()["HX-Redirect"], "/auth/login");
    }

    #[test]
    fn a_list_refresh_without_a_session_does_not_leave_the_page() {
        let request = Request::post("/notes")
            .header("hx-request", "true")
            .header("fieldlog-poll", "1")
            .body(Body::empty())
            .unwrap();
        let response = unauthenticated_response(&request);
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(response.headers().get("HX-Redirect").is_none());
    }
}
