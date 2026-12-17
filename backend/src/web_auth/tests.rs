#[cfg(feature = "local-dev")]
use std::fmt::Write as _;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
#[cfg(feature = "local-dev")]
use sha2::{Digest, Sha256};
#[cfg(feature = "local-dev")]
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

#[cfg(feature = "local-dev")]
use crate::db::{self, MediaId};

use super::oidc::OidcHttp;
use super::oidc::{LOGIN_CONCURRENCY, is_fresh, is_throttled, provider_session, validate_logout_token};
use super::session::{LOGGED_OUT, draft_return_path, private_headers};
#[cfg(feature = "local-dev")]
use super::session::{authenticate, config_origin, digest, issue_session};
use super::*;

#[test]
fn browser_sessions_require_verified_email() {
    for (claims, admitted) in [
        (serde_json::json!({}), false),
        (serde_json::json!({"email_verified":false}), false),
        (serde_json::json!({"email_verified":true}), true),
    ] {
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        assert_eq!(
            provider_session(&format!("header.{payload}.signature")).is_ok(),
            admitted
        );
    }
}

#[test]
fn backchannel_logout_normalizes_empty_sid_and_rejects_invalid_tokens() {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref()).unwrap();
    let public = key_pair.public_key().as_ref();
    let x = URL_SAFE_NO_PAD.encode(&public[1..33]);
    let y = URL_SAFE_NO_PAD.encode(&public[33..65]);
    let jwks: JwkSet = serde_json::from_value(serde_json::json!({
        "keys": [{ "kty": "EC", "crv": "P-256", "alg": "ES256", "kid": "k1", "use": "sig", "x": x, "y": y }]
    }))
    .unwrap();
    let encoding = EncodingKey::from_ec_der(pkcs8.as_ref());
    let config = WebConfig {
        origin: "https://app.example.test".parse().unwrap(),
        issuer: openidconnect::IssuerUrl::new("https://id.example.test".into()).unwrap(),
        profile: Some("https://id.example.test/account".parse().unwrap()),
        client_id: "fieldlog-web".into(),
        client_secret: "test".into(),
        timeout: Duration::from_secs(5),
        #[cfg(feature = "local-dev")]
        development_ca: None,
    };
    let now = 1_750_000_000_u64;
    let sign = |claims: serde_json::Value| {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some("k1".into());
        encode(&header, &claims, &encoding).unwrap()
    };

    let valid = sign(serde_json::json!({
        "iss": "https://id.example.test",
        "aud": "fieldlog-web",
        "iat": now,
        "jti": "j1",
        "sid": "",
        "sub": "user-1",
        "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
    }));
    let parsed = validate_logout_token(&valid, Algorithm::ES256, "k1", &jwks, &config, now).unwrap();
    assert_eq!(parsed.sid, None);
    assert_eq!(parsed.sub.as_deref(), Some("user-1"));

    for (iat, azp) in [(now + 30, "fieldlog-web"), (now - 300, "fieldlog-web")] {
        let token = sign(serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "azp": azp, "iat": iat, "jti": "j6",
            "sub": "user-1",
            "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
        }));
        let verified = validate_logout_token(&token, Algorithm::ES256, "k1", &jwks, &config, now).unwrap();
        assert_eq!(verified.issued, i64::try_from(iat).unwrap());
    }

    for invalid in [
        serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "iat": now + 31, "jti": "j7",
            "sub": "user-1",
            "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
        }),
        serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "azp": "other-client", "iat": now, "jti": "j8",
            "sub": "user-1",
            "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
        }),
        serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "iat": now, "jti": "j2",
            "nonce": "forbidden", "sub": "user-1",
            "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
        }),
        serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "iat": now - 301, "jti": "j3",
            "sub": "user-1",
            "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
        }),
        serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "iat": now, "jti": "j4",
            "sid": "", "sub": "",
            "events": { "http://schemas.openid.net/event/backchannel-logout": {} }
        }),
        serde_json::json!({
            "iss": "https://id.example.test", "aud": "fieldlog-web", "iat": now, "jti": "j5",
            "sub": "user-1", "events": {}
        }),
    ] {
        let token = sign(invalid);
        assert!(validate_logout_token(&token, Algorithm::ES256, "k1", &jwks, &config, now).is_err());
    }
}

