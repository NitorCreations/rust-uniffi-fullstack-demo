//! An in-process OpenID Connect issuer that signs access tokens with fresh ES256 and RS256 keys
//! and serves the matching JWKS and discovery documents over loopback HTTP.

#![allow(dead_code, reason = "each integration test crate uses a different subset")]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _, RSA_PKCS1_SHA256, RsaKeyPair};
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn};
use axum::response::IntoResponse as _;
use axum::routing::get;
use backend::telemetry::Telemetry;
use backend::{AppState, AuthConfig, Authenticator, OidcConfig, PhotoStore, RouterConfig, build_router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Audience that the issuer's tokens are minted for and that routers built from its configs accept.
pub const AUDIENCE: &str = "fieldlog-api";
const KEY_ID: &str = "test-key";
/// Key ID of the issuer's RS256 key, which signs only tokens from [`TestIssuer::sign_rs256`].
pub const RSA_KEY_ID: &str = "test-rsa-key";

/// A loopback token issuer that stops serving when dropped.
pub struct TestIssuer {
    /// Issuer URL in the `iss` claim of tokens from [`TestIssuer::claims`].
    /// It is unique per issuer, so each test gets its own accounts.
    pub issuer: String,
    /// Secondary issuer URL whose discovery document points back to `issuer`.
    mismatched_issuer: String,
    /// Watch channel publishing the current discovery JSON document.
    discovery: tokio::sync::watch::Sender<Value>,
    /// Loopback URL serving the issuer's JWKS document.
    jwks_url: Url,
    /// ES256 private key used to sign minted test access tokens.
    signing_key: EncodingKey,
    /// RS256 private key whose public half the JWKS also lists.
    rsa_key: Arc<RsaKeyPair>,
    /// Watch channel publishing the current JWKS document, or `None` to return 500.
    public_keys: tokio::sync::watch::Sender<Option<Value>>,
    /// Initial JWKS JSON restored after temporary key-rotation or outage tests.
    initial_keys: Value,
    /// Milliseconds every discovery and JWKS response waits before answering.
    response_delay_ms: Arc<AtomicU64>,
    /// Exact byte length to pad every discovery and JWKS response to with leading spaces, or 0 for none.
    document_length: Arc<AtomicU64>,
    /// Background loopback HTTP server task aborted on drop.
    server: JoinHandle<()>,
}

impl TestIssuer {
    /// Generate a signing key and serve its public JWKS on an ephemeral loopback port.
    /// The issuer's discovery document advertises the JWKS.
    /// A second issuer URL serves discovery that names this issuer instead of itself.
    pub async fn start() -> Self {
        let key_pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let pkcs8 = key_pair.to_pkcs8v1().unwrap();
        // The uncompressed SEC1 point is 0x04 followed by the 32-byte x and y coordinates.
        let point = key_pair.public_key().as_ref();
        let (x, y) = point.get(1..).unwrap().split_at(32);
        let rsa_key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let rsa_public = rsa_key.public_key();
        let jwks = json!({"keys": [{
            "kty": "EC",
            "crv": "P-256",
            "kid": KEY_ID,
            "alg": "ES256",
            "use": "sig",
            "x": URL_SAFE_NO_PAD.encode(x),
            "y": URL_SAFE_NO_PAD.encode(y),
        }, {
            "kty": "RSA",
            "kid": RSA_KEY_ID,
            "use": "sig",
            "n": URL_SAFE_NO_PAD.encode(rsa_public.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(rsa_public.exponent().big_endian_without_leading_zero()),
        }]});
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let base_path = format!("/{}", Uuid::now_v7().simple());
        let issuer_path = &base_path;
        let mismatched_path = format!("{base_path}/mismatched");
        let issuer = format!("http://{address}{issuer_path}");
        let jwks_url: Url = format!("http://{address}/jwks").parse().unwrap();
        let discovery = json!({"issuer": issuer, "jwks_uri": jwks_url});
        let (published, metadata) = tokio::sync::watch::channel(discovery.clone());
        let (public_keys, rx) = tokio::sync::watch::channel(Some(jwks.clone()));
        let response_delay_ms = Arc::new(AtomicU64::new(0));
        let jwks_delay = Arc::clone(&response_delay_ms);
        let discovery_delay = Arc::clone(&response_delay_ms);
        let document_length = Arc::new(AtomicU64::new(0));
        let jwks_length = Arc::clone(&document_length);
        let discovery_length = Arc::clone(&document_length);
        let router = Router::new()
            .route(
                "/jwks",
                get(move || {
                    let response = rx.borrow().clone();
                    let delay = Duration::from_millis(jwks_delay.load(Ordering::Relaxed));
                    let length = jwks_length.load(Ordering::Relaxed);
                    async move {
                        tokio::time::sleep(delay).await;
                        response
                            .map(|document| padded(&document, length))
                            .ok_or(StatusCode::SERVICE_UNAVAILABLE)
                    }
                }),
            )
            .route(
                &format!("{issuer_path}/.well-known/openid-configuration"),
                get(move || {
                    let current = metadata.borrow().clone();
                    let delay = Duration::from_millis(discovery_delay.load(Ordering::Relaxed));
                    let length = discovery_length.load(Ordering::Relaxed);
                    async move {
                        tokio::time::sleep(delay).await;
                        padded(&current, length)
                    }
                }),
            )
            .route(
                &format!("{mismatched_path}/.well-known/openid-configuration"),
                get(move || async move { axum::Json(discovery) }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            issuer,
            mismatched_issuer: format!("http://{address}{mismatched_path}"),
            jwks_url,
            signing_key: EncodingKey::from_ec_der(pkcs8.as_ref()),
            rsa_key: Arc::new(rsa_key),
            public_keys,
            discovery: published,
            initial_keys: jwks,
            response_delay_ms,
            document_length,
            server,
        }
    }

    /// Delay every later discovery and JWKS response by `delay`.
    pub fn set_response_delay(&self, delay: Duration) {
        let millis = u64::try_from(delay.as_millis()).unwrap();
        self.response_delay_ms.store(millis, Ordering::Relaxed);
    }

    /// Advertise another issuer's key origin while retaining the configured issuer name.
    pub fn advertise_keys_from(&self, owner: &Self) {
        self.discovery
            .send_replace(json!({"issuer": self.issuer, "jwks_uri": owner.jwks_url}));
    }

    /// Toggle the keys served by discovery, using None to simulate a transient outage.
    pub fn serve_keys_from(&self, owner: Option<&Self>) {
        self.public_keys
            .send_replace(owner.map(|owner| owner.initial_keys.clone()));
    }

    /// Serve `jwks` as the issuer's key set.
    pub fn serve_jwks(&self, jwks: Value) {
        self.public_keys.send_replace(Some(jwks));
    }

    /// The ES256 public key that [`TestIssuer::sign`] tokens verify with, as a JWK.
    pub fn signing_jwk(&self) -> Value {
        self.initial_keys.pointer("/keys/0").unwrap().clone()
    }

    /// Pad every later discovery and JWKS response with leading spaces to exactly `length` bytes.
    pub fn pad_documents_to(&self, length: u64) {
        self.document_length.store(length, Ordering::Relaxed);
    }

    /// Serve a successful but empty key set, withdrawing all signing keys.
    pub fn withdraw_keys(&self) {
        self.public_keys.send_replace(Some(json!({"keys": []})));
    }

    /// Accept this issuer's tokens. Token-less requests are rejected.
    pub fn auth_config(&self) -> AuthConfig {
        AuthConfig {
            oidc: Some(OidcConfig {
                issuer: self.issuer.clone(),
                audience: AUDIENCE.to_owned(),
                allowed_clients: allowed_clients(),
                development_ca: None,
                jwks_url: Some(self.jwks_url.clone()),
            }),
            dev_anonymous: false,
        }
    }

    /// Accept this issuer's tokens, finding its JWKS through OpenID Connect discovery.
    pub fn discovery_auth_config(&self) -> AuthConfig {
        Self::discovery_config(&self.issuer)
    }

    /// Expect a different issuer whose discovery document names this issuer instead.
    pub fn mismatched_discovery_auth_config(&self) -> AuthConfig {
        Self::discovery_config(&self.mismatched_issuer)
    }

    /// Claims of a valid OIDC access token for `subject`, valid for five minutes.
    pub fn claims(&self, subject: &str) -> Value {
        let now = jsonwebtoken::get_current_timestamp();
        json!({
            "iss": self.issuer,
            "aud": [AUDIENCE, "fieldlog-ios"],
            "sub": subject,
            "email_verified": true,
            "typ": "Bearer",
            "azp": "fieldlog-ios",
            "iat": now,
            "exp": now.saturating_add(300),
        })
    }

    /// A valid access token for `subject`.
    pub fn token(&self, subject: &str) -> String {
        self.sign(&self.claims(subject))
    }

    /// Sign arbitrary claims with the issuer's key and default header.
    pub fn sign(&self, claims: &Value) -> String {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(KEY_ID.to_owned());
        self.sign_with(&header, claims)
    }

    /// Sign arbitrary claims with the issuer's key and a custom header.
    pub fn sign_with(&self, header: &Header, claims: &Value) -> String {
        encode(header, claims, &self.signing_key).unwrap()
    }

    /// Sign arbitrary claims with the issuer's RS256 key.
    pub fn sign_rs256(&self, claims: &Value) -> String {
        let header = json!({"alg": "RS256", "typ": "JWT", "kid": RSA_KEY_ID});
        let signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let mut signature = vec![0; self.rsa_key.public_modulus_len()];
        self.rsa_key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .unwrap();
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    fn discovery_config(issuer: &str) -> AuthConfig {
        AuthConfig {
            oidc: Some(OidcConfig {
                issuer: issuer.to_owned(),
                audience: AUDIENCE.to_owned(),
                allowed_clients: allowed_clients(),
                development_ca: None,
                jwks_url: None,
            }),
            dev_anonymous: false,
        }
    }
}

impl Drop for TestIssuer {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// A JSON response of `document`, padded with leading spaces to `length` bytes unless `length` is 0.
fn padded(document: &Value, length: u64) -> axum::response::Response {
    let mut body = document.to_string();
    if length > 0 {
        let padding = usize::try_from(length).unwrap().checked_sub(body.len()).unwrap();
        body.insert_str(0, &" ".repeat(padding));
    }
    ([(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Allowed native OIDC client IDs for test tokens.
pub fn allowed_clients() -> std::collections::HashSet<String> {
    ["fieldlog-ios".into(), "fieldlog-android".into()].into()
}

/// Build a router that accepts tokens from `auth`.
pub fn router(pool: &PgPool, auth: AuthConfig, config: &RouterConfig) -> Router {
    let auth = Arc::new(Authenticator::new(auth).unwrap());
    let photo_dir = std::env::temp_dir().join(format!("fieldlog-test-photos-{}", Uuid::now_v7()));
    let photos = Arc::new(PhotoStore::local_dir(photo_dir).unwrap());
    let state = AppState::new(pool.clone(), auth, photos);
    build_router(state, Arc::new(Telemetry::new().unwrap()), config, None)
}

/// Send `token` as a bearer token with every request.
pub fn signed_in(app: Router, token: &str) -> Router {
    let value = HeaderValue::try_from(format!("Bearer {token}")).unwrap();
    app.layer(from_fn(move |mut request: Request, next: Next| {
        request.headers_mut().insert(header::AUTHORIZATION, value.clone());
        next.run(request)
    }))
}
