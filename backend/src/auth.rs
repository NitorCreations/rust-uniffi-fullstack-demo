//! Bearer access-token verification and account resolution.
//!
//! The backend accepts OpenID Connect access tokens signed by the configured issuer.
//! It checks the signature against the issuer's published keys (JWKS), the algorithm, issuer, audience,
//! and expiry, and rejects ID tokens.
//! The verified `(issuer, subject)` pair maps to an internal account, created on first use.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use axum::middleware::Next;
use axum::response::Response;
use jsonwebtoken::jwk::{AlgorithmParameters, EllipticCurve, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use reqwest::Url;
use serde::Deserialize;
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};
use tokio::time::Instant;
use uuid::Uuid;
#[cfg(feature = "local-dev")]
use uuid::uuid;

use crate::config::{AuthConfig, OidcConfig};
use crate::errors::ApiError;
use crate::{AppState, db};

/// Account used for token-less requests when `AUTH_DEV_ANONYMOUS=true`, and owner of the synthetic seed notes.
#[cfg(feature = "local-dev")]
pub const DEV_ACCOUNT_ID: Uuid = uuid!("f1e1d109-acc0-4000-8000-000000000001");

/// Clock skew tolerated for `exp` and `nbf`.
const LEEWAY_SECONDS: u64 = 30;
/// Minimum time between key refreshes triggered by unknown key IDs.
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum age of cached keys before a refresh is attempted, so removed keys stop being trusted.
const REFRESH_KEY_AGE: Duration = Duration::from_mins(15);
/// Absolute trust deadline, measured only from the last successful metadata and key fetch.
const HARD_KEY_AGE: Duration = Duration::from_hours(1);
const MAX_PROVIDER_DOCUMENT_BYTES: usize = 256 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on token verification and account lookup, which run before an upload's own deadlines.
const AUTHENTICATION_TIMEOUT: Duration = Duration::from_secs(10);

/// The account that made a request.
///
/// Use it as a handler argument to require authentication.
/// Rejects the request with `401` if it has no valid credentials.
#[derive(Debug)]
pub struct AuthenticatedAccount {
    /// Internal account ID.
    pub id: Uuid,
    /// Holds per-account admission until the request handler returns or is cancelled.
    _permit: tokio::sync::OwnedSemaphorePermit,
}

/// Authenticates requests according to the [`AuthConfig`].
pub struct Authenticator {
    oidc: Option<OidcVerifier>,
    #[cfg(feature = "local-dev")]
    dev_anonymous: bool,
}

/// A verified access-token identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedIdentity {
    /// Token issuer.
    pub issuer: String,
    /// Subject identifier, unique within the issuer.
    pub subject: String,
}

/// The identity verified with a fresh deletion proof for `DELETE /account`, before its processing deadline.
#[derive(Debug, Clone)]
pub struct VerifiedDeletion(pub(crate) VerifiedIdentity);

/// The account [`authenticate_before_deadline`] resolved, read by the [`AuthenticatedAccount`] extractor.
#[derive(Debug, Clone, Copy)]
struct ResolvedAccount(Uuid);

struct OidcVerifier {
    issuer: String,
    audience: String,
    allowed_clients: HashSet<String>,
    configured_jwks_url: Option<Url>,
    http: reqwest::Client,
    keys: RwLock<Arc<KeyCache>>,
    refresh: Mutex<Option<RefreshAttempt>>,
}

struct RefreshAttempt {
    at: Instant,
    succeeded: bool,
}

#[derive(Default)]
struct KeyCache {
    keys: HashMap<String, VerificationKey>,
    fetched_at: Option<Instant>,
}

struct VerificationKey {
    key: DecodingKey,
    algorithm: Algorithm,
}

#[derive(Deserialize)]
struct TokenClaims {
    aud: Audiences,
    email_verified: Option<bool>,
    sub: String,
    azp: Option<String>,
    client_id: Option<String>,
    auth_time: Option<u64>,
    #[serde(default)]
    typ: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
}

