use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::{AccountProfile, AuthError, AuthPlatform, AuthSession, SignInIntent};
#[cfg(not(debug_assertions))]
use crate::DevelopmentTls;
use crate::{AuthenticatedTransport, FieldlogClient, FieldlogError};

#[cfg(debug_assertions)]
mod development_tls {
    use std::sync::atomic::AtomicUsize;

    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

    use super::*;
    use crate::DevelopmentTls;

    struct TlsServer {
        origin: String,
        root_pem: Vec<u8>,
        requests: Arc<AtomicUsize>,
        server: JoinHandle<()>,
    }

    #[derive(Clone, Copy)]
    enum Endpoint {
        Local,
        DifferentOrigin,
        Redirect,
    }

    impl TlsServer {
        async fn start(authorization: Endpoint, token: Endpoint, jwks: Endpoint, redirect_entries: bool) -> Self {
            let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
            ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
            ca_params.key_usages = vec![KeyUsagePurpose::DigitalSignature, KeyUsagePurpose::KeyCertSign];
            let ca_key = KeyPair::generate().unwrap();
            let root = ca_params.self_signed(&ca_key).unwrap();
            let issuer = Issuer::new(ca_params, ca_key);
            let key = KeyPair::generate().unwrap();
            let leaf = CertificateParams::new(vec!["localhost".to_owned()])
                .unwrap()
                .signed_by(&key, &issuer)
                .unwrap();
            let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
            let config = ServerConfig::builder_with_provider(Arc::new(
                tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], private_key)
            .unwrap();
            let acceptor = TlsAcceptor::from(Arc::new(config));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("https://localhost:{}", listener.local_addr().unwrap().port());
            let requests = Arc::new(AtomicUsize::new(0));
            let server_origin = origin.clone();
            let server_requests = requests.clone();
            let server = tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let acceptor = acceptor.clone();
                    let origin = server_origin.clone();
                    let requests = server_requests.clone();
                    tokio::spawn(async move {
                        let Ok(mut stream) = acceptor.accept(stream).await else {
                            return;
                        };
                        let mut request = Vec::new();
                        loop {
                            let mut buffer = [0; 1024];
                            let Ok(length) = stream.read(&mut buffer).await else {
                                return;
                            };
                            if length == 0 {
                                return;
                            }
                            request.extend_from_slice(&buffer[..length]);
                            if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                                break;
                            }
                        }
                        requests.fetch_add(1, Ordering::SeqCst);
                        let request = String::from_utf8(request).unwrap();
                        let path = request.lines().next().unwrap().split_whitespace().nth(1).unwrap();
                        let endpoint = |value| match value {
                            Endpoint::Local | Endpoint::Redirect => origin.clone(),
                            Endpoint::DifferentOrigin => "https://other.example".to_owned(),
                        };
                        if (path == "/jwks" && matches!(jwks, Endpoint::Redirect))
                            || (path == "/entries/changes" && redirect_entries)
                        {
                            stream
                                .write_all(
                                    b"HTTP/1.1 302 Found\r\nLocation: /redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await
                                .unwrap();
                            return;
                        }
                        let body = match path {
                            "/realm/.well-known/openid-configuration" => json!({
                                "issuer": format!("{origin}/realm"),
                                "authorization_endpoint": format!("{}/authorize", endpoint(authorization)),
                                "token_endpoint": format!("{}/token", endpoint(token)),
                                "jwks_uri": format!("{}/jwks", endpoint(jwks)),
                                "response_types_supported": ["code"],
                                "subject_types_supported": ["public"],
                                "id_token_signing_alg_values_supported": ["ES256"],
                            })
                            .to_string(),
                            "/jwks" => json!({"keys": []}).to_string(),
                            "/entries/changes" => r#"{"entries":[],"deleted_ids":[],"next_since":"1:1"}"#.to_owned(),
                            _ => "{}".to_owned(),
                        };
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        stream.write_all(response.as_bytes()).await.unwrap();
                    });
                }
            });
            Self {
                origin,
                root_pem: root.pem().into_bytes(),
                requests,
                server,
            }
        }

        fn trust(&self) -> DevelopmentTls {
            DevelopmentTls {
                origin: self.origin.clone(),
                root_pem: self.root_pem.clone(),
            }
        }

        fn session(&self, platform: Arc<TestPlatform>, trust: &DevelopmentTls) -> Result<Arc<AuthSession>, AuthError> {
            AuthSession::build(
                test_client(),
                format!("{}/realm", self.origin),
                platform,
                Some(trust),
                AuthenticatedTransport::Https,
            )
        }
    }

    impl Drop for TlsServer {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    #[tokio::test]
    async fn development_ca_verifies_api_certificates_and_the_exact_origin() {
        let provider = TestProvider::start(TokenDefect::None).await;
        let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
        session.sign_in().await.unwrap();
        let scope = session.account_scope().unwrap();
        let server = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Local, false).await;

        let client = FieldlogClient::new_authenticated_for_account_with_development_tls(
            &server.origin,
            session.clone(),
            &scope,
            server.trust(),
        )
        .unwrap();
        assert_eq!(client.list_entries().await.unwrap(), Vec::new());
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        assert!(
            FieldlogClient::new_authenticated_for_account(&server.origin, session.clone(), &scope)
                .unwrap()
                .list_entries()
                .await
                .is_err()
        );
        let wrong_root = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Local, false).await;
        let mut trust = server.trust();
        trust.root_pem = wrong_root.root_pem.clone();
        assert!(
            FieldlogClient::new_authenticated_for_account_with_development_tls(
                &server.origin,
                session.clone(),
                &scope,
                trust,
            )
            .unwrap()
            .list_entries()
            .await
            .is_err()
        );
        let ip_origin = server.origin.replace("localhost", "127.0.0.1");
        let mut ip_trust = server.trust();
        ip_trust.origin.clone_from(&ip_origin);
        assert!(
            FieldlogClient::new_authenticated_for_account_with_development_tls(
                &ip_origin,
                session.clone(),
                &scope,
                ip_trust
            )
            .unwrap()
            .list_entries()
            .await
            .is_err()
        );
        assert!(matches!(
            FieldlogClient::new_authenticated_for_account_with_development_tls(
                "https://other.example",
                session.clone(),
                &scope,
                server.trust(),
            ),
            Err(FieldlogError::InvalidInput { .. })
        ));
        assert_eq!(server.requests.load(Ordering::SeqCst), 1);
        let redirect = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Local, true).await;
        let client = FieldlogClient::new_authenticated_for_account_with_development_tls(
            &redirect.origin,
            session,
            &scope,
            redirect.trust(),
        )
        .unwrap();
        assert!(matches!(
            client.list_entries().await,
            Err(FieldlogError::Server { status: 302, .. })
        ));
        assert_eq!(redirect.requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn development_ca_limits_all_oidc_endpoints_to_its_origin() {
        let platform = TestPlatform::new(BrowserBehavior::Cancel);
        let server = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Local, false).await;
        assert!(matches!(
            server
                .session(platform.clone(), &server.trust())
                .unwrap()
                .sign_in()
                .await,
            Err(AuthError::Cancelled)
        ));
        assert_eq!(server.requests.load(Ordering::SeqCst), 2);
        let unrelated = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Local, false).await;
        let mut wrong_root = server.trust();
        wrong_root.root_pem = unrelated.root_pem.clone();
        assert!(matches!(
            server.session(platform.clone(), &wrong_root).unwrap().sign_in().await,
            Err(AuthError::Provider)
        ));
        let ip_origin = server.origin.replace("localhost", "127.0.0.1");
        let mut ip_trust = server.trust();
        ip_trust.origin.clone_from(&ip_origin);
        let mismatched_hostname = AuthSession::build(
            test_client(),
            format!("{ip_origin}/realm"),
            platform.clone(),
            Some(&ip_trust),
            AuthenticatedTransport::Https,
        )
        .unwrap();
        assert!(matches!(mismatched_hostname.sign_in().await, Err(AuthError::Provider)));
        assert_eq!(server.requests.load(Ordering::SeqCst), 2);

        let different_auth = TlsServer::start(Endpoint::DifferentOrigin, Endpoint::Local, Endpoint::Local, false).await;
        assert!(matches!(
            different_auth
                .session(platform.clone(), &different_auth.trust())
                .unwrap()
                .sign_in()
                .await,
            Err(AuthError::InvalidProvider)
        ));
        let different_token =
            TlsServer::start(Endpoint::Local, Endpoint::DifferentOrigin, Endpoint::Local, false).await;
        assert!(matches!(
            different_token
                .session(platform.clone(), &different_token.trust())
                .unwrap()
                .sign_in()
                .await,
            Err(AuthError::InvalidProvider)
        ));
        assert_eq!(different_token.requests.load(Ordering::SeqCst), 2);
        let different_jwks = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::DifferentOrigin, false).await;
        assert!(matches!(
            different_jwks
                .session(platform.clone(), &different_jwks.trust())
                .unwrap()
                .sign_in()
                .await,
            Err(AuthError::Provider)
        ));
        assert_eq!(different_jwks.requests.load(Ordering::SeqCst), 1);
        let redirected_jwks = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Redirect, false).await;
        assert!(matches!(
            redirected_jwks
                .session(platform.clone(), &redirected_jwks.trust())
                .unwrap()
                .sign_in()
                .await,
            Err(AuthError::Provider)
        ));
        assert_eq!(redirected_jwks.requests.load(Ordering::SeqCst), 2);
        let mut wrong_origin = server.trust();
        wrong_origin.origin = "https://other.example".to_owned();
        assert!(matches!(
            server.session(platform, &wrong_origin),
            Err(AuthError::InvalidProvider)
        ));
    }

    #[tokio::test]
    async fn development_ca_rejects_invalid_origins_and_certificates() {
        let provider = TestProvider::start(TokenDefect::None).await;
        let platform = TestPlatform::new(BrowserBehavior::Complete);
        let session = provider.session(platform.clone());
        session.sign_in().await.unwrap();
        let scope = session.account_scope().unwrap();
        let server = TlsServer::start(Endpoint::Local, Endpoint::Local, Endpoint::Local, false).await;

        let mut configurations = Vec::new();
        for origin in [
            server.origin.replacen("https://", "http://", 1),
            server.origin.replace("localhost", "other.example"),
            server.origin.replacen("https://", "https://user@", 1),
            format!("{}/path", server.origin),
            format!("{}/?query=1", server.origin),
            format!("{}/#fragment", server.origin),
        ] {
            configurations.push(DevelopmentTls {
                origin,
                root_pem: server.root_pem.clone(),
            });
        }
        let mut multiple_roots = server.root_pem.clone();
        multiple_roots.extend_from_slice(&server.root_pem);
        for root_pem in [
            Vec::new(),
            b"not a certificate".to_vec(),
            b"-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n".to_vec(),
            multiple_roots,
            vec![b'x'; 65_537],
        ] {
            configurations.push(DevelopmentTls {
                origin: server.origin.clone(),
                root_pem,
            });
        }
        for trust in configurations {
            assert!(
                matches!(
                    server.session(platform.clone(), &trust),
                    Err(AuthError::InvalidProvider)
                ),
                "invalid issuer trust configuration: {} ({} bytes)",
                trust.origin,
                trust.root_pem.len()
            );
            assert!(
                matches!(
                    FieldlogClient::new_authenticated_for_account_with_development_tls(
                        &server.origin,
                        session.clone(),
                        &scope,
                        trust.clone(),
                    ),
                    Err(FieldlogError::InvalidInput { .. })
                ),
                "invalid API trust configuration: {} ({} bytes)",
                trust.origin,
                trust.root_pem.len()
            );
        }
        assert_eq!(server.requests.load(Ordering::SeqCst), 0);
    }
}

