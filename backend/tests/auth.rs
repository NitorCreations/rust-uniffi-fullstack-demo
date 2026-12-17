//! Access-token verification against an in-process issuer. These checks do not need Postgres.

#![allow(clippy::unwrap_used, reason = "test setup and assertions may panic")]

#[path = "support/issuer.rs"]
mod issuer;

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use backend::auth::AuthError;
use backend::{AuthConfig, Authenticator, OidcConfig, RouterConfig};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;

use self::issuer::{AUDIENCE, TestIssuer, router};

#[tokio::test]
async fn valid_access_tokens_identify_the_issuer_and_subject() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.auth_config()).unwrap();

    let identity = auth.verify(&issuer.token("user-1")).await.unwrap();
    assert_eq!(identity.issuer, issuer.issuer);
    assert_eq!(identity.subject, "user-1");

    // RFC 9068 access tokens without a payload `typ` claim are accepted too.
    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some("test-key".to_owned());
    header.typ = Some("at+jwt".to_owned());
    let mut claims = issuer.claims("user-2");
    claims.as_object_mut().unwrap().remove("typ");
    assert_eq!(
        auth.verify(&issuer.sign_with(&header, &claims)).await.unwrap().subject,
        "user-2"
    );
}

#[tokio::test]
async fn deletion_proof_is_bound_to_exact_native_client() {
    let issuer = TestIssuer::start().await;
    let app = router(&lazy_pool(), issuer.auth_config(), &RouterConfig::default());
    let now = jsonwebtoken::get_current_timestamp();
    for (aud, azp, status) in [
        (json!("fieldlog-ios"), Value::Null, StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!("fieldlog-ios"),
            json!("fieldlog-ios"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!(["fieldlog-ios", AUDIENCE]),
            json!("fieldlog-ios"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            json!(["fieldlog-ios", "fieldlog-android"]),
            json!("fieldlog-ios"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            json!("fieldlog-android"),
            json!("fieldlog-android"),
            StatusCode::UNAUTHORIZED,
        ),
        // A repeated audience still names only the client, but several audience values need `azp`.
        (
            json!(["fieldlog-ios", "fieldlog-ios"]),
            Value::Null,
            StatusCode::UNAUTHORIZED,
        ),
        (
            json!(["fieldlog-ios", "fieldlog-ios"]),
            json!("fieldlog-ios"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let proof = issuer.sign(&json!({"iss":issuer.issuer,"sub":"42","aud":aud,"azp":azp,"nonce":"fresh","exp":now.saturating_add(300),"auth_time":now}));
        let request = Request::delete("/account")
            .header(header::AUTHORIZATION, format!("Bearer {}", issuer.token("42")))
            .header(api_types::DELETION_REAUTH_HEADER, proof)
            .body(Body::empty())
            .unwrap();
        // A valid proof reaches receipt validation (422 for empty body) without touching a database.
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            status,
            "{aud}, {azp}"
        );
    }
}

#[tokio::test]
async fn deletion_proofs_from_any_client_are_accepted_without_a_client_allowlist() {
    let issuer = TestIssuer::start().await;
    let mut config = issuer.auth_config();
    config.oidc.as_mut().unwrap().allowed_clients.clear();
    let app = router(&lazy_pool(), config, &RouterConfig::default());
    let now = jsonwebtoken::get_current_timestamp();
    let proof = issuer.sign(&json!({
        "iss": issuer.issuer, "sub": "42", "aud": "fieldlog-ios", "nonce": "fresh",
        "exp": now.saturating_add(300), "auth_time": now,
    }));
    let request = Request::delete("/account")
        .header(header::AUTHORIZATION, format!("Bearer {}", issuer.token("42")))
        .header(api_types::DELETION_REAUTH_HEADER, proof)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.oneshot(request).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[tokio::test]
async fn rs256_tokens_verify_with_the_issuers_rsa_key() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.auth_config()).unwrap();
    let identity = auth.verify(&issuer.sign_rs256(&issuer.claims("user"))).await.unwrap();
    assert_eq!(identity.subject, "user");
}

#[tokio::test]
async fn only_p256_and_rsa_keys_meant_for_signature_checks_are_trusted() {
    let issuer = TestIssuer::start().await;
    let token = issuer.token("user");
    for (change, trusted) in [
        (json!({}), true),
        (json!({"key_ops": ["verify"]}), true),
        (json!({"use": "enc"}), false),
        (json!({"key_ops": ["sign"]}), false),
        (json!({"crv": "P-384"}), false),
        (json!({"alg": "RS256"}), false),
    ] {
        let mut jwk = issuer.signing_jwk();
        for (name, value) in change.as_object().unwrap() {
            jwk[name] = value.clone();
        }
        issuer.serve_jwks(json!({"keys": [jwk]}));
        let auth = Authenticator::new(issuer.auth_config()).unwrap();
        let result = auth.verify(&token).await;
        if trusted {
            assert!(result.is_ok(), "{change}: {result:?}");
        } else {
            assert!(
                matches!(result, Err(AuthError::KeysUnavailable)),
                "{change}: {result:?}"
            );
        }
    }
}

#[tokio::test]
async fn provider_documents_are_read_up_to_256_kib() {
    for (length, readable) in [(262_144, true), (262_145, false)] {
        let issuer = TestIssuer::start().await;
        issuer.pad_documents_to(length);
        for config in [issuer.auth_config(), issuer.discovery_auth_config()] {
            let auth = Authenticator::new(config).unwrap();
            let result = auth.verify(&issuer.token("user")).await;
            assert_eq!(result.is_ok(), readable, "{length} bytes: {result:?}");
        }
    }
}

#[tokio::test]
async fn access_tokens_need_a_subject_and_no_other_token_kind() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.auth_config()).unwrap();
    let mut access_type = Header::new(Algorithm::ES256);
    access_type.kid = Some("test-key".to_owned());
    access_type.typ = Some("at+jwt".to_owned());
    let mut id_kind = issuer.claims("user");
    id_kind["typ"] = json!("ID");
    let mut empty_subject = issuer.claims("user");
    empty_subject["sub"] = json!("");
    for token in [issuer.sign_with(&access_type, &id_kind), issuer.sign(&empty_subject)] {
        assert!(matches!(auth.verify(&token).await, Err(AuthError::InvalidToken)));
    }
}

#[tokio::test]
async fn signing_keys_are_found_through_discovery_without_a_jwks_url() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.discovery_auth_config()).unwrap();

    let identity = auth.verify(&issuer.token("user")).await.unwrap();
    assert_eq!(identity.issuer, issuer.issuer);
    assert_eq!(identity.subject, "user");
}