#[derive(Deserialize)]
struct DiscoveryDocument {
    issuer: String,
    jwks_uri: Url,
}

/// Reasons a request could not be authenticated.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The request has no bearer token and anonymous development access is off.
    #[error("missing bearer token")]
    MissingToken,
    /// The credentials are malformed, expired, or not issued for this API.
    #[error("invalid bearer token")]
    InvalidToken,
    /// The issuer's signing keys could not be fetched.
    #[error("token signing keys are unavailable")]
    KeysUnavailable,
    /// The token is valid, but its identity's account was deleted.
    #[error("account was deleted")]
    AccountDeleted,
}

/// JWT permits one audience string or a list of strings.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Audiences {
    One(String),
    Many(Vec<String>),
}

/// Invalid provider responses invalidate cached trust. Transient outages permit bounded fallback.
enum FetchError {
    Invalid,
    Unavailable,
}

impl FromRequestParts<AppState> for AuthenticatedAccount {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let id = match parts.extensions.get::<ResolvedAccount>() {
            Some(&ResolvedAccount(id)) => id,
            None => state.auth.authenticate(&parts.headers, &state.pool).await?,
        };
        let admission = parts
            .extensions
            .get::<Arc<crate::admission::Admission>>()
            .ok_or(ApiError::RequestCapacity)?;
        let permit = admission.admit(id, !parts.method.is_safe())?;
        Ok(Self { id, _permit: permit })
    }
}

impl Authenticator {
    /// Create an authenticator. Signing keys are fetched on first use, so startup does not depend on the issuer.
    ///
    /// # Errors
    /// Returns an error if the HTTP client for fetching signing keys cannot be built.
    pub fn new(config: AuthConfig) -> Result<Self, reqwest::Error> {
        let oidc = config.oidc.map(OidcVerifier::new).transpose()?;
        Ok(Self {
            oidc,
            #[cfg(feature = "local-dev")]
            dev_anonymous: config.dev_anonymous,
        })
    }

    /// Resolve the account for a request's `Authorization` header.
    ///
    /// # Errors
    /// Returns `401` for missing or invalid credentials,
    /// and `503` if the signing keys or the database are unavailable.
    pub async fn authenticate(&self, headers: &HeaderMap, pool: &PgPool) -> Result<Uuid, ApiError> {
        tokio::time::timeout(AUTHENTICATION_TIMEOUT, self.resolve(headers, pool))
            .await
            .map_err(|_| ApiError::RequestTimeout)?
    }

    /// Verify a bearer access token without resolving its account.
    ///
    /// # Errors
    /// Returns an [`AuthError`] if the token is not a valid access token for this API.
    pub async fn verify(&self, token: &str) -> Result<VerifiedIdentity, AuthError> {
        match &self.oidc {
            Some(oidc) => oidc.verify(token).await,
            None => Err(AuthError::InvalidToken),
        }
    }

    /// Check that the verifier has usable signing keys, fetching them when needed.
    /// Anonymous-only development does not depend on an identity provider.
    ///
    /// # Errors
    /// Returns [`AuthError::KeysUnavailable`] when no unexpired trust snapshot is available.
    pub async fn ready(&self) -> Result<(), AuthError> {
        if let Some(oidc) = &self.oidc {
            oidc.snapshot(None).await?;
        } else if !self.dev_anonymous() {
            return Err(AuthError::KeysUnavailable);
        }
        Ok(())
    }

    /// Whether token-less requests act as the seeded development account.
    #[must_use]
    pub const fn dev_anonymous(&self) -> bool {
        #[cfg(feature = "local-dev")]
        {
            self.dev_anonymous
        }
        #[cfg(not(feature = "local-dev"))]
        {
            false
        }
    }