const CLIENT_ID: &str = "fieldlog-ios";
const REDIRECT_URI: &str = "dev.fieldlog.app:/oauth2redirect";
const ACCESS_TOKEN: &str = "synthetic-access-token";
const REFRESH_TOKEN: &str = "synthetic-refresh-token";
const ROTATED_REFRESH_TOKEN: &str = "synthetic-rotated-refresh-token";

struct TestProvider {
    issuer: String,
    state: Arc<ProviderState>,
    server: JoinHandle<()>,
}

struct ProviderState {
    issuer: String,
    keys: Mutex<SigningKey>,
    token_defect: TokenDefect,
    reject_refresh: AtomicBool,
    refresh_unavailable: AtomicBool,
    stale_authentication: AtomicBool,
    /// Rotates the token of the next refresh, then waits for `release_refresh` before answering.
    hold_refresh: AtomicBool,
    refresh_rotated: Notify,
    release_refresh: Notify,
    subject: Mutex<String>,
    requests: Mutex<ProviderRequests>,
}

/// The key the provider signs ID tokens with, and the JWKS that publishes it.
struct SigningKey {
    id: &'static str,
    jwks: Value,
    encoding: EncodingKey,
}

#[derive(Default)]
struct ProviderRequests {
    discoveries: usize,
    refresh_error: Option<&'static str>,
    authorization: Option<Authorization>,
    code_exchanges: usize,
    expected_refresh: Option<&'static str>,
    refresh_tokens: Vec<String>,
    revoked: Option<String>,
    entry_requests: usize,
    account_deletions: usize,
    deletion_bearer: Option<String>,
    receipt: Option<uuid::Uuid>,
    unknown_receipt: bool,
    lost_response: bool,
}

#[derive(Clone, Deserialize)]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    scope: String,
    state: String,
    nonce: String,
    code_challenge: String,
    code_challenge_method: String,
    prompt: Option<String>,
    max_age: Option<u64>,
    audience: Option<String>,
}

#[derive(Deserialize)]
struct TokenRequest {
    grant_type: String,
    client_id: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}

struct TestPlatform {
    behavior: BrowserBehavior,
    http: reqwest::Client,
    fail_refresh_save: AtomicBool,
    fail_rotated_save: AtomicBool,
    hold_browser: AtomicBool,
    browser_opened: Notify,
    release_browser: Notify,
    fail_clear: AtomicBool,
    secrets: Mutex<HashMap<String, String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenDefect {
    None,
    Issuer,
    Audience,
    AdditionalAudience,
    AuthorizedParty,
    NoAuthorizedParty,
    Expired,
    Nonce,
    Signature,
    AccessTokenHash,
}

#[derive(Clone, Copy)]
enum BrowserBehavior {
    Complete,
    Cancel,
    WrongState,
    WrongRedirect,
}

impl TestProvider {
    async fn start(token_defect: TokenDefect) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(ProviderState {
            issuer: issuer.clone(),
            keys: Mutex::new(SigningKey::generate("test-key")),
            token_defect,
            reject_refresh: AtomicBool::new(false),
            refresh_unavailable: AtomicBool::new(false),
            stale_authentication: AtomicBool::new(false),
            hold_refresh: AtomicBool::new(false),
            refresh_rotated: Notify::new(),
            release_refresh: Notify::new(),
            subject: Mutex::new("test-account".to_owned()),
            requests: Mutex::new(ProviderRequests::default()),
        });
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/revoke", post(revoke))
            .route("/entries/changes", get(entries))
            .route("/account", delete(delete_account))
            .route("/account/deletion-status", post(deletion_status))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { issuer, state, server }
    }