#[tokio::test]
async fn tokens_from_a_discovered_issuer_other_than_the_configured_one_are_rejected() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.mismatched_discovery_auth_config()).unwrap();

    let error = auth.verify(&issuer.token("user")).await.unwrap_err();
    assert!(matches!(error, AuthError::KeysUnavailable), "{error:?}");
    assert!(auth.ready().await.is_err());
}

#[tokio::test]
async fn requests_without_a_token_are_rejected_unless_development_access_is_on() {
    let issuer = TestIssuer::start().await;
    let app = router(&lazy_pool(), issuer.auth_config(), &RouterConfig::default());
    for path in [
        "/me",
        "/entries",
        "/entries/0198c6d4-0000-7000-8000-000000000000/photos/0198c6d4-0000-7000-8000-000000000001",
    ] {
        let response = send(&app, path, None).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            r#"Bearer realm="fieldlog""#
        );
    }
    // Public service routes stay reachable.
    assert_eq!(send(&app, "/version", None).await.status(), StatusCode::OK);

    // A rejected token never falls back to the development account.
    let dev = AuthConfig {
        dev_anonymous: true,
        ..issuer.auth_config()
    };
    let app = router(&lazy_pool(), dev, &RouterConfig::default());
    let response = send(&app, "/me", Some("Bearer not-a-jwt")).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn authenticated_development_keeps_docs_without_an_anonymous_notebook() {
    let issuer = TestIssuer::start().await;
    let config = RouterConfig {
        docs_enabled: true,
        ..RouterConfig::default()
    };
    let app = router(&lazy_pool(), issuer.auth_config(), &config);
    for path in [
        "/notes",
        "/notes/0198c6d4-0000-7000-8000-000000000000",
        "/notes/0198c6d4-0000-7000-8000-000000000000/photos/0198c6d4-0000-7000-8000-000000000001",
        "/static/htmx.min.js",
    ] {
        assert_eq!(send(&app, path, None).await.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(send(&app, "/docs", None).await.status(), StatusCode::OK);
    let anonymous = router(
        &lazy_pool(),
        AuthConfig {
            dev_anonymous: true,
            ..AuthConfig::default()
        },
        &config,
    );
    assert_eq!(
        send(&anonymous, "/static/htmx.min.js", None).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn invalid_tokens_are_rejected_before_accessing_the_database() {
    let issuer = TestIssuer::start().await;
    let app = router(&lazy_pool(), issuer.auth_config(), &RouterConfig::default());
    let now = jsonwebtoken::get_current_timestamp();
    let with = |changes: Value| {
        let mut claims = issuer.claims("user");
        for (name, value) in changes.as_object().unwrap() {
            if value.is_null() {
                claims.as_object_mut().unwrap().remove(name);
            } else {
                claims[name] = value.clone();
            }
        }
        issuer.sign(&claims)
    };
    let mut unknown_key = Header::new(Algorithm::ES256);
    unknown_key.kid = Some("rotated-away".to_owned());
    let mut no_key_id = Header::new(Algorithm::ES256);
    no_key_id.kid = None;
    let mut hmac = Header::new(Algorithm::HS256);
    hmac.kid = Some("test-key".to_owned());
    let hmac = encode(
        &hmac,
        &issuer.claims("user"),
        &EncodingKey::from_secret(b"secret").unwrap(),
    )
    .unwrap();
    let valid = issuer.token("user");
    let (signed, signature) = valid.rsplit_once('.').unwrap();
    let tampered = format!("{signed}.{}", signature.chars().rev().collect::<String>());

    for (label, authorization) in [
        (
            "expired",
            format!("Bearer {}", with(json!({"exp": now.saturating_sub(120)}))),
        ),
        (
            "not yet valid",
            format!("Bearer {}", with(json!({"nbf": now.saturating_add(120)}))),
        ),
        (
            "wrong issuer",
            format!("Bearer {}", with(json!({"iss": "https://other.test"}))),
        ),
        ("wrong audience", format!("Bearer {}", with(json!({"aud": "account"})))),
        (
            "sibling client audience",
            format!("Bearer {}", with(json!({"aud": [AUDIENCE, "fieldlog-android"]}))),
        ),
        (
            "unregistered caller",
            format!("Bearer {}", with(json!({"azp": "unknown-client"}))),
        ),
        (
            "conflicting caller",
            format!("Bearer {}", with(json!({"client_id": "fieldlog-android"}))),
        ),
        ("no subject", format!("Bearer {}", with(json!({"sub": null})))),
        ("no expiry", format!("Bearer {}", with(json!({"exp": null})))),
        ("ID token", format!("Bearer {}", with(json!({"typ": "ID"})))),
        (
            "ambiguous JWT without nonce or token kind",
            format!("Bearer {}", with(json!({"typ":null}))),
        ),
        ("nonce", format!("Bearer {}", with(json!({"nonce": "n"})))),
        (
            "unknown key",
            format!("Bearer {}", issuer.sign_with(&unknown_key, &issuer.claims("user"))),
        ),
        (
            "no key ID",
            format!("Bearer {}", issuer.sign_with(&no_key_id, &issuer.claims("user"))),
        ),
        ("HS256", format!("Bearer {hmac}")),
        ("tampered signature", format!("Bearer {tampered}")),
        ("not a JWT", "Bearer abc".to_owned()),
        ("empty bearer", "Bearer ".to_owned()),
        ("basic scheme", format!("Basic {valid}")),
    ] {
        let response = send(&app, "/me", Some(&authorization)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{label}");
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            r#"Bearer realm="fieldlog", error="invalid_token""#,
            "{label}"
        );
    }
}

#[tokio::test]
async fn slow_signing_key_discovery_gets_the_authentication_budget() {
    let issuer = TestIssuer::start().await;
    // Discovery and JWKS together take longer than the request deadline but stay within authentication's own bound.
    issuer.set_response_delay(Duration::from_millis(700));
    let config = RouterConfig {
        request_timeout: Duration::from_secs(1),
        ..RouterConfig::default()
    };
    let app = router(&lazy_pool(), issuer.discovery_auth_config(), &config);
    let mut claims = issuer.claims("user");
    claims["aud"] = json!("another-api");
    let request = Request::get("/me")
        .header(header::AUTHORIZATION, format!("Bearer {}", issuer.sign(&claims)))
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_cancelled_key_refresh_does_not_block_the_next_attempt() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.auth_config()).unwrap();
    let token = issuer.token("user");
    issuer.set_response_delay(Duration::from_millis(500));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), auth.verify(&token))
            .await
            .is_err()
    );
    issuer.set_response_delay(Duration::ZERO);
    assert_eq!(auth.verify(&token).await.unwrap().subject, "user");
}

