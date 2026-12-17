//! Browser sign-in, logout, and account flows end to end against [`TestProvider`] and Postgres,
//! and provider metadata handling against [`TestProvider`] alone.
#![cfg(feature = "local-dev")]

use std::collections::HashMap;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::response::Response;
use fieldlog_web::Language;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::BrowserError;
use super::session::{BROWSER, LOGGED_OUT, RECEIPT, SESSION};
use super::test_provider::{
    CLIENT_ID, ORIGIN, SignInApp, TestProvider, access_token_hash, csrf_of, get, location, pool, post_form, send,
    set_cookie, sign_in_to, signed_in, text,
};

/// A change to the ID token claims the provider issues.
type ClaimsChange = fn(&mut Value);

/// A provider whose metadata names an endpoint on another origin, or omits the token endpoint.
const FOREIGN_ENDPOINTS: [(&str, &str); 4] = [
    ("authorization_endpoint", "http://other.example.test/authorize"),
    ("token_endpoint", "http://other.example.test/token"),
    ("token_endpoint", ""),
    ("jwks_uri", "http://other.example.test/jwks"),
];

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn a_person_signs_in_through_the_provider_and_reaches_the_notebook() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();

    let login = send(&app, get("/auth/login", &[])).await;
    assert_eq!(login.status(), StatusCode::SEE_OTHER);
    let browser = set_cookie(&login, BROWSER).unwrap();
    let authorization = location(&login).to_owned();
    assert!(authorization.starts_with(&format!("{}/authorize?", provider.issuer)));
    let query = query_of(&authorization);
    assert_eq!(query["redirect_uri"], format!("{ORIGIN}/auth/callback"));
    assert_eq!(query["scope"], "openid email");
    assert_eq!(query["ui_locales"], "en");
    assert!(!query.contains_key("prompt"));
    assert!(!query.contains_key("max_age"));

    let callback = provider.authorize(&authorization, &subject, |_| {});
    let signed_in = send(&app, get(&callback, &[&browser])).await;
    assert_eq!(signed_in.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&signed_in), "/notes");
    let session = set_cookie(&signed_in, SESSION).unwrap();
    assert_eq!(set_cookie(&signed_in, BROWSER).unwrap(), format!("{BROWSER}="));
    assert_eq!(set_cookie(&signed_in, LOGGED_OUT).unwrap(), format!("{LOGGED_OUT}="));

    let notes = send(&app, get("/notes", &[&session])).await;
    assert_eq!(notes.status(), StatusCode::OK);
    // The same code cannot complete a second sign-in.
    let replay = send(&app, get(&callback, &[&browser])).await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn sign_in_returns_to_a_note_form_and_asks_for_a_new_login_after_logout() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();

    let request = Request::get("/auth/login?return_to=/notes/new")
        .header(header::COOKIE, format!("{LOGGED_OUT}=1"))
        .header(header::ACCEPT_LANGUAGE, "fi")
        .body(Body::empty())
        .unwrap();
    let login = send(&app, request).await;
    let authorization = location(&login).to_owned();
    let query = query_of(&authorization);
    assert_eq!(query["prompt"], "login");
    assert_eq!(query["ui_locales"], "fi");
    let browser = set_cookie(&login, BROWSER).unwrap();
    let callback = provider.authorize(&authorization, &subject, |_| {});
    let signed_in = send(&app, get(&callback, &[&browser])).await;
    assert_eq!(location(&signed_in), "/notes/new");

    let response = sign_in_to(&app, &provider, &subject, "/auth/login?return_to=/account", |_| {}).await;
    assert_eq!(location(&response), "/notes");
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn callbacks_need_the_login_cookie_matching_state_and_a_code() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();

    let login = send(&app, get("/auth/login", &[])).await;
    let browser = set_cookie(&login, BROWSER).unwrap();
    let callback = provider.authorize(location(&login), &subject, |_| {});
    let without_cookie = send(&app, get(&callback, &[])).await;
    assert_eq!(without_cookie.status(), StatusCode::BAD_REQUEST);
    let (code, _) = callback.split_once("&state=").unwrap();
    let wrong_state = send(&app, get(&format!("{code}&state=other"), &[&browser])).await;
    assert_eq!(wrong_state.status(), StatusCode::BAD_REQUEST);

    let login = send(&app, get("/auth/login", &[])).await;
    let browser = set_cookie(&login, BROWSER).unwrap();
    let state = query_of(location(&login))["state"].clone();
    let without_code = send(&app, get(&format!("/auth/callback?state={state}"), &[&browser])).await;
    assert_eq!(without_code.status(), StatusCode::BAD_REQUEST);
    assert!(text(without_code).await.contains("<html"));
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn id_tokens_must_name_this_client_bind_the_access_token_and_verify_the_email() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let cases: [(ClaimsChange, StatusCode); 7] = [
        (|claims| claims["azp"] = json!("other-client"), StatusCode::BAD_REQUEST),
        (
            |claims| claims["aud"] = json!([CLIENT_ID, "other-client"]),
            StatusCode::BAD_REQUEST,
        ),
        // The OIDC client refuses any audience besides this client, even with a matching `azp`.
        (
            |claims| {
                claims["aud"] = json!([CLIENT_ID, "other-client"]);
                claims["azp"] = json!(CLIENT_ID);
            },
            StatusCode::BAD_REQUEST,
        ),
        (|claims| claims["aud"] = json!([CLIENT_ID]), StatusCode::SEE_OTHER),
        (
            |claims| claims["at_hash"] = json!("AAAAAAAAAAAAAAAAAAAAAA"),
            StatusCode::BAD_REQUEST,
        ),
        (
            |claims| claims["at_hash"] = json!(access_token_hash()),
            StatusCode::SEE_OTHER,
        ),
        (
            |claims| claims["email_verified"] = json!(false),
            StatusCode::BAD_REQUEST,
        ),
    ];
    for (index, (adjust, expected)) in cases.into_iter().enumerate() {
        let response = sign_in_to(&app, &provider, &subject, "/auth/login", adjust).await;
        assert_eq!(response.status(), expected, "case {index}");
    }
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn provider_session_ids_are_kept_up_to_255_bytes() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    for (sid, kept) in [
        ("a".repeat(255), true),
        ("a".repeat(256), false),
        (String::new(), false),
    ] {
        let subject = Uuid::now_v7().to_string();
        let response = sign_in_to(&app, &provider, &subject, "/auth/login", |claims| {
            claims["sid"] = json!(sid);
        })
        .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let stored: Option<String> = sqlx::query_scalar("SELECT provider_id FROM web_sessions WHERE subject = $1")
            .bind(&subject)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored.is_some(), kept, "{} bytes", sid.len());
    }
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn logout_ends_the_session_and_hands_off_to_the_provider() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;
    let csrf = csrf_of(&pool, &subject).await;

    let account = send(&app, get("/account", &[&session])).await;
    assert_eq!(account.status(), StatusCode::OK);
    let page = text(account).await;
    assert!(page.contains(&format!("value=\"{csrf}\"")), "{page}");
    assert!(page.contains("/account\">"), "{page}");

    let forged = send(&app, post_form("/auth/logout", &[&session], "csrf=forged")).await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    let logout = send(&app, post_form("/auth/logout", &[&session], &format!("csrf={csrf}"))).await;
    assert_eq!(logout.status(), StatusCode::OK);
    assert_eq!(set_cookie(&logout, SESSION).unwrap(), format!("{SESSION}="));
    assert_eq!(set_cookie(&logout, LOGGED_OUT).unwrap(), format!("{LOGGED_OUT}=1"));
    let destination = handoff_destination(&text(logout).await);
    assert_eq!(
        destination,
        format!(
            "{}/logout?client_id={CLIENT_ID}&post_logout_redirect_uri=https%3A%2F%2Fapp.example.test%2F&ui_locales=en",
            provider.issuer
        )
    );
    let after = send(&app, get("/notes", &[&session])).await;
    assert_eq!(location(&after), "/auth/login");
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn logout_without_a_provider_end_session_endpoint_shows_the_signed_out_page() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    provider.advertise_end_session(false);
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;
    let csrf = csrf_of(&pool, &subject).await;

    let logout = send(&app, post_form("/auth/logout", &[&session], &format!("csrf={csrf}"))).await;
    assert_eq!(logout.status(), StatusCode::OK);
    assert_eq!(set_cookie(&logout, SESSION).unwrap(), format!("{SESSION}="));
    assert_eq!(set_cookie(&logout, LOGGED_OUT).unwrap(), format!("{LOGGED_OUT}=1"));
    assert!(text(logout).await.contains("Signed out of Fieldlog"));
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn back_channel_logout_ends_sessions_by_provider_session_or_subject() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let first = Uuid::now_v7().to_string();
    let second = Uuid::now_v7().to_string();
    let first_session = signed_in(&app, &provider, &first).await;
    let second_session = signed_in(&app, &provider, &second).await;
    let logout = |claims: &Value| {
        let form = format!("logout_token={}", provider.sign(claims));
        post_form("/auth/backchannel-logout", &[], &form)
    };

    let by_sid = send(
        &app,
        logout(&provider.logout_claims(Some(&format!("sid-{first}")), None)),
    )
    .await;
    assert_eq!(by_sid.status(), StatusCode::OK);
    assert_eq!(by_sid.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        location(&send(&app, get("/notes", &[&first_session])).await),
        "/auth/login"
    );
    assert_eq!(
        send(&app, get("/notes", &[&second_session])).await.status(),
        StatusCode::OK
    );

    let by_subject = send(&app, logout(&provider.logout_claims(None, Some(&second)))).await;
    assert_eq!(by_subject.status(), StatusCode::OK);
    assert_eq!(
        location(&send(&app, get("/notes", &[&second_session])).await),
        "/auth/login"
    );

    let mut wrong_audience = provider.logout_claims(None, Some(&second));
    wrong_audience["aud"] = json!("other-client");
    let mut symmetric = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256);
    symmetric.kid = Some("test-key".to_owned());
    let hs256 = jsonwebtoken::encode(
        &symmetric,
        &provider.logout_claims(None, Some(&second)),
        &jsonwebtoken::EncodingKey::from_secret(b"secret").unwrap(),
    )
    .unwrap();
    for request in [
        logout(&wrong_audience),
        post_form("/auth/backchannel-logout", &[], "logout_token=not-a-token"),
        post_form("/auth/backchannel-logout", &[], &format!("logout_token={hs256}")),
    ] {
        let response = send(&app, request).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(text(response).await, r#"{"error":"invalid_request"}"#);
    }
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn the_language_switch_needs_the_app_origin_and_a_small_body() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;

    let switched = send(&app, post_form("/language", &[], "lang=fi&return_to=/notes")).await;
    assert_eq!(switched.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&switched), "/notes");
    assert!(set_cookie(&switched, fieldlog_web_common::LANGUAGE_COOKIE).is_some_and(|cookie| cookie.ends_with("=fi")));

    let mut cross_origin = post_form("/language", &[], "lang=fi&return_to=/notes");
    cross_origin
        .headers_mut()
        .insert(header::ORIGIN, "https://evil.example.test".parse().unwrap());
    assert_eq!(send(&app, cross_origin).await.status(), StatusCode::FORBIDDEN);

    for (length, expected) in [
        (32 * 1024, StatusCode::SEE_OTHER),
        (32 * 1024 + 1, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let mut form = String::from("lang=fi&return_to=/notes&padding=");
        form.push_str(&"a".repeat(length - form.len()));
        let response = send(&app, post_form("/language", &[], &form)).await;
        assert_eq!(response.status(), expected, "{length} bytes");
    }
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn only_the_configured_host_reaches_the_notebook_and_marketing_pages_see_the_session() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;

    let mut other_host = get("/notes", &[&session]);
    other_host
        .headers_mut()
        .insert(header::HOST, "other.example.test".parse().unwrap());
    assert_eq!(send(&app, other_host).await.status(), StatusCode::NOT_FOUND);

    let signed_out_terms = text(send(&app, get("/terms/", &[])).await).await;
    let signed_in_terms = text(send(&app, get("/terms/", &[&session])).await).await;
    assert!(!signed_out_terms.contains("<a href=\"/notes\">"));
    assert!(signed_in_terms.contains("<a href=\"/notes\">"));
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn account_deletion_needs_a_fresh_reauthentication_and_leaves_a_receipt() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;
    let csrf = csrf_of(&pool, &subject).await;

    let entry = send(&app, get("/account/delete", &[])).await;
    assert_eq!(entry.status(), StatusCode::OK);
    assert!(text(entry).await.contains("href=\"/account\""));
    let stale = send(&app, get("/account/delete/confirm", &[&session])).await;
    assert_eq!(location(&stale), "/account");
    let early = send(
        &app,
        post_form("/account/delete/confirm", &[&session], &format!("csrf={csrf}")),
    )
    .await;
    assert_eq!(early.status(), StatusCode::FORBIDDEN);
    let forged = send(&app, post_form("/account/delete/reauth", &[&session], "csrf=forged")).await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);

    // A login older than five minutes, or by someone else, does not count as reauthentication.
    let old_login = reauthenticate(&app, &provider, &session, &csrf, &subject, |claims| {
        claims["auth_time"] = json!(super::unix_seconds().unwrap().checked_sub(301).unwrap());
    })
    .await;
    assert_eq!(old_login.status(), StatusCode::BAD_REQUEST);
    let other_person = Uuid::now_v7().to_string();
    let wrong_person = reauthenticate(&app, &provider, &session, &csrf, &other_person, |_| {}).await;
    assert_eq!(wrong_person.status(), StatusCode::BAD_REQUEST);
    let fresh = reauthenticate(&app, &provider, &session, &csrf, &subject, |_| {}).await;
    assert_eq!(fresh.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&fresh), "/account/delete/confirm");
    assert_eq!(set_cookie(&fresh, BROWSER).unwrap(), format!("{BROWSER}="));

    let confirm = send(&app, get("/account/delete/confirm", &[&session])).await;
    assert_eq!(confirm.status(), StatusCode::OK);
    assert!(text(confirm).await.contains(&format!("value=\"{csrf}\"")));
    let forged = send(&app, post_form("/account/delete/confirm", &[&session], "csrf=forged")).await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    let deleted = send(
        &app,
        post_form("/account/delete/confirm", &[&session], &format!("csrf={csrf}")),
    )
    .await;
    assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&deleted), "/account/delete/status");
    assert_eq!(set_cookie(&deleted, SESSION).unwrap(), format!("{SESSION}="));
    let receipt = set_cookie(&deleted, RECEIPT).unwrap();

    let status = send(&app, get("/account/delete/status", &[&receipt])).await;
    assert_eq!(status.status(), StatusCode::OK);
    let missing = send(&app, get("/account/delete/status", &[])).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let unknown = format!("{RECEIPT}={}", "a".repeat(43));
    assert_eq!(
        send(&app, get("/account/delete/status", &[&unknown])).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(location(&send(&app, get("/notes", &[&session])).await), "/auth/login");
    let again = sign_in_to(&app, &provider, &subject, "/auth/login", |_| {}).await;
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn background_media_and_list_refreshes_do_not_keep_an_idle_session_alive() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;
    let idle_for = || async {
        sqlx::query_scalar::<_, f64>(
            "SELECT extract(epoch FROM now() - last_seen)::float8 FROM web_sessions WHERE subject = $1",
        )
        .bind(&subject)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    sqlx::query("UPDATE web_sessions SET last_seen = now() - interval '10 minutes' WHERE subject = $1")
        .bind(&subject)
        .execute(&pool)
        .await
        .unwrap();

    let photo = format!("/notes/{}/photos/{}", Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        send(&app, get(&photo, &[&session])).await.status(),
        StatusCode::NOT_FOUND
    );
    assert!(idle_for().await >= 599.0);
    let mut refresh = post_form("/notes", &[&session], "");
    refresh
        .headers_mut()
        .insert("hx-request", HeaderValue::from_static("true"));
    refresh
        .headers_mut()
        .insert("fieldlog-poll", HeaderValue::from_static("1"));
    assert_eq!(send(&app, refresh).await.status(), StatusCode::OK);
    assert!(idle_for().await >= 599.0);
    assert_eq!(send(&app, get("/notes", &[&session])).await.status(), StatusCode::OK);
    assert!(idle_for().await < 60.0);
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn active_sessions_end_8_hours_after_sign_in() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let app = provider.app(&pool, &photos).await.router;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;
    let signed_in_ago = |age: &'static str| {
        sqlx::query("UPDATE web_sessions SET created_at = now() - $2::interval, last_seen = now() WHERE subject = $1")
            .bind(&subject)
            .bind(age)
            .execute(&pool)
    };
    signed_in_ago("7 hours 59 minutes").await.unwrap();
    assert_eq!(send(&app, get("/notes", &[&session])).await.status(), StatusCode::OK);
    signed_in_ago("8 hours 1 minute").await.unwrap();
    assert_ne!(send(&app, get("/notes", &[&session])).await.status(), StatusCode::OK);
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn creating_a_note_uses_a_read_slot_and_other_writes_use_write_slots() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let SignInApp { router: app, admission } = provider.app(&pool, &photos).await;
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app, &provider, &subject).await;
    let account: Uuid = sqlx::query_scalar("SELECT account_id FROM web_sessions WHERE subject = $1")
        .bind(&subject)
        .fetch_one(&pool)
        .await
        .unwrap();
    let write = || post_form("/account/delete/reauth", &[&session], "csrf=forged");
    let create = || post_form("/notes", &[&session], "csrf=forged");

    let writes = [
        admission.admit(account, true).unwrap(),
        admission.admit(account, true).unwrap(),
    ];
    assert_eq!(send(&app, write()).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send(&app, create()).await.status(), StatusCode::OK);
    assert_eq!(send(&app, get("/notes", &[&session])).await.status(), StatusCode::OK);
    drop(writes);

    let reads: Vec<_> = (0..8).map(|_| admission.admit(account, false).unwrap()).collect();
    assert_eq!(
        send(&app, get("/notes", &[&session])).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(send(&app, create()).await.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(send(&app, write()).await.status(), StatusCode::FORBIDDEN);
    drop(reads);
}

#[tokio::test]
async fn provider_metadata_is_reused_for_fifteen_minutes() {
    let provider = TestProvider::start().await;
    let state = provider.state();
    state.provider(None).await.unwrap();
    state.provider(None).await.unwrap();
    assert_eq!(provider.discovery_requests(), 1);
    state.provider.age_by(Duration::from_mins(14)).await;
    state.provider(Some("test-key")).await.unwrap();
    assert_eq!(provider.discovery_requests(), 1);
    state.provider.age_by(Duration::from_mins(1)).await;
    state.provider(None).await.unwrap();
    assert_eq!(provider.discovery_requests(), 2);
}

#[tokio::test]
async fn an_unknown_key_refreshes_metadata_at_most_every_thirty_seconds() {
    let provider = TestProvider::start().await;
    let state = provider.state();
    state.provider(Some("test-key")).await.unwrap();
    state.provider(Some("rotated-key")).await.unwrap();
    assert_eq!(provider.discovery_requests(), 1);
    state.provider.age_by(Duration::from_secs(30)).await;
    state.provider(Some("rotated-key")).await.unwrap();
    assert_eq!(provider.discovery_requests(), 2);
    state.provider(Some("test-key")).await.unwrap();
    assert_eq!(provider.discovery_requests(), 2);
}

#[tokio::test]
async fn a_failing_discovery_document_makes_sign_in_unavailable() {
    let provider = TestProvider::start().await;
    provider.set_discovery_available(false);
    assert!(matches!(
        provider.state().provider(None).await,
        Err(BrowserError::Unavailable)
    ));
}

#[tokio::test]
async fn provider_endpoints_must_stay_on_the_issuer_origin() {
    let photos = tempfile::tempdir().unwrap();
    let pool = unused_pool();
    let provider = TestProvider::start().await;
    assert!(provider.try_router(&pool, &photos).await.is_ok());
    for (field, value) in FOREIGN_ENDPOINTS {
        let provider = TestProvider::start().await;
        let value = if value.is_empty() { Value::Null } else { json!(value) };
        provider.override_discovery(field, value);
        assert!(provider.try_router(&pool, &photos).await.is_err(), "{field}");
    }
}

#[tokio::test]
async fn provider_responses_are_read_up_to_256_kib() {
    let photos = tempfile::tempdir().unwrap();
    let pool = unused_pool();
    for (length, accepted) in [(262_144, true), (262_145, false)] {
        let provider = TestProvider::start().await;
        provider.pad_discovery_to(length);
        assert_eq!(
            provider.try_router(&pool, &photos).await.is_ok(),
            accepted,
            "{length} bytes"
        );
    }
}

#[tokio::test]
async fn provider_pages_on_the_app_origin_are_plain_redirects() {
    let provider = TestProvider::start().await;
    let state = provider.state();
    let same_origin = url::Url::parse(&format!("{ORIGIN}/account")).unwrap();
    let redirect = super::provider_redirect(&state, &same_origin, Language::En);
    assert_eq!(redirect.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&redirect), "https://app.example.test/account");
    let external = url::Url::parse(&format!("{}/logout", provider.issuer)).unwrap();
    let handoff = super::provider_redirect(&state, &external, Language::En);
    assert_eq!(handoff.status(), StatusCode::OK);
    assert_eq!(handoff_destination(&text(handoff).await), external.as_str());
}