    fn session(&self, platform: Arc<TestPlatform>) -> Arc<AuthSession> {
        AuthSession::build(
            test_client(),
            self.issuer.clone(),
            platform,
            None,
            AuthenticatedTransport::TestLoopbackHttp,
        )
        .unwrap()
    }

    fn client(&self, session: Arc<AuthSession>) -> Result<Arc<FieldlogClient>, FieldlogError> {
        FieldlogClient::build(
            &self.issuer,
            Some(session),
            None,
            AuthenticatedTransport::TestLoopbackHttp,
        )
    }
}

impl SigningKey {
    /// A new P-256 key published under `id`.
    fn generate(id: &'static str) -> Self {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let pkcs8 = key.to_pkcs8v1().unwrap();
        let point = key.public_key().as_ref();
        let (x, y) = point.get(1..).unwrap().split_at(32);
        Self {
            id,
            jwks: json!({"keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": id,
                "alg": "ES256",
                "use": "sig",
                "x": URL_SAFE_NO_PAD.encode(x),
                "y": URL_SAFE_NO_PAD.encode(y),
            }]}),
            encoding: EncodingKey::from_ec_der(pkcs8.as_ref()),
        }
    }
}

impl Drop for TestProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl TestPlatform {
    fn new(behavior: BrowserBehavior) -> Arc<Self> {
        Arc::new(Self {
            behavior,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            fail_refresh_save: AtomicBool::new(false),
            fail_rotated_save: AtomicBool::new(false),
            hold_browser: AtomicBool::new(false),
            browser_opened: Notify::new(),
            release_browser: Notify::new(),
            fail_clear: AtomicBool::new(false),
            secrets: Mutex::new(HashMap::new()),
        })
    }
}

#[async_trait::async_trait]
impl AuthPlatform for TestPlatform {
    async fn authorize(&self, url: String) -> Result<Option<String>, AuthError> {
        if self.hold_browser.load(Ordering::SeqCst) {
            self.browser_opened.notify_one();
            self.release_browser.notified().await;
        }
        if matches!(self.behavior, BrowserBehavior::Cancel) {
            return Ok(None);
        }
        let response = self.http.get(url).send().await.map_err(|_| AuthError::Platform)?;
        if response.status() != StatusCode::FOUND {
            return Err(AuthError::Platform);
        }
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or(AuthError::Platform)?;
        let mut callback = reqwest::Url::parse(location).map_err(|_| AuthError::Platform)?;
        match self.behavior {
            BrowserBehavior::WrongState => {
                let code = callback
                    .query_pairs()
                    .find(|(name, _)| name == "code")
                    .map(|(_, value)| value.into_owned())
                    .ok_or(AuthError::Platform)?;
                callback.set_query(None);
                callback
                    .query_pairs_mut()
                    .append_pair("code", &code)
                    .append_pair("state", "wrong");
            }
            BrowserBehavior::WrongRedirect => callback.set_path("/other"),
            BrowserBehavior::Complete | BrowserBehavior::Cancel => {}
        }
        Ok(Some(callback.to_string()))
    }

    fn load_secret(&self, key: String) -> Result<Option<String>, AuthError> {
        Ok(self.secrets.lock().map_err(|_| AuthError::Platform)?.get(&key).cloned())
    }

    fn save_secret(&self, key: String, value: String) -> Result<(), AuthError> {
        if value == REFRESH_TOKEN && self.fail_refresh_save.swap(false, Ordering::SeqCst) {
            return Err(AuthError::Platform);
        }
        if value == ROTATED_REFRESH_TOKEN && self.fail_rotated_save.load(Ordering::SeqCst) {
            return Err(AuthError::Platform);
        }
        self.secrets.lock().map_err(|_| AuthError::Platform)?.insert(key, value);
        Ok(())
    }

    fn clear_secret(&self, key: String) -> Result<(), AuthError> {
        if self.fail_clear.load(Ordering::SeqCst) {
            return Err(AuthError::Platform);
        }
        self.secrets.lock().map_err(|_| AuthError::Platform)?.remove(&key);
        Ok(())
    }

    fn preferred_language(&self) -> Option<String> {
        Some("fi-FI".to_owned())
    }
}

pub(super) fn test_client() -> super::OidcClient {
    super::OidcClient {
        client_id: CLIENT_ID,
        callback: REDIRECT_URI,
        audience: Some("fieldlog-api"),
        extra_scopes: vec!["notes:write".into()],
        profile: Some("https://id.example/profile".into()),
    }
}

