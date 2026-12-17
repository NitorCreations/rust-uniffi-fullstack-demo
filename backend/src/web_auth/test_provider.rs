//! A loopback OpenID Connect provider and a browser router wired to it, for sign-in flow tests.
//!
//! The provider serves discovery, JWKS, token, and end-session endpoints over plain HTTP.
//! A test plays the person at the provider with [`TestProvider::authorize`],
//! which records the PKCE challenge and returns the code the callback carries.
#![cfg(feature = "local-dev")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing;
use axum::{Form, Json, Router};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use tower::ServiceExt as _;

use crate::admission::Admission;
use crate::config::WebConfig;
use crate::photo_store::PhotoStore;
use crate::upload::UploadPolicy;
use crate::{AppState, AuthConfig, Authenticator};

use super::BrowserState;
use super::session::{BROWSER, SESSION};

/// The browser origin of the routers that [`TestProvider::app`] builds.
pub(super) const ORIGIN: &str = "https://app.example.test";
/// The `Host` header that requests to [`ORIGIN`] carry.
pub(super) const HOST: &str = "app.example.test";
/// The confidential client the browser routers sign in as.
pub(super) const CLIENT_ID: &str = "fieldlog-web";
/// The access token every token response carries.
pub(super) const ACCESS_TOKEN: &str = "provider-access-token";

const CLIENT_SECRET: &str = "fieldlog-web-secret";
const KEY_ID: &str = "test-key";

/// A running provider. Dropping it stops the server.
pub(super) struct TestProvider {
    /// Issuer identifier and origin, such as `http://127.0.0.1:41234`.
    pub(super) issuer: String,
    state: Arc<ProviderState>,
    server: JoinHandle<()>,
}

/// What the person at the provider agreed to, keyed by authorization code.
struct Grant {
    challenge: String,
    redirect_uri: String,
    claims: Value,
}

/// The browser router under test and the admission controller its requests share.
pub(super) struct SignInApp {
    /// Every browser route, as the server mounts them.
    pub(super) router: Router,
    /// The per-account admission the router charges.
    pub(super) admission: Arc<Admission>,
}

struct ProviderState {
    issuer: String,
    jwks: Value,
    signing_key: EncodingKey,
    end_session: AtomicBool,
    discovery_available: AtomicBool,
    discovery_requests: AtomicUsize,
    discovery_overrides: Mutex<serde_json::Map<String, Value>>,
    discovery_length: Mutex<Option<usize>>,
    grants: Mutex<HashMap<String, Grant>>,
}

#[derive(Deserialize)]
struct TokenForm {
    grant_type: String,
    code: String,
    redirect_uri: String,
    code_verifier: String,
}