    /// Require the original access token and a recent same-user ID token for the same OIDC client.
    pub(crate) async fn deletion_identity(&self, headers: &HeaderMap) -> Result<VerifiedIdentity, ApiError> {
        let original = bearer_token(headers)?.ok_or(AuthError::MissingToken)?;
        let proof = headers
            .get(api_types::DELETION_REAUTH_HEADER)
            .and_then(|value| value.to_str().ok())
            .ok_or(AuthError::InvalidToken)?;
        let oidc = self.oidc.as_ref().ok_or(AuthError::InvalidToken)?;
        tokio::time::timeout(AUTHENTICATION_TIMEOUT, oidc.verify_deletion(original, proof))
            .await
            .map_err(|_| ApiError::RequestTimeout)?
            .map_err(Into::into)
    }

    async fn resolve(&self, headers: &HeaderMap, pool: &PgPool) -> Result<Uuid, ApiError> {
        let Some(token) = bearer_token(headers)? else {
            #[cfg(feature = "local-dev")]
            if self.dev_anonymous {
                return Ok(DEV_ACCOUNT_ID);
            }
            return Err(AuthError::MissingToken.into());
        };
        let identity = self.verify(token).await?;
        let id = db::account_for_identity(pool, &identity.issuer, &identity.subject)
            .await?
            .ok_or(AuthError::AccountDeleted)?;
        Ok(id)
    }
}