async fn discovery(State(state): State<Arc<ProviderState>>) -> Json<Value> {
    let mut requests = state.requests.lock().unwrap();
    requests.discoveries = requests.discoveries.saturating_add(1);
    drop(requests);
    Json(json!({
        "issuer": state.issuer,
        "authorization_endpoint": format!("{}/authorize", state.issuer),
        "token_endpoint": format!("{}/token", state.issuer),
        "revocation_endpoint": format!("{}/revoke", state.issuer),
        "jwks_uri": format!("{}/jwks", state.issuer),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn revoke(State(state): State<Arc<ProviderState>>, Form(form): Form<HashMap<String, String>>) -> StatusCode {
    assert_eq!(form.get("client_id").map(String::as_str), Some(CLIENT_ID));
    assert_eq!(form.get("token_type_hint").map(String::as_str), Some("refresh_token"));
    state.requests.lock().unwrap().revoked = form.get("token").cloned();
    StatusCode::OK
}

async fn jwks(State(state): State<Arc<ProviderState>>) -> Json<Value> {
    Json(state.keys.lock().unwrap().jwks.clone())
}

async fn entries(State(state): State<Arc<ProviderState>>, headers: HeaderMap) -> Response {
    if headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()) != Some("Bearer synthetic-access-token")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut requests = state.requests.lock().unwrap();
    requests.entry_requests = requests.entry_requests.saturating_add(1);
    drop(requests);
    Json(json!({"entries": [], "deleted_ids": [], "next_since": "1:1"})).into_response()
}

async fn delete_account(
    State(state): State<Arc<ProviderState>>,
    headers: HeaderMap,
    Json(receipt): Json<api_types::DeletionReceipt>,
) -> Response {
    let bearer = headers.get(header::AUTHORIZATION).unwrap().to_str().unwrap();
    assert!(headers.contains_key(api_types::DELETION_REAUTH_HEADER));
    assert_eq!(receipt.receipt.get_version(), Some(uuid::Version::Random));
    let mut requests = state.requests.lock().unwrap();
    assert_eq!(
        requests.authorization.as_ref().unwrap().prompt.as_deref(),
        Some("login")
    );
    assert_eq!(requests.authorization.as_ref().unwrap().max_age, Some(0));
    if let Some(first) = requests.receipt {
        assert_eq!(first, receipt.receipt);
    }
    requests.receipt = Some(receipt.receipt);
    requests.account_deletions = requests.account_deletions.saturating_add(1);
    requests.deletion_bearer = Some(bearer.to_owned());
    let lost = requests.lost_response;
    drop(requests);
    if lost {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    Json(api_types::DeletionStatus { provider_pending: true }).into_response()
}

async fn deletion_status(
    State(state): State<Arc<ProviderState>>,
    headers: HeaderMap,
    Json(receipt): Json<api_types::DeletionReceipt>,
) -> Response {
    assert!(!headers.contains_key(header::AUTHORIZATION));
    assert!(!headers.contains_key(api_types::DELETION_REAUTH_HEADER));
    let requests = state.requests.lock().unwrap();
    let found = !requests.unknown_receipt && requests.receipt == Some(receipt.receipt);
    drop(requests);
    if !found {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(api_types::DeletionStatus {
        provider_pending: false,
    })
    .into_response()
}

async fn authorize(State(state): State<Arc<ProviderState>>, Query(request): Query<Authorization>) -> Response {
    if request.client_id != CLIENT_ID
        || request.redirect_uri != REDIRECT_URI
        || request.response_type != "code"
        || request.code_challenge_method != "S256"
        || !request.scope.split_whitespace().any(|scope| scope == "openid")
        || (request.prompt.as_deref() != Some("login")
            && !request.scope.split_whitespace().any(|scope| scope == "offline_access"))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut redirect = reqwest::Url::parse(REDIRECT_URI).unwrap();
    redirect
        .query_pairs_mut()
        .append_pair("code", "test-code")
        .append_pair("state", &request.state);
    state.requests.lock().unwrap().authorization = Some(request);
    (StatusCode::FOUND, [(header::LOCATION, redirect.to_string())]).into_response()
}

async fn token(State(state): State<Arc<ProviderState>>, Form(request): Form<TokenRequest>) -> Response {
    let refresh = request.refresh_token.is_some();
    let response = exchange_token(&state, request);
    if refresh && state.hold_refresh.swap(false, Ordering::SeqCst) {
        state.refresh_rotated.notify_one();
        state.release_refresh.notified().await;
    }
    response
}

/// Answer one token request and record it.
fn exchange_token(state: &ProviderState, request: TokenRequest) -> Response {
    if request.client_id != CLIENT_ID {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut requests = state.requests.lock().unwrap();
    match request.grant_type.as_str() {
        "authorization_code" => {
            requests.code_exchanges = requests.code_exchanges.saturating_add(1);
            let Some(authorization) = &requests.authorization else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let Some(verifier) = request.code_verifier else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            if request.code.as_deref() != Some("test-code")
                || request.redirect_uri.as_deref() != Some(REDIRECT_URI)
                || URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) != authorization.code_challenge
            {
                return StatusCode::BAD_REQUEST.into_response();
            }
            // A login that only proves an account deletion never becomes the session.
            let starts_session = authorization.prompt.as_deref() != Some("login");
            let access = if starts_session {
                ACCESS_TOKEN
            } else {
                "synthetic-fresh-bearer"
            };
            let id_token = id_token(state, &authorization.nonce, access);
            if starts_session {
                requests.expected_refresh = Some(REFRESH_TOKEN);
            }
            drop(requests);
            Json(json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": 300,
                "refresh_token": REFRESH_TOKEN,
                "id_token": id_token,
            }))
            .into_response()
        }
        "refresh_token" => {
            let Some(refresh_token) = request.refresh_token else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let expected_refresh = requests.expected_refresh;
            requests.refresh_tokens.push(refresh_token.clone());
            if state.refresh_unavailable.load(Ordering::SeqCst) {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if let Some(error) = requests.refresh_error {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": error}))).into_response();
            }
            if state.reject_refresh.load(Ordering::SeqCst) || expected_refresh != Some(refresh_token.as_str()) {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"}))).into_response();
            }
            requests.expected_refresh = Some(ROTATED_REFRESH_TOKEN);
            drop(requests);
            Json(json!({
                "access_token": "synthetic-refreshed-access-token",
                "token_type": "Bearer",
                "expires_in": 300,
                "refresh_token": ROTATED_REFRESH_TOKEN,
            }))
            .into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

fn id_token(state: &ProviderState, nonce: &str, access: &str) -> String {
    let now = jsonwebtoken::get_current_timestamp();
    let access_hash = Sha256::digest(access.as_bytes());
    let access_hash = URL_SAFE_NO_PAD.encode(access_hash.get(..16).unwrap());
    let mut claims = json!({
        "iss": state.issuer,
        "sub": *state.subject.lock().unwrap(),
        "aud": CLIENT_ID,
        "azp": CLIENT_ID,
        "exp": now.saturating_add(300),
        "iat": now,
        "auth_time": if state.stale_authentication.load(Ordering::SeqCst) { now.saturating_sub(301) } else { now },
        "nonce": nonce,
        "at_hash": access_hash,
        "name": "Test Person",
        "email": "person@example.test",
    });
    match state.token_defect {
        TokenDefect::Issuer => claims["iss"] = json!("https://wrong.example"),
        TokenDefect::Audience => claims["aud"] = json!("wrong-client"),
        TokenDefect::AdditionalAudience => claims["aud"] = json!([CLIENT_ID, "unrelated"]),
        TokenDefect::AuthorizedParty => claims["azp"] = json!("other-client"),
        TokenDefect::NoAuthorizedParty => {
            claims.as_object_mut().unwrap().remove("azp");
        }
        TokenDefect::Expired => claims["exp"] = json!(now.saturating_sub(300)),
        TokenDefect::Nonce => claims["nonce"] = json!("wrong-nonce"),
        TokenDefect::AccessTokenHash => claims["at_hash"] = json!("wrong-access-token-hash"),
        TokenDefect::None | TokenDefect::Signature => {}
    }
    let mut header = Header::new(Algorithm::ES256);
    let keys = state.keys.lock().unwrap();
    header.kid = Some(keys.id.to_owned());
    let signed = encode(&header, &claims, &keys.encoding).unwrap();
    drop(keys);
    if state.token_defect == TokenDefect::Signature {
        let (payload, signature) = signed.rsplit_once('.').unwrap();
        let first = if signature.starts_with('A') { 'B' } else { 'A' };
        format!("{payload}.{first}{}", signature.get(1..).unwrap())
    } else {
        signed
    }
}

#[tokio::test]
async fn sign_in_refresh_rotation_and_sign_out_survive_session_recreation() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());

    session.sign_in().await.unwrap();
    let account_scope = session.account_scope().unwrap();
    assert_eq!(session.access_token().await.unwrap(), ACCESS_TOKEN);
    assert_eq!(
        provider.state.requests.lock().unwrap().refresh_tokens,
        Vec::<String>::new()
    );

    let reopened = provider.session(platform.clone());
    assert_eq!(reopened.account_scope().unwrap(), account_scope);
    let (first, second) = tokio::join!(reopened.access_token(), reopened.access_token());
    assert_eq!(first.unwrap(), "synthetic-refreshed-access-token");
    assert_eq!(second.unwrap(), "synthetic-refreshed-access-token");
    assert_eq!(provider.state.requests.lock().unwrap().refresh_tokens, [REFRESH_TOKEN]);

    let reopened_again = provider.session(platform.clone());
    assert_eq!(
        reopened_again.access_token().await.unwrap(),
        "synthetic-refreshed-access-token"
    );
    assert_eq!(
        provider.state.requests.lock().unwrap().refresh_tokens,
        [REFRESH_TOKEN, ROTATED_REFRESH_TOKEN]
    );
    reopened_again.sign_out().await.unwrap();
    assert_eq!(
        provider.state.requests.lock().unwrap().revoked.as_deref(),
        Some(ROTATED_REFRESH_TOKEN)
    );
    assert!(matches!(
        reopened_again.access_token().await,
        Err(AuthError::NotSignedIn)
    ));
    assert!(matches!(reopened_again.account_scope(), Err(AuthError::NotSignedIn)));
    assert!(platform.secrets.lock().unwrap().is_empty());
}

#[test]
fn unconfigured_issuers_do_not_offer_registration() {
    for issuer in ["https://id.example.test", "https://id.example.test/custom"] {
        assert!(!super::broker_options(issuer).registration);
    }
}

#[tokio::test]
async fn sign_in_intents_open_the_matching_provider_page_and_store_the_profile() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    let cases = [
        (SignInIntent::SignIn, None),
        (SignInIntent::CreateAccount, Some("create")),
    ];
    for (intent, expected_prompt) in cases {
        session.sign_in_with(intent).await.unwrap();
        let scope = {
            let requests = provider.state.requests.lock().unwrap();
            let authorization = requests.authorization.as_ref().unwrap();
            assert_eq!(authorization.prompt.as_deref(), expected_prompt);
            let scope = authorization.scope.clone();
            drop(requests);
            scope
        };
        assert!(scope.split_whitespace().any(|scope| scope == "email"));
        assert!(scope.split_whitespace().any(|scope| scope == "notes:write"));
    }
    assert_eq!(
        session.account_profile().unwrap(),
        AccountProfile {
            display_name: Some("Test Person".into()),
            email: Some("person@example.test".into()),
        }
    );
    assert_eq!(session.account_management_url(), test_client().profile);

    session.sign_out().await.unwrap();
    assert!(matches!(session.account_profile(), Err(AuthError::NotSignedIn)));
    assert!(platform.secrets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancelled_or_invalid_callbacks_do_not_exchange_codes_or_store_secrets() {
    for behavior in [
        BrowserBehavior::Cancel,
        BrowserBehavior::WrongState,
        BrowserBehavior::WrongRedirect,
    ] {
        let provider = TestProvider::start(TokenDefect::None).await;
        let platform = TestPlatform::new(behavior);
        let error = provider.session(platform.clone()).sign_in().await.unwrap_err();
        if matches!(behavior, BrowserBehavior::Cancel) {
            assert!(matches!(error, AuthError::Cancelled));
        } else {
            assert!(matches!(error, AuthError::InvalidCallback));
        }
        assert_eq!(provider.state.requests.lock().unwrap().code_exchanges, 0);
        assert!(platform.secrets.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn invalid_id_tokens_never_create_a_session() {
    for defect in [
        TokenDefect::Issuer,
        TokenDefect::Audience,
        TokenDefect::AdditionalAudience,
        TokenDefect::AuthorizedParty,
        TokenDefect::Expired,
        TokenDefect::Nonce,
        TokenDefect::Signature,
        TokenDefect::AccessTokenHash,
    ] {
        let provider = TestProvider::start(defect).await;
        let platform = TestPlatform::new(BrowserBehavior::Complete);
        let session = provider.session(platform.clone());
        assert!(matches!(session.sign_in().await, Err(AuthError::InvalidProvider)));
        assert!(matches!(session.account_scope(), Err(AuthError::NotSignedIn)));
        assert!(platform.secrets.lock().unwrap().is_empty());
        assert_eq!(provider.state.requests.lock().unwrap().code_exchanges, 1);
    }
}

#[tokio::test]
async fn rejected_refresh_clears_the_session_and_requires_sign_in() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let reopened = provider.session(platform.clone());
    reopened.account_scope().unwrap();
    provider.state.reject_refresh.store(true, Ordering::SeqCst);

    assert!(matches!(reopened.access_token().await, Err(AuthError::NotSignedIn)));
    assert!(matches!(reopened.account_scope(), Err(AuthError::NotSignedIn)));
    assert!(platform.secrets.lock().unwrap().is_empty());
    assert!(matches!(reopened.access_token().await, Err(AuthError::NotSignedIn)));
    assert_eq!(provider.state.requests.lock().unwrap().refresh_tokens, [REFRESH_TOKEN]);
}

#[tokio::test]
async fn failed_account_switch_cannot_pair_a_new_identity_with_the_old_refresh_token() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();
    *provider.state.subject.lock().unwrap() = "another-account".to_owned();
    platform.fail_refresh_save.store(true, Ordering::SeqCst);

    assert!(matches!(session.sign_in().await, Err(AuthError::Platform)));
    let reopened = provider.session(platform.clone());
    assert!(matches!(reopened.account_scope(), Err(AuthError::NotSignedIn)));
    assert!(matches!(reopened.access_token().await, Err(AuthError::NotSignedIn)));
    assert!(platform.secrets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_existing_session_cannot_replay_or_sign_out_a_different_account() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let first = provider.session(platform.clone());
    first.sign_in().await.unwrap();
    let first_scope = first.account_scope().unwrap();
    assert_eq!(first.access_token().await.unwrap(), ACCESS_TOKEN);

    *provider.state.subject.lock().unwrap() = "another-account".to_owned();
    let second = provider.session(platform);
    second.sign_in().await.unwrap();
    assert_ne!(second.account_scope().unwrap(), first_scope);
    assert!(matches!(first.account_scope(), Err(AuthError::NotSignedIn)));
    assert!(matches!(first.access_token().await, Err(AuthError::NotSignedIn)));
    assert!(matches!(first.sign_out().await, Err(AuthError::NotSignedIn)));
    assert_eq!(second.access_token().await.unwrap(), ACCESS_TOKEN);
}

#[tokio::test]
async fn recreated_sessions_serialize_rotating_refresh_tokens() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let first = provider.session(platform.clone());
    let second = provider.session(platform);

    let (first_result, second_result) = tokio::join!(first.access_token(), second.access_token());
    assert_eq!(first_result.unwrap(), "synthetic-refreshed-access-token");
    assert_eq!(second_result.unwrap(), "synthetic-refreshed-access-token");
    assert_eq!(
        provider.state.requests.lock().unwrap().refresh_tokens,
        [REFRESH_TOKEN, ROTATED_REFRESH_TOKEN]
    );
}

#[tokio::test]
async fn authenticated_clients_remain_bound_to_their_original_account() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform);
    assert!(matches!(
        provider.client(session.clone()),
        Err(FieldlogError::Unauthenticated)
    ));

    session.sign_in().await.unwrap();
    let first_client = provider.client(session.clone()).unwrap();
    assert_eq!(first_client.list_entries().await.unwrap(), Vec::new());

    *provider.state.subject.lock().unwrap() = "another-account".to_owned();
    session.sign_in().await.unwrap();
    assert!(matches!(
        first_client.list_entries().await,
        Err(FieldlogError::Unauthenticated)
    ));
    assert_eq!(provider.state.requests.lock().unwrap().entry_requests, 1);
    let second_client = provider.client(session).unwrap();
    assert_eq!(second_client.list_entries().await.unwrap(), Vec::new());
}

#[tokio::test]
async fn rejected_api_bearer_locks_the_account_before_a_new_session_can_open_it() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let reopened = provider.session(platform.clone());
    let client = provider.client(reopened).unwrap();
    // The API accepts the initial bearer but rejects the rotated test bearer.
    assert!(matches!(
        client.list_entries().await,
        Err(FieldlogError::Unauthenticated)
    ));
    assert!(matches!(
        provider.session(platform).account_scope(),
        Err(AuthError::NotSignedIn)
    ));
}

#[tokio::test]
async fn api_requests_do_not_wait_for_an_open_sign_in_browser() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();

    platform.hold_browser.store(true, Ordering::SeqCst);
    let switching = Arc::clone(&session);
    let sign_in = tokio::spawn(async move { switching.sign_in().await });
    platform.browser_opened.notified().await;
    let token = tokio::time::timeout(std::time::Duration::from_secs(2), session.access_token()).await;
    assert_eq!(token.unwrap().unwrap(), ACCESS_TOKEN);

    platform.release_browser.notify_one();
    sign_in.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_failed_save_of_a_rotated_refresh_token_keeps_the_session() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let session = provider.session(platform.clone());
    let refresh_key = session.session_key().to_owned();

    platform.fail_rotated_save.store(true, Ordering::SeqCst);
    assert_eq!(
        session.access_token().await.unwrap(),
        "synthetic-refreshed-access-token"
    );
    assert_eq!(
        platform.secrets.lock().unwrap().get(&refresh_key).map(String::as_str),
        Some(REFRESH_TOKEN)
    );

    // The next refresh sends the rotated token the provider expects and saves it once storage works.
    platform.fail_rotated_save.store(false, Ordering::SeqCst);
    session.access_token.lock().await.take();
    assert_eq!(
        session.access_token().await.unwrap(),
        "synthetic-refreshed-access-token"
    );
    assert_eq!(
        provider.state.requests.lock().unwrap().refresh_tokens,
        [REFRESH_TOKEN, ROTATED_REFRESH_TOKEN]
    );
    assert_eq!(
        platform.secrets.lock().unwrap().get(&refresh_key).map(String::as_str),
        Some(ROTATED_REFRESH_TOKEN)
    );
}

#[tokio::test]
async fn a_failed_save_of_a_rotated_refresh_token_is_retried_while_the_access_token_is_fresh() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let session = provider.session(platform.clone());
    let refresh_key = session.session_key().to_owned();
    platform.fail_rotated_save.store(true, Ordering::SeqCst);
    session.access_token().await.unwrap();

    platform.fail_rotated_save.store(false, Ordering::SeqCst);
    session.access_token().await.unwrap();
    assert_eq!(
        platform.secrets.lock().unwrap().get(&refresh_key).map(String::as_str),
        Some(ROTATED_REFRESH_TOKEN)
    );
    assert_eq!(provider.state.requests.lock().unwrap().refresh_tokens, [REFRESH_TOKEN]);
}

#[tokio::test]
async fn a_rotated_refresh_token_is_kept_when_the_caller_is_cancelled() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let session = provider.session(platform.clone());
    let refresh_key = session.session_key().to_owned();

    provider.state.hold_refresh.store(true, Ordering::SeqCst);
    let calling = Arc::clone(&session);
    let caller = tokio::spawn(async move { calling.access_token().await });
    provider.state.refresh_rotated.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    provider.state.release_refresh.notify_one();

    // This waits for the running refresh and uses its result instead of sending the replaced token.
    assert_eq!(
        session.access_token().await.unwrap(),
        "synthetic-refreshed-access-token"
    );
    assert_eq!(
        platform.secrets.lock().unwrap().get(&refresh_key).map(String::as_str),
        Some(ROTATED_REFRESH_TOKEN)
    );
    session.access_token.lock().await.take();
    session.access_token().await.unwrap();
    assert_eq!(
        provider.state.requests.lock().unwrap().refresh_tokens,
        [REFRESH_TOKEN, ROTATED_REFRESH_TOKEN]
    );
}

#[tokio::test]
async fn transient_refresh_outage_after_api_401_returns_network_error_and_preserves_session() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let initial = provider.session(platform.clone());
    initial.sign_in().await.unwrap();
    let expected_scope = initial.account_scope().unwrap();

    // Reopen so the first access token comes from refresh (which the test API rejects with 401),
    // then make the provider temporarily unavailable during the retry refresh.
    let reopened = provider.session(platform.clone());
    let _ = reopened.access_token().await.unwrap();
    provider.state.refresh_unavailable.store(true, Ordering::SeqCst);
    let client = provider.client(reopened.clone()).unwrap();
    assert!(matches!(
        client.list_entries().await,
        Err(FieldlogError::Network { .. })
    ));
    assert_eq!(reopened.account_scope().unwrap(), expected_scope);
    assert_eq!(
        provider.session(platform.clone()).account_scope().unwrap(),
        expected_scope
    );

    // Once the provider returns a definitive invalid_grant rejection, the session is cleared.
    provider.state.refresh_unavailable.store(false, Ordering::SeqCst);
    provider.state.reject_refresh.store(true, Ordering::SeqCst);
    assert!(matches!(
        client.list_entries().await,
        Err(FieldlogError::Unauthenticated)
    ));
    assert!(matches!(
        provider.session(platform).account_scope(),
        Err(AuthError::NotSignedIn)
    ));
}