impl TestProvider {
    /// Start a provider on a loopback port that advertises an end-session endpoint.
    pub(super) async fn start() -> Self {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let pkcs8 = key.to_pkcs8v1().unwrap();
        let point = key.public_key().as_ref();
        let (x, y) = point.get(1..).unwrap().split_at(32);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(ProviderState {
            issuer: issuer.clone(),
            jwks: json!({"keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": KEY_ID,
                "alg": "ES256",
                "use": "sig",
                "x": URL_SAFE_NO_PAD.encode(x),
                "y": URL_SAFE_NO_PAD.encode(y),
            }]}),
            signing_key: EncodingKey::from_ec_der(pkcs8.as_ref()),
            end_session: AtomicBool::new(true),
            discovery_available: AtomicBool::new(true),
            discovery_requests: AtomicUsize::new(0),
            discovery_overrides: Mutex::new(serde_json::Map::new()),
            discovery_length: Mutex::new(None),
            grants: Mutex::new(HashMap::new()),
        });
        let router = Router::new()
            .route("/.well-known/openid-configuration", routing::get(discovery))
            .route("/jwks", routing::get(jwks))
            .route("/token", routing::post(token))
            .with_state(Arc::clone(&state));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { issuer, state, server }
    }

    /// Browser settings for [`ORIGIN`] that trust this provider.
    pub(super) fn config(&self) -> WebConfig {
        WebConfig {
            origin: ORIGIN.parse().unwrap(),
            issuer: openidconnect::IssuerUrl::new(self.issuer.clone()).unwrap(),
            profile: Some(format!("{}/account", self.issuer).parse().unwrap()),
            client_id: CLIENT_ID.to_owned(),
            client_secret: CLIENT_SECRET.to_owned(),
            timeout: std::time::Duration::from_secs(5),
            #[cfg(feature = "local-dev")]
            development_ca: None,
        }
    }

    /// The complete browser router signed in through this provider, as the server mounts it.
    ///
    /// # Panics
    /// Panics if the provider's metadata cannot be loaded.
    pub(super) async fn app(&self, pool: &PgPool, photos: &tempfile::TempDir) -> SignInApp {
        self.app_with_uploads(pool, photos, default_uploads()).await
    }

    /// The complete browser router, with note uploads received and processed under `uploads`.
    ///
    /// # Panics
    /// Panics if the provider's metadata cannot be loaded.
    pub(super) async fn app_with_uploads(
        &self,
        pool: &PgPool,
        photos: &tempfile::TempDir,
        uploads: UploadPolicy,
    ) -> SignInApp {
        let admission = Arc::new(Admission::default());
        let router = self
            .router_with_uploads(pool, photos, uploads)
            .await
            .unwrap()
            .layer(axum::Extension(Arc::clone(&admission)));
        SignInApp { router, admission }
    }

    /// Build the browser router, which fails when the provider's metadata is unusable.
    pub(super) async fn try_router(&self, pool: &PgPool, photos: &tempfile::TempDir) -> Result<Router, ()> {
        self.router_with_uploads(pool, photos, default_uploads()).await
    }

    /// Browser state for this provider whose database is never contacted, for provider metadata tests.
    pub(super) fn state(&self) -> BrowserState {
        let config = self.config();
        BrowserState {
            pool: PgPool::connect_lazy("postgres://fieldlog@127.0.0.1:1/unused").unwrap(),
            photo_delete_notify: Arc::new(tokio::sync::Notify::new()),
            http: super::build_oidc_http(&config).unwrap(),
            config,
            provider: Arc::default(),
            login_budget: Arc::default(),
        }
    }

    /// Replace or add a field of the discovery document, such as an endpoint on another origin.
    pub(super) fn override_discovery(&self, field: &str, value: Value) {
        self.state
            .discovery_overrides
            .lock()
            .unwrap()
            .insert(field.to_owned(), value);
    }

    /// Pad the discovery document with spaces to exactly `length` bytes.
    pub(super) fn pad_discovery_to(&self, length: usize) {
        *self.state.discovery_length.lock().unwrap() = Some(length);
    }

    /// Stop or resume advertising the end-session endpoint in discovery.
    pub(super) fn advertise_end_session(&self, advertised: bool) {
        self.state.end_session.store(advertised, Ordering::SeqCst);
    }

    /// Make discovery fail with a server error, or serve it again.
    pub(super) fn set_discovery_available(&self, available: bool) {
        self.state.discovery_available.store(available, Ordering::SeqCst);
    }

    /// How many discovery documents the provider has served or refused.
    pub(super) fn discovery_requests(&self) -> usize {
        self.state.discovery_requests.load(Ordering::SeqCst)
    }

    /// Act as the person signing in at the authorization URL the app redirected to.
    ///
    /// `adjust` may change the ID token claims, which start from [`Self::id_claims`] with the request's nonce.
    /// Returns the callback path and query the provider would send the browser back with.
    pub(super) fn authorize(&self, authorization_url: &str, subject: &str, adjust: impl FnOnce(&mut Value)) -> String {
        let url = url::Url::parse(authorization_url).unwrap();
        let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(query["client_id"], CLIENT_ID);
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["code_challenge_method"], "S256");
        let mut claims = self.id_claims(subject);
        claims["nonce"] = json!(query["nonce"]);
        adjust(&mut claims);
        let code = format!("code-{}", uuid::Uuid::now_v7());
        self.state.grants.lock().unwrap().insert(
            code.clone(),
            Grant {
                challenge: query["code_challenge"].clone(),
                redirect_uri: query["redirect_uri"].clone(),
                claims,
            },
        );
        let state = url::form_urlencoded::byte_serialize(query["state"].as_bytes()).collect::<String>();
        format!("/auth/callback?code={code}&state={state}")
    }

    /// Claims of a valid ID token for `subject` with a verified email, issued now and valid for five minutes.
    pub(super) fn id_claims(&self, subject: &str) -> Value {
        let now = super::unix_seconds().unwrap();
        json!({
            "iss": self.issuer,
            "aud": CLIENT_ID,
            "sub": subject,
            "iat": now,
            "exp": now.checked_add(300).unwrap(),
            "auth_time": now,
            "email_verified": true,
            "sid": format!("sid-{subject}"),
        })
    }

    /// Claims of a valid back-channel logout token naming the given provider session and subject.
    pub(super) fn logout_claims(&self, sid: Option<&str>, subject: Option<&str>) -> Value {
        let mut claims = json!({
            "iss": self.issuer,
            "aud": CLIENT_ID,
            "iat": super::unix_seconds().unwrap(),
            "jti": uuid::Uuid::now_v7().to_string(),
            "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
        });
        if let Some(sid) = sid {
            claims["sid"] = json!(sid);
        }
        if let Some(subject) = subject {
            claims["sub"] = json!(subject);
        }
        claims
    }

    /// Sign `claims` with the provider's advertised key.
    pub(super) fn sign(&self, claims: &Value) -> String {
        sign(&self.state.signing_key, claims)
    }

    async fn router_with_uploads(
        &self,
        pool: &PgPool,
        photos: &tempfile::TempDir,
        uploads: UploadPolicy,
    ) -> Result<Router, ()> {
        let photos = Arc::new(PhotoStore::local_dir(photos.path().to_path_buf()).unwrap());
        let auth = Arc::new(Authenticator::new(AuthConfig::default()).unwrap());
        let app = AppState::new(pool.clone(), auth, photos);
        super::router(app, self.config(), std::time::Duration::from_secs(10), uploads).await
    }
}