impl OidcVerifier {
    fn new(config: OidcConfig) -> Result<Self, reqwest::Error> {
        let builder = reqwest::Client::builder();
        #[cfg(feature = "local-dev")]
        let builder = if let Some(root) = config.development_ca {
            builder.tls_certs_only([root])
        } else {
            builder
        };
        let http = builder
            .connect_timeout(FETCH_TIMEOUT)
            .timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            issuer: config.issuer,
            audience: config.audience,
            allowed_clients: config.allowed_clients,
            configured_jwks_url: config.jwks_url,
            http,
            keys: RwLock::default(),
            refresh: Mutex::new(None),
        })
    }

    async fn verify(&self, token: &str) -> Result<VerifiedIdentity, AuthError> {
        let claims = self.access_claims(token).await?;
        Ok(VerifiedIdentity {
            issuer: self.issuer.clone(),
            subject: claims.sub,
        })
    }

    async fn verify_deletion(&self, original: &str, proof: &str) -> Result<VerifiedIdentity, AuthError> {
        let access = self.access_claims(original).await?;
        let client = access_client(access.azp.as_deref(), access.client_id.as_deref())?;
        if !self.allowed_clients.is_empty() && !self.allowed_clients.contains(client) {
            return Err(AuthError::InvalidToken);
        }
        let id = self.claims(proof, client, true).await?;
        let now = jsonwebtoken::get_current_timestamp();
        if !id.aud.allowed(&[client])
            || (id.aud.values().len() > 1 && id.azp.as_deref() != Some(client))
            || id.sub != access.sub
            || id.azp.as_deref().is_some_and(|azp| azp != client)
            || !id.typ.as_deref().is_none_or(|typ| typ.eq_ignore_ascii_case("ID"))
            || id.nonce.as_deref().is_none_or(str::is_empty)
            || !id.auth_time.is_some_and(|at| recent_authentication(now, at))
        {
            return Err(AuthError::InvalidToken);
        }
        Ok(VerifiedIdentity {
            issuer: self.issuer.clone(),
            subject: access.sub,
        })
    }

    async fn access_claims(&self, token: &str) -> Result<TokenClaims, AuthError> {
        let claims = self.claims(token, &self.audience, false).await?;
        let caller = if self.allowed_clients.is_empty() {
            match (claims.azp.as_deref(), claims.client_id.as_deref()) {
                (None, None) => None,
                (azp, client_id) => Some(access_client(azp, client_id)?),
            }
        } else {
            let client = access_client(claims.azp.as_deref(), claims.client_id.as_deref())?;
            if !self.allowed_clients.contains(client) {
                return Err(AuthError::InvalidToken);
            }
            Some(client)
        };
        let aud_allowed = caller.map_or_else(
            || claims.aud.allowed(&[&self.audience]),
            |client| claims.aud.allowed(&[&self.audience, client]),
        );
        if !aud_allowed
            || claims.email_verified != Some(true)
            || claims.nonce.is_some()
            || !claims
                .typ
                .as_deref()
                .is_none_or(|typ| typ.eq_ignore_ascii_case("bearer"))
            || claims.sub.is_empty()
        {
            return Err(AuthError::InvalidToken);
        }
        Ok(claims)
    }

    async fn claims(&self, token: &str, audience: &str, id_token: bool) -> Result<TokenClaims, AuthError> {
        let header = decode_header(token).map_err(|_| AuthError::InvalidToken)?;
        if !matches!(header.alg, Algorithm::RS256 | Algorithm::ES256) {
            return Err(AuthError::InvalidToken);
        }
        // RFC 9068 access tokens use `at+jwt`.
        // Some OIDC providers use `JWT` with a `typ: "Bearer"` claim.
        if header.typ.as_deref().is_some_and(|typ| {
            !["jwt", "at+jwt", "application/at+jwt"]
                .iter()
                .any(|accepted| typ.eq_ignore_ascii_case(accepted))
        }) {
            return Err(AuthError::InvalidToken);
        }
        let explicit_access_type = header
            .typ
            .as_deref()
            .is_some_and(|typ| typ.eq_ignore_ascii_case("at+jwt") || typ.eq_ignore_ascii_case("application/at+jwt"));
        if id_token
            && header
                .typ
                .as_deref()
                .is_some_and(|typ| !typ.eq_ignore_ascii_case("JWT"))
        {
            return Err(AuthError::InvalidToken);
        }
        let kid = header.kid.ok_or(AuthError::InvalidToken)?;
        let snapshot = self.snapshot(Some(&kid)).await?;
        let key = snapshot.keys.get(&kid).ok_or(AuthError::InvalidToken)?;
        if key.algorithm != header.alg {
            return Err(AuthError::InvalidToken);
        }
        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[&self.issuer]);
        validation.set_audience(&[audience]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        validation.validate_nbf = true;
        validation.leeway = LEEWAY_SECONDS;
        let claims = decode::<TokenClaims>(token, &key.key, &validation)
            .map_err(|_| AuthError::InvalidToken)?
            .claims;
        if !id_token
            && !explicit_access_type
            && !claims
                .typ
                .as_deref()
                .is_some_and(|typ| typ.eq_ignore_ascii_case("bearer"))
        {
            return Err(AuthError::InvalidToken);
        }
        Ok(claims)
    }

    #[expect(
        clippy::significant_drop_tightening,
        reason = "holding the refresh lock during the fetch makes concurrent cache misses share one JWKS request"
    )]
    async fn snapshot(&self, kid: Option<&str>) -> Result<Arc<KeyCache>, AuthError> {
        let fresh = |cache: &KeyCache| cache.usable(kid, REFRESH_KEY_AGE);
        {
            let cached = self.keys.read().await;
            if fresh(&cached) {
                return Ok(Arc::clone(&cached));
            }
        }
        let mut attempt = self.refresh.lock().await;
        let cached = self.keys.read().await.clone();
        if fresh(&cached) {
            return Ok(cached);
        }
        if let Some(last) = attempt
            .as_ref()
            .filter(|last| younger_than(last.at.elapsed(), MIN_REFRESH_INTERVAL))
        {
            return if cached.usable(kid, HARD_KEY_AGE) {
                Ok(cached)
            } else if last.succeeded && cached.usable(None, HARD_KEY_AGE) {
                Err(AuthError::InvalidToken)
            } else {
                Err(AuthError::KeysUnavailable)
            };
        }
        // Record the attempt once the fetch finishes.
        // A request cancelled mid-fetch then leaves no failure behind to throttle the next request.
        let fetched = self.fetch_keys().await;
        *attempt = Some(RefreshAttempt {
            at: Instant::now(),
            succeeded: false,
        });
        match fetched {
            Ok(keys) if !keys.is_empty() => {
                let cache = Arc::new(KeyCache {
                    keys,
                    fetched_at: Some(Instant::now()),
                });
                *self.keys.write().await = Arc::clone(&cache);
                *attempt = Some(RefreshAttempt {
                    at: Instant::now(),
                    succeeded: true,
                });
                Ok(cache)
            }
            Err(FetchError::Unavailable) => {
                tracing::warn!("issuer signing keys temporarily unavailable");
                cached
                    .usable(kid, HARD_KEY_AGE)
                    .then_some(cached)
                    .ok_or(AuthError::KeysUnavailable)
            }
            Ok(_) | Err(FetchError::Invalid) => {
                tracing::warn!("issuer metadata or signing keys rejected");
                *self.keys.write().await = Arc::default();
                Err(AuthError::KeysUnavailable)
            }
        }
    }

    async fn fetch_keys(&self) -> Result<HashMap<String, VerificationKey>, FetchError> {
        let url = match &self.configured_jwks_url {
            Some(url) => url.clone(),
            None => self.discover_jwks_url().await?,
        };
        let set: JwkSet = self.document(url).await?;
        Ok(set
            .keys
            .iter()
            .filter(|jwk| {
                matches!(jwk.common.public_key_use, None | Some(PublicKeyUse::Signature))
                    && jwk
                        .common
                        .key_operations
                        .as_ref()
                        .is_none_or(|operations| operations.contains(&KeyOperations::Verify))
            })
            .filter_map(|jwk| {
                let kid = jwk.common.key_id.clone()?;
                let algorithm = match (jwk.common.key_algorithm, &jwk.algorithm) {
                    (Some(KeyAlgorithm::RS256) | None, AlgorithmParameters::RSA(_)) => Algorithm::RS256,
                    (Some(KeyAlgorithm::ES256) | None, AlgorithmParameters::EllipticCurve(params))
                        if params.curve == EllipticCurve::P256 =>
                    {
                        Algorithm::ES256
                    }
                    _ => return None,
                };
                let key = DecodingKey::from_jwk(jwk).ok()?;
                Some((kid, VerificationKey { key, algorithm }))
            })
            .collect())
    }

    async fn discover_jwks_url(&self) -> Result<Url, FetchError> {
        let issuer = Url::parse(&self.issuer).map_err(|_| FetchError::Invalid)?;
        let url = format!("{}/.well-known/openid-configuration", self.issuer.trim_end_matches('/'));
        let document: DiscoveryDocument = self
            .document(Url::parse(&url).map_err(|_| FetchError::Invalid)?)
            .await?;
        if document.issuer != self.issuer
            || document.jwks_uri.origin() != issuer.origin()
            || !crate::config::clean_endpoint(&document.jwks_uri)
        {
            return Err(FetchError::Invalid);
        }
        Ok(document.jwks_uri)
    }

    async fn document<T: serde::de::DeserializeOwned>(&self, url: Url) -> Result<T, FetchError> {
        let mut response = self.http.get(url).send().await.map_err(|_| FetchError::Unavailable)?;
        if response.status().is_server_error() || response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(FetchError::Unavailable);
        }
        if !response.status().is_success() {
            return Err(FetchError::Invalid);
        }
        let bytes = crate::read_bounded_bytes(&mut response, MAX_PROVIDER_DOCUMENT_BYTES)
            .await
            .map_err(|error| match error {
                crate::BoundedBodyError::Transfer(_) => FetchError::Unavailable,
                crate::BoundedBodyError::TooLarge => FetchError::Invalid,
            })?;
        serde_json::from_slice(&bytes).map_err(|_| FetchError::Invalid)
    }
}