#[tokio::test]
async fn unreachable_signing_keys_return_503() {
    let issuer = TestIssuer::start().await;
    let token = issuer.token("user");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = listener.local_addr().unwrap();
    drop(listener);
    let auth = AuthConfig {
        oidc: Some(OidcConfig {
            issuer: issuer.issuer.clone(),
            audience: AUDIENCE.to_owned(),
            allowed_clients: issuer::allowed_clients(),
            jwks_url: Some(format!("http://{closed}/jwks").parse().unwrap()),
            development_ca: None,
        }),
        dev_anonymous: false,
    };
    let app = router(&lazy_pool(), auth, &RouterConfig::default());
    let response = send(&app, "/entries", Some(&format!("Bearer {token}"))).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn accounts_require_verified_email() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.auth_config()).unwrap();
    let mut claims = issuer.claims("user");
    claims["email_verified"] = json!(false);
    assert!(matches!(
        auth.verify(&issuer.sign(&claims)).await,
        Err(AuthError::InvalidToken)
    ));
    claims["email_verified"] = json!(true);
    assert_eq!(auth.verify(&issuer.sign(&claims)).await.unwrap().subject, "user");
}

#[tokio::test]
async fn discovery_origin_change_invalidates_warm_keys() {
    let issuer = TestIssuer::start().await;
    let other = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.discovery_auth_config()).unwrap();
    let original = issuer.token("user");
    auth.verify(&original).await.unwrap();
    issuer.advertise_keys_from(&other);
    advance_minutes(16).await;
    assert!(auth.ready().await.is_err());
    assert!(matches!(auth.verify(&original).await, Err(AuthError::KeysUnavailable)));
    issuer.advertise_keys_from(&issuer);
    advance_minutes(1).await;
    assert!(auth.verify(&original).await.is_ok());
}