impl Drop for TestProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// The `at_hash` claim that binds an ES256 ID token to [`ACCESS_TOKEN`].
pub(super) fn access_token_hash() -> String {
    let digest = Sha256::digest(ACCESS_TOKEN.as_bytes());
    URL_SAFE_NO_PAD.encode(digest.get(..16).unwrap())
}

/// Send `request` to `app`, adding the `Host` header of [`ORIGIN`].
pub(super) async fn send(app: &Router, request: Request<Body>) -> Response {
    let (mut parts, body) = request.into_parts();
    parts.headers.entry(header::HOST).or_insert(HOST.parse().unwrap());
    app.clone().oneshot(Request::from_parts(parts, body)).await.unwrap()
}

/// A GET request for `path` carrying `cookies`, joined into one `Cookie` header.
pub(super) fn get(path: &str, cookies: &[&str]) -> Request<Body> {
    let mut request = Request::get(path);
    if !cookies.is_empty() {
        request = request.header(header::COOKIE, cookies.join("; "));
    }
    request.body(Body::empty()).unwrap()
}

/// A same-origin form POST of `form` to `path` carrying `cookies`.
pub(super) fn post_form(path: &str, cookies: &[&str], form: &str) -> Request<Body> {
    let mut request = Request::post(path)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if !cookies.is_empty() {
        request = request.header(header::COOKIE, cookies.join("; "));
    }
    request.body(Body::from(form.to_owned())).unwrap()
}