/// A pool that never connects, for routers whose tests stop before any query.
fn unused_pool() -> PgPool {
    PgPool::connect_lazy("postgres://fieldlog@127.0.0.1:1/unused").unwrap()
}

/// Ask to reauthenticate from the account page, sign in at the provider as `subject`, and return the callback response.
async fn reauthenticate(
    app: &Router,
    provider: &TestProvider,
    session: &str,
    csrf: &str,
    subject: &str,
    adjust: impl FnOnce(&mut Value),
) -> Response {
    let handoff = send(
        app,
        post_form("/account/delete/reauth", &[session], &format!("csrf={csrf}")),
    )
    .await;
    assert_eq!(handoff.status(), StatusCode::OK);
    let browser = set_cookie(&handoff, BROWSER).unwrap();
    let authorization = handoff_destination(&text(handoff).await);
    let query = query_of(&authorization);
    assert_eq!(query["prompt"], "login");
    assert_eq!(query["max_age"], "0");
    let callback = provider.authorize(&authorization, subject, adjust);
    send(app, get(&callback, &[session, &browser])).await
}

/// The query parameters of `url`.
fn query_of(url: &str) -> HashMap<String, String> {
    url::Url::parse(url).unwrap().query_pairs().into_owned().collect()
}

/// The external address a provider handoff page links to, with HTML escapes undone.
fn handoff_destination(html: &str) -> String {
    let (_, rest) = html.split_once("rel=\"noreferrer\" href=\"").unwrap();
    let (escaped, _) = rest.split_once('"').unwrap();
    escaped
        .replace("&#x2f;", "/")
        .replace("&#47;", "/")
        .replace("&#61;", "=")
        .replace("&#38;", "&")
        .replace("&amp;", "&")
}