impl KeyCache {
    fn usable(&self, kid: Option<&str>, age: Duration) -> bool {
        self.fetched_at.is_some_and(|at| younger_than(at.elapsed(), age))
            && kid.is_none_or(|kid| self.keys.contains_key(kid))
    }
}

impl Audiences {
    pub(crate) fn values(&self) -> &[String] {
        match self {
            Self::One(value) => std::slice::from_ref(value),
            Self::Many(values) => values,
        }
    }

    pub(crate) fn allowed(&self, registered: &[&str]) -> bool {
        !self.values().is_empty() && self.values().iter().all(|value| registered.contains(&value.as_str()))
    }
}

impl From<AuthError> for ApiError {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::MissingToken => Self::Unauthorized { token_present: false },
            AuthError::InvalidToken | AuthError::AccountDeleted => Self::Unauthorized { token_present: true },
            AuthError::KeysUnavailable => Self::AuthUnavailable,
        }
    }
}

/// Deletion requires authentication within five minutes, allowing limited future clock skew.
pub(crate) const fn recent_authentication(now: u64, authenticated_at: u64) -> bool {
    authenticated_at <= now.saturating_add(LEEWAY_SECONDS) && now.saturating_sub(authenticated_at) <= 300
}

/// Resolve the request's account before the processing deadline starts.
///
/// Token verification then has its own [`AUTHENTICATION_TIMEOUT`],
/// which covers a cold signing-key fetch from a slow identity provider,
/// just as entry uploads authenticate before their deadlines.
///
/// # Errors
/// Returns the same errors as [`Authenticator::authenticate`].
pub(crate) async fn authenticate_before_deadline(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let id = state.auth.authenticate(request.headers(), &state.pool).await?;
    request.extensions_mut().insert(ResolvedAccount(id));
    Ok(next.run(request).await)
}