#[tokio::test]
async fn deleting_the_account_ends_the_local_session() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();
    assert_eq!(last_authorization(&provider).audience.as_deref(), Some("fieldlog-api"));
    let client = provider.client(session.clone()).unwrap();

    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let scope = session.account_scope().unwrap();
    let store = crate::OfflineStore::new_for_account(path, &provider.issuer, &scope).unwrap();
    let other = crate::OfflineStore::new_for_account(path, &provider.issuer, "other").unwrap();
    let draft = crate::LocalDraft {
        entry_id: None,
        title: "unfinished".into(),
        note: String::new(),
        remove_location: false,
        keep_photo_ids: None,
        base_revision: None,
        tags: Vec::new(),
        remove_audio: false,
    };
    store.save_draft(draft.clone()).unwrap();
    other.save_draft(draft.clone()).unwrap();
    assert_eq!(
        client.erase_account(path).await.unwrap(),
        crate::EraseState::ProviderPending
    );
    assert!(crate::account_erasure_pending(path).unwrap());
    // The fresh sign-in that proves the deletion asks for a new login and no API audience.
    let fresh = last_authorization(&provider);
    assert_eq!(fresh.prompt.as_deref(), Some("login"));
    assert_eq!(fresh.audience, None);
    assert_eq!(other.draft(None).unwrap(), Some(draft));
    assert!(store.draft(None).is_err());
    assert!(store.pending_saves().is_err());
    assert!(store.cache_entries(Vec::new()).is_err());
    assert!(matches!(session.account_scope(), Err(AuthError::NotSignedIn)));
    assert!(matches!(
        client.list_entries().await,
        Err(FieldlogError::Unauthenticated)
    ));
    let reopened = provider.session(platform.clone());
    assert_eq!(
        reopened
            .resume_erasure(
                path,
                "http://127.0.0.1:9",
                None,
                AuthenticatedTransport::TestLoopbackHttp,
                false
            )
            .await
            .unwrap_err(),
        crate::EraseError::Configuration
    );
    assert_eq!(
        reopened
            .resume_erasure(
                path,
                &provider.issuer,
                None,
                AuthenticatedTransport::TestLoopbackHttp,
                false
            )
            .await
            .unwrap(),
        crate::EraseState::Complete
    );
    assert!(!crate::account_erasure_pending(path).unwrap());
    assert!(platform.secrets.lock().unwrap().is_empty());
    assert_eq!(
        client.erase_account(path).await.unwrap_err(),
        crate::EraseError::IdentityMismatch
    );
    let requests = provider.state.requests.lock().unwrap();
    assert_eq!(requests.account_deletions, 1);
    assert_eq!(
        requests.deletion_bearer.as_deref(),
        Some("Bearer synthetic-access-token")
    );
    drop(requests);
}