#[tokio::test]
async fn verifier_recovers_from_outage_without_extending_key_trust() {
    let issuer = TestIssuer::start().await;
    let rotated = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.discovery_auth_config()).unwrap();
    let claims = issuer.claims("user");
    let original = issuer.sign(&claims);
    let replacement = rotated.sign(&claims);
    auth.ready().await.unwrap();
    issuer.serve_keys_from(None);
    advance_minutes(16).await;
    assert!(auth.verify(&original).await.is_ok());
    assert!(auth.ready().await.is_ok());
    advance_minutes(45).await;
    for _ in 0..2 {
        assert!(matches!(auth.verify(&original).await, Err(AuthError::KeysUnavailable)));
        assert!(matches!(auth.ready().await, Err(AuthError::KeysUnavailable)));
    }
    issuer.serve_keys_from(Some(&rotated));
    advance_minutes(1).await;
    auth.ready().await.unwrap();
    assert!(matches!(auth.verify(&original).await, Err(AuthError::InvalidToken)));
    assert!(auth.verify(&replacement).await.is_ok());
    issuer.withdraw_keys();
    advance_minutes(16).await;
    assert!(auth.ready().await.is_err());
    assert!(matches!(
        auth.verify(&replacement).await,
        Err(AuthError::KeysUnavailable)
    ));
}

#[tokio::test]
async fn an_unknown_key_after_a_failed_refresh_is_unavailable_rather_than_invalid() {
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.discovery_auth_config()).unwrap();
    auth.ready().await.unwrap();
    issuer.serve_keys_from(None);
    advance_minutes(16).await;
    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some("rotated-key".to_owned());
    let unknown = issuer.sign_with(&header, &issuer.claims("user"));
    for _ in 0..2 {
        assert!(matches!(auth.verify(&unknown).await, Err(AuthError::KeysUnavailable)));
    }
}

/// Advance the verifier's monotonic clock without auto-advancing network deadlines during IO.
async fn advance_minutes(minutes: u64) {
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_mins(minutes)).await;
    tokio::time::resume();
}

fn lazy_pool() -> PgPool {
    PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap()
}

async fn send(app: &Router, path: &str, authorization: Option<&str>) -> axum::response::Response {
    let mut request = Request::get(path);
    if let Some(authorization) = authorization {
        request = request.header(header::AUTHORIZATION, authorization);
    }
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}
