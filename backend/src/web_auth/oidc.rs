//! OIDC HTTP client, provider metadata/JWKS caching, login rate-limiting, and token verification.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use openidconnect::ProviderMetadataWithLogout;
use openidconnect::core::CoreClient;
use openidconnect::{
    AccessTokenHash, AsyncHttpClient, AuthorizationCode, ClientId, ClientSecret, HttpRequest, HttpResponse, Nonce,
    OAuth2TokenResponse, PkceCodeVerifier, RedirectUrl,
};
use serde::Deserialize;
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore};
use tokio::time::Instant;

use crate::config::WebConfig;

use super::{BrowserError, BrowserState};

pub(super) const LOGIN_CONCURRENCY: usize = 16;

const MAX_PROVIDER_RESPONSE_BYTES: usize = 256 * 1024;
const PROVIDER_CACHE_TTL: Duration = Duration::from_mins(15);
const PROVIDER_REFRESH_THROTTLE: Duration = Duration::from_secs(30);
const LOGIN_WINDOW: Duration = Duration::from_mins(1);
const LOGIN_REQUESTS_PER_WINDOW: u16 = 240;

#[derive(Clone)]
pub(super) struct OidcHttp {
    pub(super) client: reqwest::Client,
    pub(super) origin: url::Origin,
}

#[derive(Clone)]
pub(super) struct CachedProvider {
    pub(super) metadata: ProviderMetadataWithLogout,
    pub(super) jwks: JwkSet,
    fetched_at: Instant,
}

#[derive(Default)]
pub(super) struct ProviderCache {
    current: RwLock<Option<CachedProvider>>,
    refreshing: tokio::sync::Mutex<()>,
}

pub(super) struct LoginBudget {
    window: Mutex<(Instant, u16)>,
    slots: Arc<Semaphore>,
}

pub(super) struct VerifiedIdToken {
    pub(super) issuer: String,
    pub(super) subject: String,
    pub(super) sid: Option<String>,
    pub(super) auth_time: Option<u64>,
}

pub(super) struct VerifiedLogout {
    pub(super) sid: Option<String>,
    pub(super) sub: Option<String>,
    pub(super) issued: i64,
}

#[derive(Deserialize)]
pub(super) struct ProviderSession {
    email_verified: Option<bool>,
    sid: Option<String>,
}

#[derive(Deserialize)]
struct LogoutClaims {
    aud: crate::auth::Audiences,
    azp: Option<String>,
    iat: u64,
    jti: String,
    sub: Option<String>,
    sid: Option<String>,
    events: serde_json::Value,
}

impl<'a> AsyncHttpClient<'a> for OidcHttp {
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, Self::Error>> + Send + 'a>>;

    fn call(&'a self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            if !url::Url::parse(&request.uri().to_string()).is_ok_and(|url| self.allows(&url)) {
                return Err(std::io::Error::other("unexpected issuer origin"));
            }
            let (parts, body) = request.into_parts();
            let mut response = self
                .client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .body(body)
                .send()
                .await
                .map_err(|_| std::io::Error::other("provider request failed"))?;
            let mut builder = openidconnect::http::Response::builder().status(response.status());
            if let Some(headers) = builder.headers_mut() {
                headers.clone_from(response.headers());
            }
            let body = crate::read_bounded_bytes(&mut response, MAX_PROVIDER_RESPONSE_BYTES)
                .await
                .map_err(|error| match error {
                    crate::BoundedBodyError::Transfer(_) => std::io::Error::other("provider response unavailable"),
                    crate::BoundedBodyError::TooLarge => std::io::Error::other("provider response too large"),
                })?;
            builder.body(body).map_err(std::io::Error::other)
        })
    }
}

impl OidcHttp {
    pub(super) fn allows(&self, url: &url::Url) -> bool {
        url.origin() == self.origin && crate::config::clean_endpoint(url)
    }
}

impl CachedProvider {
    /// Whether this copy is young enough to use and, when a signing key is required, holds it.
    fn answers(&self, required_kid: Option<&str>) -> bool {
        is_fresh(self.fetched_at.elapsed()) && required_kid.is_none_or(|kid| self.jwks.find(kid).is_some())
    }
}

#[cfg(test)]
impl ProviderCache {
    /// Make the cached metadata look `age` older than it is.
    #[cfg(feature = "local-dev")]
    pub(super) async fn age_by(&self, age: Duration) {
        if let Some(cached) = self.current.write().await.as_mut() {
            cached.fetched_at = cached.fetched_at.checked_sub(age).unwrap();
        }
    }
}