#[tokio::test]
async fn an_access_token_that_expires_during_the_deletion_sign_in_is_refreshed() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();
    let client = provider.client(session.clone()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap().to_owned();
    let expire_during_sign_in = async || {
        platform.browser_opened.notified().await;
        session.access_token.lock().await.take();
        platform.release_browser.notify_one();
    };

    // Without a new token there is no deletion request, so the account and the device data stay.
    platform.hold_browser.store(true, Ordering::SeqCst);
    provider.state.refresh_unavailable.store(true, Ordering::SeqCst);
    let (failed, ()) = tokio::join!(client.erase_account(&path), expire_during_sign_in());
    assert_eq!(failed.unwrap_err(), crate::EraseError::Reauthentication);
    assert!(!crate::account_erasure_pending(&path).unwrap());
    assert_eq!(provider.state.requests.lock().unwrap().account_deletions, 0);

    provider.state.refresh_unavailable.store(false, Ordering::SeqCst);
    platform.hold_browser.store(false, Ordering::SeqCst);
    session.sign_in().await.unwrap();
    platform.hold_browser.store(true, Ordering::SeqCst);
    let (erased, ()) = tokio::join!(client.erase_account(&path), expire_during_sign_in());
    assert_eq!(erased.unwrap(), crate::EraseState::ProviderPending);
    assert_eq!(
        provider.state.requests.lock().unwrap().deletion_bearer.as_deref(),
        Some("Bearer synthetic-refreshed-access-token")
    );
}