/// Verify the deletion proof of `DELETE /account` before the processing deadline starts.
///
/// # Errors
/// Returns the same errors as [`Authenticator::deletion_identity`].
pub(crate) async fn verify_deletion_before_deadline(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let identity = state.auth.deletion_identity(request.headers()).await?;
    request.extensions_mut().insert(VerifiedDeletion(identity));
    Ok(next.run(request).await)
}

/// Whether something `age` old is still within `limit`, which is exclusive.
fn younger_than(age: Duration, limit: Duration) -> bool {
    age < limit
}

/// Resolve the signed caller claim. Never infer a caller from the resource audience or the reauthentication proof.
fn access_client<'a>(azp: Option<&'a str>, client_id: Option<&'a str>) -> Result<&'a str, AuthError> {
    match (azp, client_id) {
        (Some(a), Some(b)) if a != b => Err(AuthError::InvalidToken),
        (Some(id), _) | (_, Some(id)) if !id.trim().is_empty() => Ok(id),
        _ => Err(AuthError::InvalidToken),
    }
}

/// The bearer token in the `Authorization` header, or `None` if the header is absent.
fn bearer_token(headers: &HeaderMap) -> Result<Option<&str>, AuthError> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .filter(|token| !token.is_empty())
        .map(Some)
        .ok_or(AuthError::InvalidToken)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{access_client, younger_than};

    #[test]
    fn key_ages_are_compared_with_an_exclusive_limit() {
        let limit = Duration::from_secs(30);
        assert!(younger_than(Duration::from_nanos(29_999_999_999), limit));
        assert!(!younger_than(Duration::from_secs(30), limit));
        assert!(!younger_than(Duration::from_secs(31), limit));
    }

    #[test]
    fn deletion_requires_an_unambiguous_signed_caller() {
        assert_eq!(access_client(Some("native"), None).unwrap(), "native");
        assert_eq!(access_client(None, Some("native")).unwrap(), "native");
        assert_eq!(access_client(Some("native"), Some("native")).unwrap(), "native");
        for (azp, client_id) in [
            (None, None),
            (Some(""), None),
            (None, Some(" ")),
            (Some("native"), Some("web")),
            (Some(""), Some("native")),
        ] {
            assert!(access_client(azp, client_id).is_err());
        }
    }
}