/// The `name=value` pair the response sets for the cookie `name`, if it sets one.
pub(super) fn set_cookie(response: &Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split(';').next())
        .find(|pair| pair.split_once('=').is_some_and(|(cookie, _)| cookie == name))
        .map(str::to_owned)
}

/// The response's `Location` header.
pub(super) fn location(response: &Response) -> &str {
    response.headers()[header::LOCATION].to_str().unwrap()
}

/// The response body as text.
pub(super) async fn text(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// A pool for the database that `DATABASE_URL` names.
pub(super) async fn pool() -> PgPool {
    PgPool::connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap()
}

/// Sign `subject` in through `login` and return the callback response.
pub(super) async fn sign_in_to(
    app: &Router,
    provider: &TestProvider,
    subject: &str,
    login: &str,
    adjust: impl FnOnce(&mut Value),
) -> Response {
    let login = send(app, get(login, &[])).await;
    let browser = set_cookie(&login, BROWSER).unwrap();
    let callback = provider.authorize(location(&login), subject, adjust);
    send(app, get(&callback, &[&browser])).await
}

/// Sign `subject` in and return the session cookie pair.
pub(super) async fn signed_in(app: &Router, provider: &TestProvider, subject: &str) -> String {
    let response = sign_in_to(app, provider, subject, "/auth/login", |_| {}).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    set_cookie(&response, SESSION).unwrap()
}

/// The CSRF token of the newest session of `subject`.
pub(super) async fn csrf_of(pool: &PgPool, subject: &str) -> String {
    sqlx::query_scalar("SELECT csrf FROM web_sessions WHERE subject = $1 ORDER BY created_at DESC LIMIT 1")
        .bind(subject)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The upload limits the server uses by default, with a ten-second processing deadline.
fn default_uploads() -> UploadPolicy {
    UploadPolicy::new(crate::UploadTimeouts::default(), std::time::Duration::from_secs(10))
}

fn sign(key: &EncodingKey, claims: &Value) -> String {
    let mut header = Header::new(Algorithm::ES256);
    header.kid = Some(KEY_ID.to_owned());
    encode(&header, claims, key).unwrap()
}

async fn discovery(State(state): State<Arc<ProviderState>>) -> Response {
    state.discovery_requests.fetch_add(1, Ordering::SeqCst);
    if !state.discovery_available.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let mut document = json!({
        "issuer": state.issuer,
        "authorization_endpoint": format!("{}/authorize", state.issuer),
        "token_endpoint": format!("{}/token", state.issuer),
        "jwks_uri": format!("{}/jwks", state.issuer),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["ES256"],
    });
    if state.end_session.load(Ordering::SeqCst) {
        document["end_session_endpoint"] = json!(format!("{}/logout", state.issuer));
    }
    for (field, value) in state.discovery_overrides.lock().unwrap().iter() {
        document[field] = value.clone();
    }
    let mut body = document.to_string();
    let length = *state.discovery_length.lock().unwrap();
    if let Some(length) = length {
        let padding = length.checked_sub(body.len()).unwrap();
        body.insert_str(0, &" ".repeat(padding));
    }
    ([(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn jwks(State(state): State<Arc<ProviderState>>) -> Json<Value> {
    Json(state.jwks.clone())
}

async fn token(State(state): State<Arc<ProviderState>>, headers: HeaderMap, Form(form): Form<TokenForm>) -> Response {
    let credentials = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
    );
    if headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()) != Some(credentials.as_str()) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "invalid_client"}))).into_response();
    }
    let Some(grant) = state.grants.lock().unwrap().remove(&form.code) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"}))).into_response();
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(form.code_verifier.as_bytes()));
    if form.grant_type != "authorization_code"
        || challenge != grant.challenge
        || form.redirect_uri != grant.redirect_uri
    {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"}))).into_response();
    }
    Json(json!({
        "access_token": ACCESS_TOKEN,
        "token_type": "Bearer",
        "expires_in": 300,
        "id_token": sign(&state.signing_key, &grant.claims),
    }))
    .into_response()
}