impl Default for LoginBudget {
    fn default() -> Self {
        Self {
            window: Mutex::new((Instant::now(), 0)),
            slots: Arc::new(Semaphore::new(LOGIN_CONCURRENCY)),
        }
    }
}

impl LoginBudget {
    pub(super) fn admit(&self) -> Result<OwnedSemaphorePermit, BrowserError> {
        let mut window = self.window.lock().map_err(|_| BrowserError::Busy)?;
        if window.0.elapsed() >= LOGIN_WINDOW {
            *window = (Instant::now(), 0);
        }
        if window.1 >= LOGIN_REQUESTS_PER_WINDOW {
            return Err(BrowserError::Busy);
        }
        let permit = Arc::clone(&self.slots)
            .try_acquire_owned()
            .map_err(|_| BrowserError::Busy)?;
        window.1 = window.1.saturating_add(1);
        Ok(permit)
    }
}

impl BrowserState {
    pub(super) async fn provider(&self, required_kid: Option<&str>) -> Result<CachedProvider, BrowserError> {
        {
            let guard = self.provider.current.read().await;
            if let Some(cached) = guard.as_ref()
                && cached.answers(required_kid)
            {
                return Ok(cached.clone());
            }
        }
        let _refresh = self.provider.refreshing.lock().await;
        {
            let guard = self.provider.current.read().await;
            if let Some(cached) = guard.as_ref()
                && (cached.answers(required_kid) || is_throttled(cached.fetched_at.elapsed()))
            {
                return Ok(cached.clone());
            }
        }
        let metadata = ProviderMetadataWithLogout::discover_async(self.config.issuer.clone(), &self.http)
            .await
            .map_err(|_| BrowserError::Unavailable)?;
        if !self.http.allows(metadata.authorization_endpoint().url())
            || !metadata
                .token_endpoint()
                .is_some_and(|endpoint| self.http.allows(endpoint.url()))
        {
            return Err(BrowserError::Unavailable);
        }
        let jwks: JwkSet =
            serde_json::from_value(serde_json::to_value(metadata.jwks()).map_err(|_| BrowserError::Unavailable)?)
                .map_err(|_| BrowserError::Unavailable)?;
        let cached = CachedProvider {
            metadata,
            jwks,
            fetched_at: Instant::now(),
        };
        *self.provider.current.write().await = Some(cached.clone());
        Ok(cached)
    }

    pub(super) async fn metadata(&self) -> Result<ProviderMetadataWithLogout, BrowserError> {
        Ok(self.provider(None).await?.metadata)
    }

    pub(super) fn callback_uri(&self) -> Result<RedirectUrl, BrowserError> {
        let url = self
            .config
            .origin
            .join("/auth/callback")
            .map_err(|_| BrowserError::Unavailable)?;
        RedirectUrl::new(url.to_string()).map_err(|_| BrowserError::Unavailable)
    }

    fn confidential_client(
        &self,
        metadata: ProviderMetadataWithLogout,
    ) -> Result<
        CoreClient<
            openidconnect::EndpointSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointMaybeSet,
            openidconnect::EndpointMaybeSet,
        >,
        BrowserError,
    > {
        Ok(CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(self.config.client_id.clone()),
            Some(ClientSecret::new(self.config.client_secret.clone())),
        )
        .set_redirect_uri(self.callback_uri()?))
    }
}

pub(super) fn build_oidc_http(config: &WebConfig) -> Result<OidcHttp, ()> {
    #[cfg_attr(
        not(feature = "local-dev"),
        expect(unused_mut, reason = "builder is mutated only for local-dev CA")
    )]
    let mut builder = reqwest::Client::builder()
        .connect_timeout(config.timeout)
        .timeout(config.timeout)
        .redirect(reqwest::redirect::Policy::none());
    #[cfg(feature = "local-dev")]
    if let Some(path) = &config.development_ca {
        let pem = std::fs::read(path).map_err(|_| ())?;
        let root = reqwest::Certificate::from_pem(&pem).map_err(|_| ())?;
        builder = builder.tls_certs_only([root]);
    }
    let client = builder.build().map_err(|_| ())?;
    Ok(OidcHttp {
        client,
        origin: config.issuer.url().origin(),
    })
}

