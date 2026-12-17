//! Authenticated account, reauthentication, and account deletion handlers.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use fieldlog_web::{Language, StatusPage};

use crate::db;

use super::session::{
    RECEIPT, SESSION, Session, config_origin, cookie, digest, random_secret, valid_form, with_cookie,
};
use super::{BrowserError, BrowserState, CsrfForm, LoginMode, start_login};

pub(super) async fn account(
    State(state): State<BrowserState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
) -> Response {
    fieldlog_web::account_page(
        &session.csrf,
        state.config.profile.as_ref().map(url::Url::as_str),
        Language::from_headers(&headers),
    )
}

pub(super) async fn deletion_entry(headers: HeaderMap) -> Response {
    fieldlog_web::deletion_entry(Language::from_headers(&headers))
}

pub(super) async fn reauth(
    State(state): State<BrowserState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    start_reauth(&state, &session, &headers, &form.csrf, "/account/delete/confirm").await
}

pub(super) async fn confirm_deletion(Extension(session): Extension<Session>, headers: HeaderMap) -> Response {
    if session.fresh {
        fieldlog_web::confirm_deletion(&session.csrf, Language::from_headers(&headers))
    } else {
        Redirect::to("/account").into_response()
    }
}

pub(super) async fn delete_account(
    State(state): State<BrowserState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let lang = Language::from_headers(&headers);
    complete_delete_account(&state, &session, &headers, &form)
        .await
        .unwrap_or_else(|error| error.into_localized_response(lang))
}

pub(super) async fn deletion_status(State(state): State<BrowserState>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    let Some(token) = cookie(&headers, RECEIPT) else {
        return fieldlog_web::status_page(StatusPage::DeletionStatusMissing, lang);
    };
    match db::deletion_status(&state.pool, &digest(token)).await {
        Ok(Some(pending)) => fieldlog_web::deletion_status(pending, lang),
        Ok(None) => fieldlog_web::status_page(StatusPage::DeletionStatusMissing, lang),
        Err(error) => BrowserError::from(error).into_localized_response(lang),
    }
}

async fn start_reauth(
    state: &BrowserState,
    session: &Session,
    headers: &HeaderMap,
    csrf: &str,
    destination: &str,
) -> Response {
    let lang = Language::from_headers(headers);
    if !valid_form(headers, &config_origin(state), session, csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(token) = cookie(headers, SESSION) else {
        return BrowserError::Invalid.into_localized_response(lang);
    };
    let session_hash = digest(token);
    start_login(
        state,
        LoginMode::Reauth {
            session_hash: &session_hash,
            destination,
        },
        lang,
    )
    .await
    .unwrap_or_else(|error| error.into_localized_response(lang))
}

async fn complete_delete_account(
    state: &BrowserState,
    session: &Session,
    headers: &HeaderMap,
    form: &CsrfForm,
) -> Result<Response, BrowserError> {
    if !session.fresh || !valid_form(headers, &config_origin(state), session, &form.csrf) {
        return Ok(StatusCode::FORBIDDEN.into_response());
    }
    let receipt = random_secret()?;
    if !db::delete_account(
        &state.pool,
        &session.issuer,
        &session.subject,
        &digest(&receipt),
        db::ReceiptKind::Browser,
    )
    .await?
    {
        return Err(BrowserError::Invalid);
    }
    state.photo_delete_notify.notify_one();
    let response = with_cookie(Redirect::to("/account/delete/status").into_response(), SESSION, "", 0)?;
    with_cookie(response, RECEIPT, &receipt, 86_400)
}