#[tokio::test]
async fn changed_browser_account_preserves_original_session_without_sending() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
    session.sign_in().await.unwrap();
    let scope = session.account_scope().unwrap();
    let client = provider.client(session.clone()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let marker = root.path().join("account-erasure-v1.json");
    std::fs::write(&marker, b"invalid marker").unwrap();
    assert_eq!(
        crate::account_erasure_pending(path).unwrap_err(),
        crate::EraseError::Storage
    );
    assert_eq!(
        client.erase_account(path).await.unwrap_err(),
        crate::EraseError::Storage
    );
    assert_eq!(provider.state.requests.lock().unwrap().code_exchanges, 1);
    std::fs::remove_file(marker).unwrap();
    provider.state.stale_authentication.store(true, Ordering::SeqCst);
    assert_eq!(
        client.erase_account(path).await.unwrap_err(),
        crate::EraseError::Reauthentication
    );
    provider.state.stale_authentication.store(false, Ordering::SeqCst);
    *provider.state.subject.lock().unwrap() = "another".into();
    assert_eq!(
        client.erase_account(path).await.unwrap_err(),
        crate::EraseError::IdentityMismatch
    );
    assert_eq!(session.account_scope().unwrap(), scope);
    assert!(!crate::account_erasure_pending(path).unwrap());
    assert_eq!(provider.state.requests.lock().unwrap().account_deletions, 0);
}

#[tokio::test]
async fn restart_reconciles_lost_response_and_retries_only_after_confirmed_missing_receipt() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let client = provider.client(session).unwrap();
    provider.state.requests.lock().unwrap().lost_response = true;
    assert_eq!(
        client.erase_account(path).await.unwrap(),
        crate::EraseState::Unconfirmed
    );
    assert!(crate::account_erasure_pending(path).unwrap());
    provider.state.requests.lock().unwrap().unknown_receipt = true;
    let reopened = provider.session(platform);
    let resume = |retry| {
        reopened.resume_erasure(
            path,
            &provider.issuer,
            None,
            AuthenticatedTransport::TestLoopbackHttp,
            retry,
        )
    };
    assert_eq!(resume(false).await.unwrap(), crate::EraseState::Unconfirmed);
    assert_eq!(provider.state.requests.lock().unwrap().account_deletions, 1);
    *provider.state.subject.lock().unwrap() = "wrong".into();
    assert_eq!(resume(true).await.unwrap_err(), crate::EraseError::IdentityMismatch);
    assert_eq!(provider.state.requests.lock().unwrap().account_deletions, 1);
    *provider.state.subject.lock().unwrap() = "test-account".into();
    provider.state.requests.lock().unwrap().lost_response = false;
    assert_eq!(resume(true).await.unwrap(), crate::EraseState::ProviderPending);
    assert_eq!(provider.state.requests.lock().unwrap().account_deletions, 2);
    provider.state.requests.lock().unwrap().unknown_receipt = false;
    assert_eq!(resume(false).await.unwrap(), crate::EraseState::Complete);
    assert_eq!(resume(false).await.unwrap(), crate::EraseState::None);
}

#[tokio::test]
async fn failed_device_cleanup_blocks_replay_and_is_retried_even_after_server_completion() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_str().unwrap();
    let client = provider.client(session.clone()).unwrap();
    platform.fail_clear.store(true, Ordering::SeqCst);
    assert_eq!(
        client.erase_account(path).await.unwrap(),
        crate::EraseState::CredentialFailure
    );
    assert!(matches!(
        client.list_entries().await,
        Err(FieldlogError::Unauthenticated)
    ));
    assert!(session.account_scope().is_err());
    let reopened = provider.session(platform.clone());
    platform.fail_clear.store(false, Ordering::SeqCst);
    let files = root.path().join("local-notes-v1");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("transfers.json"), b"corrupt").unwrap();
    let resume = || {
        reopened.resume_erasure(
            path,
            &provider.issuer,
            None,
            AuthenticatedTransport::TestLoopbackHttp,
            false,
        )
    };
    assert_eq!(resume().await.unwrap(), crate::EraseState::FileFailure);
    assert!(crate::account_erasure_pending(path).unwrap());
    std::fs::remove_file(files.join("transfers.json")).unwrap();
    // Simulate platform state replaced outside this process. Recovery must not clear that account.
    let mut keys = platform.secrets.lock().unwrap().clone();
    let prefix = session.session_key();
    keys.insert(prefix.to_owned(), "replacement-refresh".into());
    keys.insert(
        format!("{prefix}-identity"),
        json!({"issuer": provider.issuer, "subject": "replacement"}).to_string(),
    );
    *platform.secrets.lock().unwrap() = keys;
    provider.server.abort();
    assert_eq!(resume().await.unwrap(), crate::EraseState::Complete);
    assert!(!crate::account_erasure_pending(path).unwrap());
    assert_eq!(
        platform.load_secret(prefix.to_owned()).unwrap().as_deref(),
        Some("replacement-refresh")
    );
}

#[tokio::test]
async fn account_scoped_client_rejects_an_account_changed_before_construction() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform);
    session.sign_in().await.unwrap();
    let original_scope = session.account_scope().unwrap();

    *provider.state.subject.lock().unwrap() = "another-account".to_owned();
    session.sign_in().await.unwrap();
    assert!(matches!(
        FieldlogClient::for_account(provider.client(session.clone()).unwrap(), &original_scope),
        Err(FieldlogError::Unauthenticated)
    ));
    assert_eq!(provider.state.requests.lock().unwrap().entry_requests, 0);

    let current_scope = session.account_scope().unwrap();
    let client = FieldlogClient::for_account(provider.client(session).unwrap(), &current_scope).unwrap();
    assert_eq!(client.list_entries().await.unwrap(), Vec::new());
}

#[tokio::test]
async fn authenticated_clients_reject_insecure_loopback_backends() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
    session.sign_in().await.unwrap();
    for backend in [
        "http://localhost:8080",
        "http://127.0.0.1:8080",
        "http://[::1]:8080",
        "http://10.0.2.2:8080",
    ] {
        assert!(matches!(
            FieldlogClient::new_authenticated(backend, session.clone()),
            Err(FieldlogError::InvalidInput { .. })
        ));
    }
}

#[cfg(not(debug_assertions))]
#[test]
fn release_clients_reject_insecure_anonymous_backends() {
    for backend in [
        "http://localhost:8080",
        "http://127.0.0.1:8080",
        "http://[::1]:8080",
        "http://10.0.2.2:8080",
        "http://example.test",
    ] {
        assert!(matches!(
            FieldlogClient::new(backend),
            Err(FieldlogError::InvalidInput { .. })
        ));
    }
}