#[tokio::test]
async fn private_headers_preserves_static_asset_cache_control() {
    let app = Router::new()
        .route("/dynamic", get(|| async { "ok" }))
        .merge(fieldlog_web::notebook_assets())
        .layer(middleware::from_fn(private_headers));

    let asset = app
        .clone()
        .oneshot(Request::get("/static/app.css").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(asset.headers()[header::CACHE_CONTROL], "public, no-cache");

    let dynamic = app
        .oneshot(Request::get("/dynamic").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(dynamic.headers()[header::CACHE_CONTROL], "no-store");
}

#[test]
fn login_budget_allows_concurrent_sign_ins_beyond_write_slot_cap() {
    let budget = LoginBudget::default();
    let permits: Vec<_> = (0..LOGIN_CONCURRENCY).map(|_| budget.admit().unwrap()).collect();
    assert!(budget.admit().is_err());
    drop(permits);
    assert!(budget.admit().is_ok());
}

#[tokio::test(start_paused = true)]
async fn login_budget_admits_240_sign_ins_a_minute() {
    let budget = LoginBudget::default();
    for _ in 0..240 {
        drop(budget.admit().unwrap());
    }
    assert!(matches!(budget.admit(), Err(BrowserError::Busy)));
    tokio::time::advance(Duration::from_millis(59_999)).await;
    assert!(matches!(budget.admit(), Err(BrowserError::Busy)));
    tokio::time::advance(Duration::from_millis(1)).await;
    drop(budget.admit().unwrap());
}

#[test]
fn provider_metadata_is_fresh_for_fifteen_minutes_and_refetched_at_most_every_thirty_seconds() {
    assert!(is_fresh(Duration::from_nanos(899_999_999_999)));
    assert!(!is_fresh(Duration::from_mins(15)));
    assert!(is_throttled(Duration::from_nanos(29_999_999_999)));
    assert!(!is_throttled(Duration::from_secs(30)));
}

#[test]
fn the_provider_client_only_calls_clean_urls_on_the_issuer_origin() {
    let http = OidcHttp {
        client: reqwest::Client::new(),
        origin: url::Url::parse("https://id.example.test").unwrap().origin(),
    };
    for (url, allowed) in [
        ("https://id.example.test/token", true),
        ("https://id.example.test:443/jwks", true),
        ("https://other.example.test/token", false),
        ("http://id.example.test/token", false),
        ("https://id.example.test:8443/token", false),
        ("https://user@id.example.test/token", false),
        ("https://id.example.test/token?client=1", false),
        ("https://id.example.test/token#fragment", false),
    ] {
        assert_eq!(http.allows(&url::Url::parse(url).unwrap()), allowed, "{url}");
    }
}

#[test]
fn has_cookie_matches_exact_logged_out_marker() {
    let mut headers = HeaderMap::new();
    assert!(!has_cookie(&headers, LOGGED_OUT, "1"));
    headers.insert(
        header::COOKIE,
        HeaderValue::from_static("other=abc; __Host-fieldlog-logged-out=1"),
    );
    assert!(has_cookie(&headers, LOGGED_OUT, "1"));
    assert!(!has_cookie(&headers, LOGGED_OUT, "0"));
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
#[expect(
    clippy::too_many_lines,
    reason = "one end-to-end fixture covers both accounts, restart and edit recovery"
)]
async fn private_notebook_isolation_persistence_and_conflicts() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let alice = Uuid::now_v7().to_string();
    let bob = Uuid::now_v7().to_string();
    let alice_id = db::account_for_identity(&pool, issuer, &alice).await.unwrap().unwrap();
    let note_id = Uuid::now_v7();
    sqlx::query("INSERT INTO entries (id, owner_id, title, latitude, longitude) VALUES ($1, $2, 'seed % note', 1, 2)")
        .bind(note_id)
        .bind(alice_id)
        .execute(&pool)
        .await
        .unwrap();
    let photo_dir = tempfile::tempdir().unwrap();
    let photo_store = Arc::new(crate::photo_store::PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let photo_key = crate::photo_store::PhotoStore::new_object_key(crate::photo_store::ObjectKind::Photo);
    let photo_bytes = b"\xff\xd8\xff\xd9";
    photo_store.put(&photo_key, photo_bytes).await.unwrap();
    let photo_digest = Sha256::digest(photo_bytes);
    let photo_id = Uuid::now_v7();
    sqlx::query("INSERT INTO entry_photos (id, entry_id, position, object_key, byte_size, sha256) VALUES ($1, $2, 0, $3, $4, $5)")
        .bind(photo_id)
        .bind(note_id)
        .bind(&photo_key)
        .bind(i32::try_from(photo_bytes.len()).unwrap())
        .bind(photo_digest.as_slice())
        .execute(&pool)
        .await
        .unwrap();
    let mut tokens = Vec::new();
    for subject in [&alice, &bob] {
        let response = issue_session(&pool, issuer, subject, None, &HeaderMap::new(), "/notes")
            .await
            .unwrap();
        let set_cookie = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap();
        assert!(set_cookie.contains("; HttpOnly; Secure; SameSite=Lax"));
        tokens.push(set_cookie.split(';').next().unwrap().to_owned());
    }
    let make_app = || owned_app(&pool, &photo_store);
    let app = make_app();
    let get = |path: String, token: &str| {
        Request::builder()
            .uri(path)
            .header(header::HOST, "app.example.test")
            .header(header::COOKIE, token)
            .body(Body::empty())
            .unwrap()
    };
    let photo = format!("/notes/{note_id}/photos/{photo_id}");
    let response = app.clone().oneshot(get(photo.clone(), "")).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        app.clone()
            .oneshot(get(photo.clone(), &tokens[1]))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        make_app().oneshot(get(photo, &tokens[0])).await.unwrap().headers()[header::CONTENT_TYPE],
        "image/jpeg"
    );
    let search = app
        .clone()
        .oneshot(
            Request::post("/notes")
                .header(header::COOKIE, &tokens[0])
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("q=%25"))
                .unwrap(),
        )
        .await
        .unwrap();
    let html = to_bytes(search.into_body(), 64 * 1024).await.unwrap();
    assert!(std::str::from_utf8(&html).unwrap().contains("seed % note"));
    let csrf: String = sqlx::query_scalar("SELECT csrf FROM web_sessions WHERE account_id = $1")
        .bind(alice_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let edit_path = format!("/notes/{note_id}/edit");
    let save = |csrf: &str| {
        let fields = [
            ("csrf", csrf),
            ("revision", "1"),
            ("title", "New"),
            ("note", "Draft"),
            ("latitude", "1"),
            ("longitude", "2"),
        ];
        multipart_post(&edit_path, &tokens[0], &fields, None)
    };
    assert_eq!(
        app.clone().oneshot(save("wrong")).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.clone().oneshot(save(&csrf)).await.unwrap().status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        app.clone().oneshot(save(&csrf)).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let updated = db::get_entry(&pool, alice_id, note_id).await.unwrap().unwrap();
    assert!(updated.location.is_some() && !updated.photos.is_empty());
    let bob_csrf: String = sqlx::query_scalar("SELECT csrf FROM web_sessions WHERE issuer = $1 AND subject = $2")
        .bind(issuer)
        .bind(&bob)
        .fetch_one(&pool)
        .await
        .unwrap();
    let delete = |token: &str, csrf: &str| {
        Request::builder()
            .method("POST")
            .uri(format!("/notes/{note_id}/delete"))
            .header(header::HOST, "app.example.test")
            .header(header::ORIGIN, "https://app.example.test")
            .header(header::COOKIE, token)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf={csrf}")))
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(get(format!("/notes/{note_id}/delete"), &tokens[1]))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.clone().oneshot(delete(&tokens[0], "wrong")).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.clone()
            .oneshot(delete(&tokens[1], &bob_csrf))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let deleted = app.clone().oneshot(delete(&tokens[0], &csrf)).await.unwrap();
    assert_eq!(deleted.status(), StatusCode::SEE_OTHER);
    assert_eq!(deleted.headers()[header::LOCATION], format!("/notes?deleted={note_id}"));
    assert!(db::get_entry(&pool, alice_id, note_id).await.unwrap().is_none());
    assert!(
        db::get_entry_object_ref(&pool, alice_id, note_id, MediaId::Photo(photo_id))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        app.clone().oneshot(delete(&tokens[0], &csrf)).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    db::delete_account(&pool, issuer, &alice, &digest(&alice), db::ReceiptKind::Browser)
        .await
        .unwrap();
    assert_eq!(
        app.oneshot(get("/notes".into(), &tokens[0])).await.unwrap().status(),
        StatusCode::SEE_OTHER
    );
    assert!(db::account_for_identity(&pool, issuer, &alice).await.unwrap().is_none());
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn a_resubmitted_new_note_form_creates_one_note() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let subject = Uuid::now_v7().to_string();
    let account = db::account_for_identity(&pool, issuer, &subject)
        .await
        .unwrap()
        .unwrap();
    let photo_dir = tempfile::tempdir().unwrap();
    let photo_store = Arc::new(crate::photo_store::PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let app = owned_app(&pool, &photo_store);
    let (token, csrf) = signed_in(&pool, issuer, &subject).await;

    let form = app
        .clone()
        .oneshot(get_with_cookie("/notes/new", &token))
        .await
        .unwrap();
    let html = String::from_utf8(to_bytes(form.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    let request_id = html
        .split_once(r#"name="request_id" value=""#)
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(id, _)| id.to_owned())
        .expect("the form carries a request id");
    Uuid::parse_str(&request_id).unwrap();

    let fields = [
        ("csrf", csrf.as_str()),
        ("request_id", request_id.as_str()),
        ("title", "Heron"),
    ];
    let first = app
        .clone()
        .oneshot(multipart_post("/notes/new", &token, &fields, None))
        .await
        .unwrap();
    let second = app
        .clone()
        .oneshot(multipart_post("/notes/new", &token, &fields, None))
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::SEE_OTHER);
    assert_eq!(second.status(), StatusCode::SEE_OTHER);
    assert_eq!(first.headers()[header::LOCATION], second.headers()[header::LOCATION]);
    assert_eq!(db::list_entries(&pool, account).await.unwrap().len(), 1);

    // A changed form under the same id is a different note, so it gets a fresh form instead of a replay.
    let changed = [
        ("csrf", csrf.as_str()),
        ("request_id", request_id.as_str()),
        ("title", "Egret"),
    ];
    let response = app
        .clone()
        .oneshot(multipart_post("/notes/new", &token, &changed, None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = String::from_utf8(to_bytes(response.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains(r#"value="Egret""#));
    assert!(!html.contains(&request_id));
    assert_eq!(db::list_entries(&pool, account).await.unwrap().len(), 1);

    let unreadable = [
        ("csrf", csrf.as_str()),
        ("request_id", &Uuid::now_v7().to_string()),
        ("title", "Bittern"),
    ];
    let response = app
        .clone()
        .oneshot(multipart_post("/notes/new", &token, &unreadable, Some(b"not a jpeg")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = String::from_utf8(to_bytes(response.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains("Photo must be a valid JPEG image"));
    assert!(html.contains(r#"value="Bittern""#));
    assert_eq!(db::list_entries(&pool, account).await.unwrap().len(), 1);
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
#[expect(
    clippy::too_many_lines,
    reason = "one note goes through replace, conflict, remove, and invalid-photo edits"
)]
async fn web_edits_keep_add_or_remove_photos_and_change_the_location() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let subject = Uuid::now_v7().to_string();
    let account = db::account_for_identity(&pool, issuer, &subject)
        .await
        .unwrap()
        .unwrap();
    let photo_dir = tempfile::tempdir().unwrap();
    let photo_store = Arc::new(crate::photo_store::PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let app = owned_app(&pool, &photo_store);
    let (token, csrf) = signed_in(&pool, issuer, &subject).await;
    let red: &[u8] = include_bytes!("../../tests/fixtures/photos/red.jpg");
    let blue: &[u8] = include_bytes!("../../tests/fixtures/photos/blue-progressive.jpg");

    let created = app
        .clone()
        .oneshot(multipart_post(
            "/notes/new",
            &token,
            &[("csrf", &csrf), ("title", "Heron")],
            Some(red),
        ))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let id = db::list_entries(&pool, account).await.unwrap()[0].id;
    let path = format!("/notes/{id}/edit");
    // The object key of the note's first photo, if it has one.
    let photo_key = || async {
        let entry = db::get_entry(&pool, account, id).await.unwrap().unwrap();
        let first = entry.photos.first()?.id;
        db::get_entry_object_ref(&pool, account, id, MediaId::Photo(first))
            .await
            .unwrap()
            .map(|photo| photo.object_key)
    };
    let first_key = photo_key().await.unwrap();

    // Replacing the photo and adding a location go through the revision check.
    let replaced = app
        .clone()
        .oneshot(multipart_post(
            &path,
            &token,
            &[
                ("csrf", &csrf),
                ("revision", "1"),
                ("photos_listed", "true"),
                ("title", "Heron"),
                ("note", ""),
                ("latitude", "60.125"),
                ("longitude", "24.9375"),
            ],
            Some(blue),
        ))
        .await
        .unwrap();
    assert_eq!(replaced.status(), StatusCode::SEE_OTHER);
    let entry = db::get_entry(&pool, account, id).await.unwrap().unwrap();
    assert_eq!(entry.revision, 2);
    assert_eq!(entry.photos.len(), 1);
    assert_eq!(
        entry.location.map(|location| (location.latitude, location.longitude)),
        Some((60.125, 24.9375))
    );
    assert_ne!(photo_key().await.unwrap(), first_key);
    let blue_id = entry.photos[0].id;

    // A kept photo stays first and a new one follows it.
    let added = app
        .clone()
        .oneshot(multipart_post(
            &path,
            &token,
            &[
                ("csrf", &csrf),
                ("revision", "2"),
                ("title", "Heron"),
                ("photos_listed", "true"),
                ("keep_photo", &blue_id.to_string()),
            ],
            Some(red),
        ))
        .await
        .unwrap();
    assert_eq!(added.status(), StatusCode::SEE_OTHER);
    let entry = db::get_entry(&pool, account, id).await.unwrap().unwrap();
    assert_eq!(entry.photos.len(), 2);
    assert_eq!(entry.photos[0].id, blue_id);
    let red_id = entry.photos[1].id;

    // More photos than a note holds show the form again with the submitted text.
    let too_many = app
        .clone()
        .oneshot(multipart_post(
            &path,
            &token,
            &[
                ("csrf", &csrf),
                ("revision", "3"),
                ("title", "Too many"),
                ("photos_listed", "true"),
                ("keep_photo", &blue_id.to_string()),
                ("keep_photo", &red_id.to_string()),
                ("keep_photo", &blue_id.to_string()),
                ("keep_photo", &red_id.to_string()),
            ],
            Some(red),
        ))
        .await
        .unwrap();
    assert_eq!(too_many.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = String::from_utf8(to_bytes(too_many.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains(r#"value="Too many""#));
    assert!(html.contains("at most 4 different photos"));
    assert_eq!(
        db::get_entry(&pool, account, id).await.unwrap().unwrap().photos.len(),
        2
    );

    // A stale revision keeps the saved note and shows the conflict.
    let stale = app
        .clone()
        .oneshot(multipart_post(
            &path,
            &token,
            &[
                ("csrf", &csrf),
                ("revision", "1"),
                ("title", "Stale"),
                ("photos_listed", "true"),
            ],
            None,
        ))
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(
        db::get_entry(&pool, account, id).await.unwrap().unwrap().photos.len(),
        2
    );

    // Removing the photo and clearing the location.
    let removed = app
        .clone()
        .oneshot(multipart_post(
            &path,
            &token,
            &[
                ("csrf", &csrf),
                ("revision", "3"),
                ("title", "Heron"),
                ("latitude", ""),
                ("longitude", ""),
                ("photos_listed", "true"),
            ],
            None,
        ))
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::SEE_OTHER);
    let entry = db::get_entry(&pool, account, id).await.unwrap().unwrap();
    assert!(entry.photos.is_empty() && entry.location.is_none());
    assert_eq!(photo_key().await, None);

    // An invalid photo shows the form again with the submitted text.
    let invalid = app
        .clone()
        .oneshot(multipart_post(
            &path,
            &token,
            &[("csrf", &csrf), ("revision", "4"), ("title", "Kept text")],
            Some(b"not a jpeg"),
        ))
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let html = String::from_utf8(to_bytes(invalid.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains(r#"value="Kept text""#));
    assert_eq!(db::get_entry(&pool, account, id).await.unwrap().unwrap().revision, 4);
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn web_edits_play_and_remove_the_audio_clip() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let subject = Uuid::now_v7().to_string();
    let account = db::account_for_identity(&pool, issuer, &subject)
        .await
        .unwrap()
        .unwrap();
    let object_dir = tempfile::tempdir().unwrap();
    let object_store = Arc::new(crate::photo_store::PhotoStore::local_dir(object_dir.path().to_path_buf()).unwrap());
    let app = owned_app(&pool, &object_store);
    let (token, csrf) = signed_in(&pool, issuer, &subject).await;
    let clip: &[u8] = include_bytes!("../../../crates/api-types/tests/fixtures/audio/two-seconds.m4a");
    let notify = Arc::new(Notify::new());
    let storage = crate::entry_storage::NoteStorage {
        pool: &pool,
        photos: &object_store,
        photo_delete_notify: &notify,
    };
    let media = crate::entry_storage::EntryMedia {
        photos: Vec::new(),
        audio: Some(crate::entry_storage::validate_audio(clip.to_vec()).unwrap()),
    };
    let entry =
        crate::entry_storage::write_create(storage, account, &api_types::NewEntry::new("Wren".into(), None), &media)
            .await
            .unwrap();
    let audio = entry.audio.unwrap();
    let audio_path = format!("/notes/{}/audio/{}", entry.id, audio.id);

    let page = app
        .clone()
        .oneshot(get_with_cookie(&format!("/notes/{}", entry.id), &token))
        .await
        .unwrap();
    let html = String::from_utf8(to_bytes(page.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains(&format!(r#"src="{audio_path}""#)));
    let mut ranged = get_with_cookie(&audio_path, &token);
    ranged
        .headers_mut()
        .insert(header::RANGE, HeaderValue::from_static("bytes=0-7"));
    let played = app.clone().oneshot(ranged).await.unwrap();
    assert_eq!(played.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(played.headers()[header::CONTENT_TYPE], "audio/mp4");
    let head = to_bytes(played.into_body(), 64).await.unwrap();
    assert_eq!(head.as_ref(), clip.get(..8).unwrap());

    // A stored clip whose bytes no longer match its digest is unavailable rather than served.
    let stored: Vec<_> = std::fs::read_dir(object_dir.path())
        .unwrap()
        .flat_map(|kind| std::fs::read_dir(kind.unwrap().path()).unwrap())
        .map(|file| file.unwrap().path())
        .collect();
    assert_eq!(stored.len(), 1);
    let original = std::fs::read(&stored[0]).unwrap();
    std::fs::write(&stored[0], b"damaged clip").unwrap();
    let damaged = app.clone().oneshot(get_with_cookie(&audio_path, &token)).await.unwrap();
    assert_eq!(damaged.status(), StatusCode::SERVICE_UNAVAILABLE);
    std::fs::write(&stored[0], original).unwrap();

    // An edit that leaves the box unchecked keeps the clip.
    let kept = app
        .clone()
        .oneshot(multipart_post(
            &format!("/notes/{}/edit", entry.id),
            &token,
            &[("csrf", &csrf), ("revision", "1"), ("title", "Wren"), ("note", "")],
            None,
        ))
        .await
        .unwrap();
    assert_eq!(kept.status(), StatusCode::SEE_OTHER);
    let saved = db::get_entry(&pool, account, entry.id).await.unwrap().unwrap();
    assert_eq!(saved.audio, Some(audio));

    let removed = app
        .clone()
        .oneshot(multipart_post(
            &format!("/notes/{}/edit", entry.id),
            &token,
            &[
                ("csrf", &csrf),
                ("revision", "2"),
                ("title", "Wren"),
                ("note", ""),
                ("remove_audio", "true"),
            ],
            None,
        ))
        .await
        .unwrap();
    assert_eq!(removed.status(), StatusCode::SEE_OTHER);
    let saved = db::get_entry(&pool, account, entry.id).await.unwrap().unwrap();
    assert_eq!(saved.audio, None);
    let gone = app.clone().oneshot(get_with_cookie(&audio_path, &token)).await.unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn the_notes_map_shows_only_the_accounts_located_notes() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let (alice, bob) = (Uuid::now_v7().to_string(), Uuid::now_v7().to_string());
    let alice_id = db::account_for_identity(&pool, issuer, &alice).await.unwrap().unwrap();
    let bob_id = db::account_for_identity(&pool, issuer, &bob).await.unwrap().unwrap();
    for (owner, title, located) in [
        (alice_id, "Alice heron", true),
        (alice_id, "Alice indoors", false),
        (bob_id, "Bob heron", true),
    ] {
        sqlx::query("INSERT INTO entries (id, owner_id, title, latitude, longitude) VALUES ($1, $2, $3, $4, $4)")
            .bind(Uuid::now_v7())
            .bind(owner)
            .bind(title)
            .bind(located.then_some(60.125))
            .execute(&pool)
            .await
            .unwrap();
    }
    let photo_dir = tempfile::tempdir().unwrap();
    let photo_store = Arc::new(crate::photo_store::PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let app = owned_app(&pool, &photo_store).layer(axum::middleware::from_fn(private_headers));
    let (token, _) = signed_in(&pool, issuer, &alice).await;

    let map = app
        .clone()
        .oneshot(get_with_cookie("/notes/map", &token))
        .await
        .unwrap();
    assert_eq!(map.status(), StatusCode::OK);
    assert_eq!(
        map.headers()[header::CONTENT_SECURITY_POLICY],
        fieldlog_web::MAP_CONTENT_SECURITY_POLICY
    );
    assert_eq!(map.headers()[header::CACHE_CONTROL], "no-store");
    let html = String::from_utf8(to_bytes(map.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains("Alice heron"));
    assert!(!html.contains("Alice indoors"));
    assert!(!html.contains("Bob heron"));

    // Other pages keep the policy without the tile host.
    let list = app.oneshot(get_with_cookie("/notes", &token)).await.unwrap();
    let policy = list.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(!policy.contains("openstreetmap"));
}

#[test]
fn draft_scopes_are_stable_per_account_and_hide_the_account_id() {
    let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let scope = super::session::draft_scope(alice);
    assert_eq!(scope, super::session::draft_scope(alice));
    assert_ne!(scope, super::session::draft_scope(bob));
    assert!(!scope.contains(&alice.simple().to_string()));
    assert!(
        scope
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    );
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn a_deleted_note_can_be_restored_from_the_undo_banner() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let (alice, bob) = (Uuid::now_v7().to_string(), Uuid::now_v7().to_string());
    let alice_id = db::account_for_identity(&pool, issuer, &alice).await.unwrap().unwrap();
    db::account_for_identity(&pool, issuer, &bob).await.unwrap().unwrap();
    let photo_dir = tempfile::tempdir().unwrap();
    let photo_store = Arc::new(crate::photo_store::PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let app = owned_app(&pool, &photo_store);
    let (token, csrf) = signed_in(&pool, issuer, &alice).await;
    let (bob_token, bob_csrf) = signed_in(&pool, issuer, &bob).await;
    let note_id = Uuid::now_v7();
    sqlx::query("INSERT INTO entries (id, owner_id, title) VALUES ($1, $2, 'Heron & egret')")
        .bind(note_id)
        .bind(alice_id)
        .execute(&pool)
        .await
        .unwrap();
    let post = |path: String, token: &str, csrf: &str| {
        Request::post(path)
            .header(header::HOST, "app.example.test")
            .header(header::ORIGIN, "https://app.example.test")
            .header(header::COOKIE, token)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("csrf={csrf}")))
            .unwrap()
    };
    let page = |path: String, token: &str| {
        let request = get_with_cookie(&path, token);
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let body = to_bytes(response.into_body(), 256 * 1024).await.unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        }
    };
    let restore_path = format!("/notes/{note_id}/restore");

    let deleted = app
        .clone()
        .oneshot(post(format!("/notes/{note_id}/delete"), &token, &csrf))
        .await
        .unwrap();
    let undo_path = deleted.headers()[header::LOCATION].to_str().unwrap().to_owned();
    let (status, html) = page(undo_path.clone(), &token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Heron &#38; egret"), "{html}");
    assert!(html.contains(&format!(r#"action="{restore_path}""#)));
    // The banner offers only the account's own deletions.
    let (status, html) = page(undo_path.clone(), &bob_token).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains(&restore_path));
    let restore = app
        .clone()
        .oneshot(post(restore_path.clone(), &bob_token, &bob_csrf))
        .await
        .unwrap();
    assert_eq!(restore.status(), StatusCode::NOT_FOUND);
    let forged = app
        .clone()
        .oneshot(post(restore_path.clone(), &token, "wrong"))
        .await
        .unwrap();
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);

    let restored = app
        .clone()
        .oneshot(post(restore_path.clone(), &token, &csrf))
        .await
        .unwrap();
    assert_eq!(restored.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        restored.headers()[header::LOCATION],
        format!("/notes/{note_id}").as_str()
    );
    assert!(db::get_entry(&pool, alice_id, note_id).await.unwrap().is_some());
    // Once restored, the banner link offers nothing.
    let (_, html) = page(undo_path, &token).await;
    assert!(!html.contains(&restore_path));
    let again = app.clone().oneshot(post(restore_path, &token, &csrf)).await.unwrap();
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
}

#[cfg(feature = "local-dev")]
#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn list_refreshes_answer_no_content_until_a_note_changes() {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let issuer = "https://id.example.test";
    let subject = Uuid::now_v7().to_string();
    db::account_for_identity(&pool, issuer, &subject)
        .await
        .unwrap()
        .unwrap();
    let photo_dir = tempfile::tempdir().unwrap();
    let photo_store = Arc::new(crate::photo_store::PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let app = owned_app(&pool, &photo_store);
    let (token, csrf) = signed_in(&pool, issuer, &subject).await;
    let refresh = |body: String| {
        Request::post("/notes")
            .header(header::HOST, "app.example.test")
            .header(header::COOKIE, &token)
            .header("hx-request", "true")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    let since_of = |html: &str| {
        html.split_once(r#"data-since=""#)
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(since, _)| since.to_owned())
            .expect("the list carries its change token")
    };

    let listed = app.clone().oneshot(refresh(String::new())).await.unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let html = String::from_utf8(to_bytes(listed.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    let since = since_of(&html);
    let unchanged = app.clone().oneshot(refresh(format!("since={since}"))).await.unwrap();
    assert_eq!(unchanged.status(), StatusCode::NO_CONTENT);

    let created = app
        .clone()
        .oneshot(multipart_post(
            "/notes/new",
            &token,
            &[("csrf", &csrf), ("title", "Heron")],
            None,
        ))
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let changed = app.clone().oneshot(refresh(format!("since={since}"))).await.unwrap();
    assert_eq!(changed.status(), StatusCode::OK);
    let html = String::from_utf8(to_bytes(changed.into_body(), 256 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(html.contains("Heron"));
    let later = since_of(&html);
    assert_ne!(later, since);
    let unchanged = app.clone().oneshot(refresh(format!("since={later}"))).await.unwrap();
    assert_eq!(unchanged.status(), StatusCode::NO_CONTENT);

    // A token the server can't read gets a fresh list.
    let unreadable = app.clone().oneshot(refresh("since=garbage".to_owned())).await.unwrap();
    assert_eq!(unreadable.status(), StatusCode::OK);
}

#[tokio::test]
async fn backchannel_logout_errors_are_json_for_the_provider() {
    for (error, status, code) in [
        (BrowserError::Invalid, StatusCode::BAD_REQUEST, "invalid_request"),
        (
            BrowserError::Busy,
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
        ),
        (
            BrowserError::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
        ),
    ] {
        let response = error.into_backchannel_response();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({ "error": code })
        );
    }
}

#[test]
fn sign_in_returns_only_to_note_forms() {
    let edit = "/notes/0198f6b5-2f4e-7c3a-9a41-5d0e8b7c6a21/edit";
    assert_eq!(draft_return_path("/notes/new"), Some("/notes/new"));
    assert_eq!(draft_return_path(edit), Some(edit));
    for rejected in [
        "/notes",
        "//evil.example/notes/new",
        "https://evil.example/notes/new",
        "/notes/not-a-uuid/edit",
        "/notes/new?next=//evil.example",
        "/account",
    ] {
        assert_eq!(draft_return_path(rejected), None, "{rejected}");
    }
}

#[tokio::test]
async fn browser_errors_render_localized_html_pages() {
    for (error, lang, expected_status, expected_text) in [
        (
            BrowserError::Busy,
            Language::En,
            StatusCode::TOO_MANY_REQUESTS,
            "Too many requests",
        ),
        (
            BrowserError::Busy,
            Language::Fi,
            StatusCode::TOO_MANY_REQUESTS,
            "Liikaa pyyntöjä",
        ),
        (
            BrowserError::Invalid,
            Language::Fi,
            StatusCode::BAD_REQUEST,
            "Kirjautumista ei voitu viimeistellä",
        ),
        (
            BrowserError::Unavailable,
            Language::Fi,
            StatusCode::SERVICE_UNAVAILABLE,
            "Palvelu ei tilapäisesti ole käytettävissä",
        ),
    ] {
        let response = error.into_localized_response(lang);
        assert_eq!(response.status(), expected_status);
        let bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(expected_text));
    }
}

/// The signed-in notebook routes for `https://app.example.test`, storing photos in `photo_store`.
#[cfg(feature = "local-dev")]
fn owned_app(pool: &PgPool, photo_store: &Arc<crate::photo_store::PhotoStore>) -> axum::Router {
    let issuer = "https://id.example.test";
    let config = WebConfig {
        origin: "https://app.example.test".parse().unwrap(),
        issuer: openidconnect::IssuerUrl::new(issuer.to_owned()).unwrap(),
        profile: Some(format!("{issuer}/account").parse().unwrap()),
        client_id: "fieldlog-web".into(),
        client_secret: "test".into(),
        timeout: std::time::Duration::from_secs(5),
        #[cfg(feature = "local-dev")]
        development_ca: None,
    };
    let state = BrowserState {
        pool: pool.clone(),
        photo_delete_notify: Arc::new(Notify::new()),
        config: config.clone(),
        http: OidcHttp {
            client: reqwest::Client::new(),
            origin: config.issuer.url().origin(),
        },
        provider: Arc::default(),
        login_budget: Arc::default(),
    };
    let notebook = crate::web::WebState {
        pool: pool.clone(),
        photos: Arc::clone(photo_store),
        photo_delete_notify: Arc::clone(&state.photo_delete_notify),
        origin: config_origin(&state),
    };
    let uploads =
        crate::upload::UploadPolicy::new(crate::UploadTimeouts::default(), std::time::Duration::from_secs(10));
    crate::web::owned_router(notebook.clone())
        .merge(crate::web::owned_upload_router(notebook, uploads))
        .route_layer(middleware::from_fn_with_state(state, authenticate))
        .layer(middleware::from_fn(private_headers))
        .layer(axum::Extension(std::sync::Arc::new(
            crate::admission::Admission::default(),
        )))
}

/// A signed-in GET request for `path`.
#[cfg(feature = "local-dev")]
fn get_with_cookie(path: &str, token: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header(header::HOST, "app.example.test")
        .header(header::COOKIE, token)
        .body(Body::empty())
        .unwrap()
}

/// Signs `subject` in and returns the session cookie and its CSRF token.
#[cfg(feature = "local-dev")]
async fn signed_in(pool: &PgPool, issuer: &str, subject: &str) -> (String, String) {
    let response = issue_session(pool, issuer, subject, None, &HeaderMap::new(), "/notes")
        .await
        .unwrap();
    let set_cookie = response.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap();
    let token = set_cookie.split(';').next().unwrap().to_owned();
    let csrf: String = sqlx::query_scalar(
        "SELECT csrf FROM web_sessions WHERE issuer = $1 AND subject = $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(issuer)
    .bind(subject)
    .fetch_one(pool)
    .await
    .unwrap();
    (token, csrf)
}

/// A signed-in multipart form post to `path` with the given text fields and an optional photo part.
#[cfg(feature = "local-dev")]
fn multipart_post(path: &str, token: &str, fields: &[(&str, &str)], photo: Option<&[u8]>) -> Request<Body> {
    let boundary = "fieldlog-test-boundary";
    let mut text = String::new();
    for (name, value) in fields {
        write!(
            text,
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        )
        .unwrap();
    }
    let mut body = text.into_bytes();
    if let Some(jpeg) = photo {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"photo.jpg\"\r\n\
                 Content-Type: image/jpeg\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(jpeg);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Request::builder()
        .method("POST")
        .uri(path)
        .header(header::HOST, "app.example.test")
        .header(header::ORIGIN, "https://app.example.test")
        .header(header::COOKIE, token)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap()
}