pub(super) async fn verify_callback_id_token(
    state: &BrowserState,
    code: String,
    nonce: String,
    verifier: String,
) -> Result<VerifiedIdToken, BrowserError> {
    let client = state.confidential_client(state.metadata().await?)?;
    let token = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|_| BrowserError::Unavailable)?
        .set_pkce_verifier(PkceCodeVerifier::new(verifier))
        .request_async(&state.http)
        .await
        .map_err(|_| BrowserError::Unavailable)?;
    let id_token = token.extra_fields().id_token().ok_or(BrowserError::Invalid)?;
    let client = if id_token.signing_key(&client.id_token_verifier()).is_err() {
        let kid = decode_header(id_token.to_string()).ok().and_then(|header| header.kid);
        state.confidential_client(state.provider(kid.as_deref()).await?.metadata)?
    } else {
        client
    };
    let id_verifier = client.id_token_verifier();
    let claims = id_token
        .claims(&id_verifier, &Nonce::new(nonce))
        .map_err(|_| BrowserError::Invalid)?;
    if claims
        .authorized_party()
        .is_some_and(|azp| azp.as_str() != state.config.client_id)
        || (claims.audiences().len() > 1 && claims.authorized_party().is_none())
    {
        return Err(BrowserError::Invalid);
    }
    if let Some(expected) = claims.access_token_hash() {
        let algorithm = id_token.signing_alg().map_err(|_| BrowserError::Invalid)?;
        let key = id_token.signing_key(&id_verifier).map_err(|_| BrowserError::Invalid)?;
        let actual =
            AccessTokenHash::from_token(token.access_token(), algorithm, key).map_err(|_| BrowserError::Invalid)?;
        if &actual != expected {
            return Err(BrowserError::Invalid);
        }
    }
    // The verifier above authenticates the exact ID token whose session and verified-email claims we read here.
    let session_claims = provider_session(&id_token.to_string())?;
    let sid = session_claims.sid.filter(|sid| !sid.is_empty() && sid.len() <= 255);
    let auth_time = claims.auth_time().and_then(|time| u64::try_from(time.timestamp()).ok());
    Ok(VerifiedIdToken {
        issuer: claims.issuer().as_str().to_owned(),
        subject: claims.subject().as_str().to_owned(),
        sid,
        auth_time,
    })
}

/// Read provider-specific fields only from the ID token already verified by the OIDC client.
pub(super) fn provider_session(id_jwt: &str) -> Result<ProviderSession, BrowserError> {
    let claims = id_jwt
        .split('.')
        .nth(1)
        .and_then(|part| URL_SAFE_NO_PAD.decode(part).ok())
        .and_then(|bytes| serde_json::from_slice::<ProviderSession>(&bytes).ok())
        .ok_or(BrowserError::Invalid)?;
    if claims.email_verified != Some(true) {
        return Err(BrowserError::Invalid);
    }
    Ok(claims)
}

pub(super) fn validate_logout_token(
    logout_token: &str,
    alg: Algorithm,
    kid: &str,
    keys: &JwkSet,
    config: &WebConfig,
    now: u64,
) -> Result<VerifiedLogout, BrowserError> {
    const EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";

    let key = keys.find(kid).ok_or(BrowserError::Invalid)?;
    let key = DecodingKey::from_jwk(key).map_err(|_| BrowserError::Invalid)?;
    let mut validation = Validation::new(alg);
    validation.set_required_spec_claims(&["iss", "aud"]);
    validation.set_issuer(&[config.issuer.as_str()]);
    validation.set_audience(&[&config.client_id]);
    validation.validate_nbf = true;
    let token = decode::<serde_json::Value>(logout_token, &key, &validation).map_err(|_| BrowserError::Invalid)?;
    if token.claims.get("nonce").is_some() {
        return Err(BrowserError::Invalid);
    }
    let claims: LogoutClaims = serde_json::from_value(token.claims).map_err(|_| BrowserError::Invalid)?;
    let sid = claims.sid.filter(|value| !value.is_empty());
    let sub = claims.sub.filter(|value| !value.is_empty());
    if !claims.aud.allowed(&[&config.client_id])
        || claims.azp.as_deref().is_some_and(|azp| azp != config.client_id)
        || claims.iat > now.saturating_add(30)
        || now.saturating_sub(claims.iat) > 300
        || claims.jti.is_empty()
        || !claims.events.get(EVENT).is_some_and(serde_json::Value::is_object)
        || (sid.is_none() && sub.is_none())
    {
        return Err(BrowserError::Invalid);
    }
    let issued = i64::try_from(claims.iat).map_err(|_| BrowserError::Invalid)?;
    Ok(VerifiedLogout { sid, sub, issued })
}

/// Whether provider metadata fetched `age` ago may still answer requests.
pub(super) fn is_fresh(age: Duration) -> bool {
    age < PROVIDER_CACHE_TTL
}

/// Whether metadata fetched `age` ago is too recent to fetch again, even for a signing key it lacks.
pub(super) fn is_throttled(age: Duration) -> bool {
    age < PROVIDER_REFRESH_THROTTLE
}

pub(super) fn unix_seconds() -> Result<u64, BrowserError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| BrowserError::Unavailable)
}