#[tokio::test]
async fn durable_sign_in_survives_session_recreation_and_rejects_replay_or_wrong_state() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let initial = provider.session(platform.clone());

    let auth_url = initial.begin_sign_in(SignInIntent::SignIn).await.unwrap();
    let parsed_auth_url = reqwest::Url::parse(&auth_url).unwrap();
    assert_eq!(
        parsed_auth_url
            .query_pairs()
            .find(|(k, _)| k == "ui_locales")
            .map(|(_, v)| v.into_owned()),
        Some("fi-FI".to_owned())
    );
    assert!(initial.has_pending_sign_in().unwrap());

    // Simulate process death by creating a brand-new AuthSession over the same persisted platform storage.
    let callback = platform.authorize(auth_url).await.unwrap().unwrap();
    let restarted = provider.session(platform.clone());
    assert!(restarted.has_pending_sign_in().unwrap());
    restarted.complete_sign_in(callback.clone()).await.unwrap();
    assert!(!restarted.has_pending_sign_in().unwrap());
    assert!(restarted.account_scope().is_ok());

    // Duplicate callback must fail safely because the transaction is single-use.
    assert!(matches!(
        restarted.complete_sign_in(callback).await,
        Err(AuthError::InvalidCallback)
    ));

    // Wrong state and cancellation must consume/clear the transaction safely.
    let second_url = restarted.begin_sign_in(SignInIntent::SignIn).await.unwrap();
    let second_callback = platform.authorize(second_url).await.unwrap().unwrap();
    let mut wrong_state = reqwest::Url::parse(&second_callback).unwrap();
    let code = wrong_state
        .query_pairs()
        .find_map(|(k, v)| (k == "code").then(|| v.into_owned()))
        .unwrap();
    wrong_state.set_query(None);
    wrong_state
        .query_pairs_mut()
        .append_pair("code", &code)
        .append_pair("state", "wrong-state");
    assert!(matches!(
        restarted.complete_sign_in(wrong_state.to_string()).await,
        Err(AuthError::InvalidCallback)
    ));
    assert!(!restarted.has_pending_sign_in().unwrap());

    let _third = restarted.begin_sign_in(SignInIntent::SignIn).await.unwrap();
    restarted.cancel_pending_sign_in().unwrap();
    assert!(!restarted.has_pending_sign_in().unwrap());
}

#[cfg(not(debug_assertions))]
#[tokio::test]
async fn release_build_rejects_development_ca_constructors() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    session.sign_in().await.unwrap();
    let scope = session.account_scope().unwrap();
    let trust = DevelopmentTls {
        origin: "https://localhost".to_owned(),
        root_pem: b"not a certificate".to_vec(),
    };
    assert!(matches!(
        AuthSession::new_with_development_tls("https://localhost/realm".to_owned(), platform, trust.clone(),),
        Err(AuthError::InvalidProvider)
    ));
    assert!(matches!(
        FieldlogClient::new_authenticated_for_account_with_development_tls("https://localhost", session, &scope, trust),
        Err(FieldlogError::InvalidInput { .. })
    ));
}

#[tokio::test]
async fn a_single_audience_id_token_needs_no_authorized_party() {
    let provider = TestProvider::start(TokenDefect::NoAuthorizedParty).await;
    let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
    session.sign_in().await.unwrap();
    session.account_scope().unwrap();
}

#[tokio::test]
async fn durable_sign_in_asks_for_account_creation_only_when_requested() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
    let prompt = |url: &str| {
        reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(name, _)| name == "prompt")
            .map(|(_, value)| value.into_owned())
    };
    let sign_in = session.begin_sign_in(SignInIntent::SignIn).await.unwrap();
    assert_eq!(prompt(&sign_in), None);
    let create = session.begin_sign_in(SignInIntent::CreateAccount).await.unwrap();
    assert_eq!(prompt(&create).as_deref(), Some("create"));
}

#[tokio::test]
async fn pending_sign_ins_belong_to_their_issuer_and_expire() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let elsewhere = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    let session = provider.session(platform.clone());
    let other = elsewhere.session(platform.clone());
    session.begin_sign_in(SignInIntent::SignIn).await.unwrap();
    assert!(!other.has_pending_sign_in().unwrap());
    assert!(session.has_pending_sign_in().unwrap());

    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let store = |issuer: &str, started_at_secs: u64| {
        let pending = super::PendingAuthorization {
            issuer: issuer.to_owned(),
            state: "stored-state".to_owned(),
            pkce_verifier: "verifier".to_owned(),
            nonce: "nonce".to_owned(),
            started_at_secs,
        };
        platform
            .save_secret(session.pending_auth_key(), serde_json::to_string(&pending).unwrap())
            .unwrap();
    };
    let begun: super::PendingAuthorization =
        serde_json::from_str(&platform.load_secret(session.pending_auth_key()).unwrap().unwrap()).unwrap();
    let own_issuer = begun.issuer;
    store(&own_issuer, now.saturating_sub(540));
    assert!(session.has_pending_sign_in().unwrap());
    store(&own_issuer, now.saturating_sub(601));
    assert!(!session.has_pending_sign_in().unwrap());
    store(&elsewhere.issuer, now);
    assert!(!session.has_pending_sign_in().unwrap());

    store(&elsewhere.issuer, now);
    let callback = format!("{REDIRECT_URI}?code=test-code&state=stored-state");
    assert!(matches!(
        session.complete_sign_in(callback).await,
        Err(AuthError::InvalidCallback)
    ));
    assert_eq!(provider.state.requests.lock().unwrap().code_exchanges, 0);
}

#[tokio::test]
async fn a_rejected_bearer_is_refreshed_but_another_fresh_one_is_reused() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
    session.sign_in().await.unwrap();
    let scope = session.account_scope().unwrap();

    assert_eq!(
        session.refresh_if_current(Some(&scope), "older-bearer").await.unwrap(),
        ACCESS_TOKEN
    );
    assert!(matches!(
        session
            .refresh_if_current(Some("another-account"), "older-bearer")
            .await,
        Err(AuthError::NotSignedIn)
    ));
    assert_eq!(
        provider.state.requests.lock().unwrap().refresh_tokens,
        Vec::<String>::new()
    );

    let expired = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    *session.access_token.lock().await = Some(super::CachedAccessToken {
        value: ACCESS_TOKEN.to_owned(),
        expires_at: expired,
        expires_mono: std::time::Instant::now(),
    });
    assert_eq!(
        session.refresh_if_current(Some(&scope), "older-bearer").await.unwrap(),
        "synthetic-refreshed-access-token"
    );
    assert_eq!(provider.state.requests.lock().unwrap().refresh_tokens, [REFRESH_TOKEN]);
}

#[tokio::test]
async fn refresh_errors_other_than_invalid_grant_keep_the_session() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let platform = TestPlatform::new(BrowserBehavior::Complete);
    provider.session(platform.clone()).sign_in().await.unwrap();
    let reopened = provider.session(platform.clone());
    provider.state.requests.lock().unwrap().refresh_error = Some("invalid_client");
    assert!(matches!(reopened.access_token().await, Err(AuthError::Provider)));
    reopened.account_scope().unwrap();
    assert!(!platform.secrets.lock().unwrap().is_empty());
}

#[tokio::test]
async fn provider_metadata_is_reused_and_refetched_for_an_unknown_signing_key() {
    let provider = TestProvider::start(TokenDefect::None).await;
    let session = provider.session(TestPlatform::new(BrowserBehavior::Complete));
    session.sign_in().await.unwrap();
    session.sign_in().await.unwrap();
    assert_eq!(provider.state.requests.lock().unwrap().discoveries, 1);

    *provider.state.keys.lock().unwrap() = SigningKey::generate("rotated-key");
    session.sign_in().await.unwrap();
    assert_eq!(provider.state.requests.lock().unwrap().discoveries, 2);
}

/// The provider's most recent authorization request.
fn last_authorization(provider: &TestProvider) -> Authorization {
    provider.state.requests.lock().unwrap().authorization.clone().unwrap()
}
