//! Native-app OpenID Connect sessions.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use openidconnect::core::{
    CoreAuthDisplay, CoreAuthenticationFlow, CoreClaimName, CoreClaimType, CoreClient, CoreClientAuthMethod,
    CoreErrorResponseType, CoreGrantType, CoreIdTokenClaims, CoreJsonWebKey, CoreJweContentEncryptionAlgorithm,
    CoreJweKeyManagementAlgorithm, CoreResponseMode, CoreResponseType, CoreSubjectIdentifierType,
};
use openidconnect::{
    AccessTokenHash, AdditionalProviderMetadata, AsyncHttpClient, AuthorizationCode, ClientId, CsrfToken, HttpRequest,
    HttpResponse, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, ProviderMetadata,
    RedirectUrl, RequestTokenError, RevocationUrl, Scope,
};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::client::{BodyReadError, read_body_within};
#[cfg(not(debug_assertions))]
use crate::release_configuration;
use crate::{AuthenticatedTransport, DevelopmentTls};

#[cfg(test)]
#[path = "auth_flow_tests.rs"]
mod flow_tests;

const TOKEN_EXPIRY_SKEW: Duration = Duration::from_secs(30);
/// Assumed access-token lifetime when the provider sends neither `expires_in` nor a readable JWT `exp`.
const DEFAULT_ACCESS_TOKEN_LIFETIME: Duration = Duration::from_mins(5);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const PROVIDER_CACHE_TTL: Duration = Duration::from_mins(15);
const PENDING_AUTH_TTL: Duration = Duration::from_mins(10);
const PENDING_AUTH_SKEW: Duration = Duration::from_secs(60);
const MAX_OIDC_RESPONSE_BYTES: usize = 256 * 1024;

static SESSION_LOCKS: OnceLock<StdMutex<HashMap<String, Weak<Mutex<()>>>>> = OnceLock::new();

/// Native operations required by the shared authentication flow.
///
/// The app opens the authorization URL in the system browser
/// and stores refresh tokens in Keychain or Keystore-backed storage.
#[uniffi::export(foreign)]
#[async_trait::async_trait]
pub trait AuthPlatform: Send + Sync {
    /// Open the URL in the system browser and return the app callback URL.
    ///
    /// Returns `None` when the user cancels sign-in.
    async fn authorize(&self, url: String) -> Result<Option<String>, AuthError>;

    /// Load a value from the platform's secure storage.
    ///
    /// # Errors
    /// Returns [`AuthError::Platform`] if secure storage is unavailable.
    fn load_secret(&self, key: String) -> Result<Option<String>, AuthError>;

    /// Store a value in the platform's secure storage.
    ///
    /// # Errors
    /// Returns [`AuthError::Platform`] if secure storage is unavailable.
    fn save_secret(&self, key: String, value: String) -> Result<(), AuthError>;

    /// Remove a value from the platform's secure storage.
    ///
    /// # Errors
    /// Returns [`AuthError::Platform`] if secure storage is unavailable.
    fn clear_secret(&self, key: String) -> Result<(), AuthError>;

    /// Preferred BCP 47 language tag (for example `"fi"` or `"en-US"`) for OIDC `ui_locales`, if known.
    fn preferred_language(&self) -> Option<String>;
}

#[derive(uniffi::Object)]
/// OpenID Connect session backed by the native system browser and secure storage.
pub struct AuthSession {
    /// The shared session, for work that must finish after its caller is cancelled.
    this: Weak<Self>,
    issuer_url: IssuerUrl,
    oidc: OidcClient,
    provider: Mutex<Option<CachedProvider>>,
    client_id: ClientId,
    redirect_uri: RedirectUrl,
    platform: Arc<dyn AuthPlatform>,
    storage_key: String,
    identity_key: String,
    profile_key: String,
    http: OidcHttpClient,
    refresh_lock: Arc<Mutex<()>>,
    access_token: Mutex<Option<CachedAccessToken>>,
    /// A rotated refresh token that secure storage failed to save, retried on the next token request.
    ///
    /// The provider has already invalidated the stored token,
    /// so this one is used instead until saving succeeds.
    unsaved_refresh_token: Mutex<Option<String>>,
    identity: StdMutex<Option<AuthIdentity>>,
}

/// Display details from the verified ID token, for account settings only.
///
/// Never use these values to identify the account.
/// Use [`AuthSession::account_scope`] instead.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct AccountProfile {
    /// The `name` claim, if the provider shared one.
    pub display_name: Option<String>,
    /// The `email` claim, if the provider shared one.
    pub email: Option<String>,
}

/// Native welcome actions supported by this core's build-time OIDC configuration.
#[derive(Debug, uniffi::Record)]
pub struct BrokerOptions {
    /// Sign-in and registration are offered for the configured OIDC issuer.
    pub registration: bool,
}

/// Proof that the session lock is held.
///
/// Clones share one lock, which is released when the last of them is dropped.
pub type SessionGuard = Arc<OwnedMutexGuard<()>>;

type OidcProviderMetadata = ProviderMetadata<
    OidcAdditionalMetadata,
    CoreAuthDisplay,
    CoreClientAuthMethod,
    CoreClaimName,
    CoreClaimType,
    CoreGrantType,
    CoreJweContentEncryptionAlgorithm,
    CoreJweKeyManagementAlgorithm,
    CoreJsonWebKey,
    CoreResponseMode,
    CoreResponseType,
    CoreSubjectIdentifierType,
>;

/// Stable OpenID Connect identity used to isolate account-specific offline data.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct AuthIdentity {
    issuer: String,
    subject: String,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
struct OidcAdditionalMetadata {
    revocation_endpoint: Option<RevocationUrl>,
}

struct OidcClient {
    client_id: &'static str,
    callback: &'static str,
    audience: Option<&'static str>,
    extra_scopes: Vec<String>,
    profile: Option<String>,
}

/// The native client settings a build embeds, read from its environment at compile time.
#[derive(Clone, Copy)]
struct EmbeddedClient {
    debug_issuer: Option<&'static str>,
    release_issuer: Option<&'static str>,
    client_id: Option<&'static str>,
    profile: Option<&'static str>,
    audience: Option<&'static str>,
    scopes: Option<&'static str>,
    callback: Option<&'static str>,
    platform: Option<&'static str>,
}

struct BrowserGrant {
    identity: AuthIdentity,
    profile: AccountProfile,
    access: String,
    proof: String,
    refresh: Option<String>,
    expires_in: Option<Duration>,
}

struct CachedProvider {
    metadata: OidcProviderMetadata,
    fetched_at: Instant,
}

struct CachedAccessToken {
    value: String,
    expires_at: SystemTime,
    expires_mono: Instant,
}

struct AuthorizationCallback {
    code: AuthorizationCode,
    state: CsrfToken,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingAuthorization {
    issuer: String,
    state: String,
    pkce_verifier: String,
    nonce: String,
    started_at_secs: u64,
}

struct OidcHttpClient {
    client: reqwest::Client,
    allowed_origin: Option<openidconnect::url::Origin>,
    transport: AuthenticatedTransport,
}

/// Which identity-provider flow the system browser opens first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SignInIntent {
    /// Standard OpenID Connect sign-in.
    SignIn,
    /// OpenID Connect account creation (`prompt=create`).
    CreateAccount,
}

/// OpenID Connect sign-in failures safe to display without leaking credentials.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AuthError {
    /// The user cancelled sign-in.
    #[error("sign-in was cancelled")]
    Cancelled,
    /// Sign-in was not completed or the session has expired.
    #[error("sign-in is required")]
    NotSignedIn,
    /// The callback did not match the authorization request.
    #[error("invalid sign-in callback")]
    InvalidCallback,
    /// The identity provider could not be reached or rejected the request.
    #[error("identity provider request failed")]
    Provider,
    /// Provider configuration or an ID token was invalid.
    #[error("identity provider configuration is invalid")]
    InvalidProvider,
    /// The platform could not open or persist authentication state.
    #[error("native authentication storage or browser failed")]
    Platform,
}

#[derive(Debug, thiserror::Error)]
enum OidcHttpError {
    #[error("OIDC request uses a disallowed URL")]
    Origin,
    #[error("OIDC response exceeds its size limit")]
    TooLarge,
    #[error("invalid OIDC response")]
    Response,
    #[error(transparent)]
    Http(#[from] reqwest::Error),
}

#[uniffi::export(async_runtime = "tokio")]
impl AuthSession {
    /// Prepare a native Authorization Code + PKCE session for an OpenID Connect provider.
    ///
    /// `issuer` must exactly match the `iss` claim in issued tokens.
    /// Both builds require the exact pinned issuer and a registered, build-time public client and callback.
    ///
    /// # Errors
    /// Returns an error if the issuer, redirect URI, or HTTP client setup is invalid.
    #[uniffi::constructor]
    pub fn new(issuer: String, platform: Arc<dyn AuthPlatform>) -> Result<Arc<Self>, AuthError> {
        Self::build(
            OidcClient::configured(&issuer)?,
            issuer,
            platform,
            None,
            AuthenticatedTransport::Https,
        )
    }

    /// Prepare a session using a development CA for one HTTPS issuer origin.
    ///
    /// Discovery, authorization, token, and signing-key endpoints must use that origin.
    /// Certificate and hostname verification remain enabled.
    /// This constructor rejects development CAs in release builds.
    ///
    /// # Errors
    /// Returns [`AuthError::InvalidProvider`] for a disallowed origin, invalid certificate, or release build,
    /// or [`AuthError::Provider`] if the HTTP client cannot be built.
    #[uniffi::constructor]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "UniFFI passes records across the FFI boundary by value"
    )]
    pub fn new_with_development_tls(
        issuer: String,
        platform: Arc<dyn AuthPlatform>,
        development: DevelopmentTls,
    ) -> Result<Arc<Self>, AuthError> {
        Self::build(
            OidcClient::configured(&issuer)?,
            issuer,
            platform,
            Some(&development),
            AuthenticatedTransport::Https,
        )
    }

    /// Sign in using the system browser and Authorization Code + PKCE.
    ///
    /// # Errors
    /// Returns an error if the user cancels, the callback is invalid, or the provider rejects sign-in.
    pub async fn sign_in(&self) -> Result<(), AuthError> {
        self.sign_in_with(SignInIntent::SignIn).await
    }

    /// Sign in or create an account, opening the provider page that matches `intent`.
    ///
    /// Every intent finishes with the same verified identity checks as [`Self::sign_in`].
    ///
    /// # Errors
    /// Returns an error if the user cancels, the callback is invalid, or the provider rejects sign-in.
    pub async fn sign_in_with(&self, intent: SignInIntent) -> Result<(), AuthError> {
        self.ensure_not_erasing()?;
        let grant = self.browser_grant(intent, false).await?;
        self.install_grant(grant).await
    }

    /// Start a durable, expiring, single-use browser authorization transaction and return the URL to open.
    ///
    /// Persists the PKCE verifier, CSRF state, and nonce in platform secure storage
    /// so Android can survive process death while the system browser is open.
    /// Account-deletion reauthentication never uses this durable flow.
    ///
    /// # Errors
    /// Returns an error if erasure is pending, provider discovery fails, or secure storage cannot save state.
    pub async fn begin_sign_in(&self, intent: SignInIntent) -> Result<String, AuthError> {
        self.ensure_not_erasing()?;
        let scopes = self.oidc.scopes(false);
        let provider = self.provider_metadata().await?;
        let client = CoreClient::from_provider_metadata(provider, self.client_id.clone(), None)
            .set_redirect_uri(self.redirect_uri.clone());
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let request = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .add_scopes(["profile", "email", "offline_access"].map(|scope| Scope::new(scope.to_owned())))
            .add_scopes(scopes);
        let request = if intent == SignInIntent::CreateAccount {
            request.add_extra_param("prompt", "create")
        } else {
            request
        };
        let request = if let Some(audience) = self.oidc.audience {
            request.add_extra_param("audience", audience)
        } else {
            request
        };
        let request = if let Some(locale) = self.preferred_ui_locale() {
            request.add_extra_param("ui_locales", locale)
        } else {
            request
        };
        let (authorization_url, csrf_token, nonce) = request.url();
        let started_at_secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| AuthError::Platform)?
            .as_secs();
        let pending = PendingAuthorization {
            issuer: self.issuer_url.as_str().to_owned(),
            state: csrf_token.secret().clone(),
            pkce_verifier: verifier.secret().clone(),
            nonce: nonce.secret().clone(),
            started_at_secs,
        };
        let encoded = serde_json::to_string(&pending).map_err(|_| AuthError::Platform)?;
        self.platform
            .save_secret(self.pending_auth_key(), encoded)
            .map_err(|_| AuthError::Platform)?;
        Ok(authorization_url.to_string())
    }

    /// Complete and consume a previously started durable sign-in transaction from a browser callback URL.
    ///
    /// Always consumes the stored transaction on the first attempt so duplicate or replayed callbacks fail.
    ///
    /// # Errors
    /// Returns [`AuthError::Cancelled`] for a provider cancellation error, [`AuthError::InvalidCallback`]
    /// if no matching unexpired transaction exists or the callback URI/state is invalid,
    /// or a provider/storage error.
    pub async fn complete_sign_in(&self, callback_url: String) -> Result<(), AuthError> {
        self.ensure_not_erasing()?;
        let stored = {
            // Consume the transaction under the lock so duplicate callbacks cannot both read it.
            let _refresh = self.refresh_lock.lock().await;
            let stored = self
                .platform
                .load_secret(self.pending_auth_key())
                .map_err(|_| AuthError::Platform)?;
            self.platform
                .clear_secret(self.pending_auth_key())
                .map_err(|_| AuthError::Platform)?;
            stored
        };
        let Some(encoded) = stored else {
            return Err(AuthError::InvalidCallback);
        };
        let pending: PendingAuthorization = serde_json::from_str(&encoded).map_err(|_| AuthError::InvalidCallback)?;
        let now_secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| AuthError::Platform)?
            .as_secs();
        if pending.issuer != self.issuer_url.as_str() || !is_pending_fresh(pending.started_at_secs, now_secs) {
            return Err(AuthError::InvalidCallback);
        }
        let callback = parse_callback(&callback_url, self.redirect_uri.as_str())?;
        if callback.state.secret() != &pending.state {
            return Err(AuthError::InvalidCallback);
        }
        let provider = self.provider_metadata().await?;
        let client = CoreClient::from_provider_metadata(provider, self.client_id.clone(), None)
            .set_redirect_uri(self.redirect_uri.clone());
        let grant = self
            .finish_code_exchange(
                client,
                callback.code,
                PkceCodeVerifier::new(pending.pkce_verifier),
                Nonce::new(pending.nonce),
                false,
                SystemTime::now(),
            )
            .await?;
        self.install_grant(grant).await
    }

    /// Abandon any pending durable sign-in transaction so stale callbacks cannot resume it later.
    ///
    /// # Errors
    /// Returns [`AuthError::Platform`] if secure storage cannot clear the transaction.
    pub fn cancel_pending_sign_in(&self) -> Result<(), AuthError> {
        self.platform
            .clear_secret(self.pending_auth_key())
            .map_err(|_| AuthError::Platform)
    }

    /// Report whether a non-expired durable sign-in transaction is currently awaiting a callback.
    ///
    /// # Errors
    /// Returns [`AuthError::Platform`] if secure storage cannot be read.
    pub fn has_pending_sign_in(&self) -> Result<bool, AuthError> {
        let Some(encoded) = self
            .platform
            .load_secret(self.pending_auth_key())
            .map_err(|_| AuthError::Platform)?
        else {
            return Ok(false);
        };
        let Ok(pending) = serde_json::from_str::<PendingAuthorization>(&encoded) else {
            let _ = self.platform.clear_secret(self.pending_auth_key());
            return Ok(false);
        };
        let now_secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| AuthError::Platform)?
            .as_secs();
        if pending.issuer == self.issuer_url.as_str() && is_pending_fresh(pending.started_at_secs, now_secs) {
            Ok(true)
        } else {
            let _ = self.platform.clear_secret(self.pending_auth_key());
            Ok(false)
        }
    }
}

impl AuthSession {
    fn pending_auth_key(&self) -> String {
        format!("{}-pending-auth", self.storage_key)
    }

    fn preferred_ui_locale(&self) -> Option<String> {
        self.platform
            .preferred_language()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    async fn browser_grant(&self, intent: SignInIntent, fresh: bool) -> Result<BrowserGrant, AuthError> {
        let scopes = self.oidc.scopes(fresh);
        let started = SystemTime::now();
        let provider = self.provider_metadata().await?;
        let client = CoreClient::from_provider_metadata(provider, self.client_id.clone(), None)
            .set_redirect_uri(self.redirect_uri.clone());
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let request = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge);
        let request = if fresh {
            request
        } else {
            request.add_scopes(["profile", "email", "offline_access"].map(|scope| Scope::new(scope.to_owned())))
        };
        let request = request.add_scopes(scopes);
        let request = if fresh {
            request.add_extra_param("prompt", "login").set_max_age(Duration::ZERO)
        } else if intent == SignInIntent::CreateAccount {
            request.add_extra_param("prompt", "create")
        } else {
            request
        };
        let request = if !fresh && let Some(audience) = self.oidc.audience {
            request.add_extra_param("audience", audience)
        } else {
            request
        };
        let request = if let Some(locale) = self.preferred_ui_locale() {
            request.add_extra_param("ui_locales", locale)
        } else {
            request
        };
        let (authorization_url, csrf_token, nonce) = request.url();
        let callback = self
            .platform
            .authorize(authorization_url.to_string())
            .await
            .map_err(|_| AuthError::Platform)?
            .ok_or(AuthError::Cancelled)?;
        let callback = parse_callback(&callback, self.redirect_uri.as_str())?;
        if callback.state.secret() != csrf_token.secret() {
            return Err(AuthError::InvalidCallback);
        }
        self.finish_code_exchange(client, callback.code, verifier, nonce, fresh, started)
            .await
    }

    async fn finish_code_exchange(
        &self,
        client: openidconnect::core::CoreClient<
            openidconnect::EndpointSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointNotSet,
            openidconnect::EndpointMaybeSet,
            openidconnect::EndpointMaybeSet,
        >,
        code: AuthorizationCode,
        verifier: PkceCodeVerifier,
        nonce: Nonce,
        fresh: bool,
        started: SystemTime,
    ) -> Result<BrowserGrant, AuthError> {
        let token_response = client
            .exchange_code(code)
            .map_err(|_| AuthError::InvalidProvider)?
            .set_pkce_verifier(verifier)
            .request_async(&self.http)
            .await
            .map_err(|_| AuthError::Provider)?;
        let id_token = token_response
            .extra_fields()
            .id_token()
            .ok_or(AuthError::InvalidProvider)?;
        let client = if id_token.signing_key(&client.id_token_verifier()).is_err() {
            self.invalidate_provider().await;
            let refreshed = self.provider_metadata().await?;
            CoreClient::from_provider_metadata(refreshed, self.client_id.clone(), None)
                .set_redirect_uri(self.redirect_uri.clone())
        } else {
            client
        };
        let verifier = client.id_token_verifier();
        let claims = id_token
            .claims(&verifier, &nonce)
            .map_err(|_| AuthError::InvalidProvider)?;
        if claims.authorized_party().is_some_and(|azp| azp != &self.client_id)
            || (claims.audiences().len() > 1 && claims.authorized_party() != Some(&self.client_id))
        {
            return Err(AuthError::InvalidProvider);
        }
        if let Some(expected_hash) = claims.access_token_hash() {
            let actual_hash = AccessTokenHash::from_token(
                token_response.access_token(),
                id_token.signing_alg().map_err(|_| AuthError::InvalidProvider)?,
                id_token
                    .signing_key(&client.id_token_verifier())
                    .map_err(|_| AuthError::InvalidProvider)?,
            )
            .map_err(|_| AuthError::InvalidProvider)?;
            if actual_hash != *expected_hash {
                return Err(AuthError::InvalidProvider);
            }
        }
        if fresh {
            let authenticated: SystemTime = claims.auth_time().ok_or(AuthError::InvalidProvider)?.into();
            check_fresh_time(started, authenticated, SystemTime::now())?;
        }
        Ok(BrowserGrant {
            identity: AuthIdentity {
                issuer: claims.issuer().as_str().to_owned(),
                subject: claims.subject().to_string(),
            },
            profile: AccountProfile::from_claims(claims),
            proof: id_token.to_string(),
            access: token_response.access_token().secret().clone(),
            refresh: token_response.refresh_token().map(|token| token.secret().clone()),
            expires_in: token_response.expires_in(),
        })
    }

    /// Install a verified grant while holding the token lock, so it cannot interleave with a refresh.
    ///
    /// The browser and code exchange run without the lock, so API requests keep working while the browser is open.
    async fn install_grant(&self, grant: BrowserGrant) -> Result<(), AuthError> {
        let _refresh = self.refresh_lock.lock().await;
        self.ensure_not_erasing()?;
        let refresh_token = grant.refresh.ok_or(AuthError::InvalidProvider)?;
        let identity = grant.identity;
        let identity_json = serde_json::to_string(&identity).map_err(|_| AuthError::InvalidProvider)?;
        let profile_json = serde_json::to_string(&grant.profile).map_err(|_| AuthError::InvalidProvider)?;
        self.access_token.lock().await.take();
        self.unsaved_refresh_token.lock().await.take();
        {
            let mut stored_identity = self.identity.lock().map_err(|_| AuthError::Platform)?;
            // Invalidate the old token before recording a new identity, including if storage fails or is interrupted.
            self.platform
                .clear_secret(self.storage_key.clone())
                .map_err(|_| AuthError::Platform)?;
            *stored_identity = None;
            self.platform
                .clear_secret(self.identity_key.clone())
                .map_err(|_| AuthError::Platform)?;
            self.platform
                .save_secret(self.profile_key.clone(), profile_json)
                .map_err(|_| AuthError::Platform)?;
            self.platform
                .save_secret(self.identity_key.clone(), identity_json)
                .map_err(|_| AuthError::Platform)?;
            if let Err(error) = self.platform.save_secret(self.storage_key.clone(), refresh_token) {
                self.platform
                    .clear_secret(self.identity_key.clone())
                    .map_err(|_| AuthError::Platform)?;
                self.platform
                    .clear_secret(self.profile_key.clone())
                    .map_err(|_| AuthError::Platform)?;
                return Err(error);
            }
            *stored_identity = Some(identity);
        }
        self.store_access_token(&grant.access, grant.expires_in).await;
        Ok(())
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl AuthSession {
    /// Return a stable opaque key for the verified identity's local data.
    ///
    /// # Errors
    /// Returns [`AuthError::NotSignedIn`] if the session is missing or another session changed the account.
    pub fn account_scope(&self) -> Result<String, AuthError> {
        self.ensure_not_erasing()?;
        self.platform
            .load_secret(self.storage_key.clone())
            .map_err(|_| AuthError::Platform)?
            .ok_or(AuthError::NotSignedIn)?;
        let stored_identity = self.stored_identity()?.ok_or(AuthError::NotSignedIn)?;
        Ok(stored_identity.scope())
    }

    /// Return the display name and email shared by the provider at sign-in.
    ///
    /// Fields are `None` when the provider did not share them.
    ///
    /// # Errors
    /// Returns [`AuthError::NotSignedIn`] if the session is missing or another session changed the account.
    pub fn account_profile(&self) -> Result<AccountProfile, AuthError> {
        self.account_scope()?;
        let Some(stored) = self
            .platform
            .load_secret(self.profile_key.clone())
            .map_err(|_| AuthError::Platform)?
        else {
            return Ok(AccountProfile::default());
        };
        Ok(serde_json::from_str(&stored).unwrap_or_default())
    }

    /// Return the provider's optional self-service account management page, if configured.
    ///
    /// When configured, the HTTPS profile URL belongs to the pinned issuer origin.
    #[must_use]
    pub fn account_management_url(&self) -> Option<String> {
        self.oidc.profile.clone()
    }

    /// Get an access token, refreshing it before expiry when needed.
    ///
    /// # Errors
    /// Returns [`AuthError::NotSignedIn`] if there is no stored refresh token,
    /// or an error if the provider cannot refresh the session.
    pub async fn access_token(&self) -> Result<String, AuthError> {
        self.access_token_for_account(None).await
    }

    /// Clear the local access and refresh tokens.
    ///
    /// Local logout does not depend on network access.
    /// After clearing credentials,
    /// best-effort revocation posts the refresh token to the issuer's discovered RFC 7009 `revocation_endpoint`
    /// if advertised on the pinned origin.
    /// Browser sessions and issued access tokens may remain valid.
    ///
    /// # Errors
    /// Returns [`AuthError::Platform`] if secure storage could not clear the session,
    /// or [`AuthError::NotSignedIn`] if another session changed the account.
    pub async fn sign_out(&self) -> Result<(), AuthError> {
        let _refresh = self.refresh_lock.lock().await;
        self.stored_identity()?;
        let unsaved = self.unsaved_refresh_token.lock().await.clone();
        let refresh = unsaved.or_else(|| self.platform.load_secret(self.storage_key.clone()).ok().flatten());
        self.clear_local_session().await?;
        if let Some(refresh) = refresh
            && let Ok(metadata) = self.provider_metadata().await
            && let Some(endpoint) = metadata.additional_metadata().revocation_endpoint.as_ref()
            && self.http.allows(endpoint.url())
        {
            let _ = self
                .http
                .client
                .post(endpoint.as_str())
                .form(&[
                    ("token", refresh.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", self.client_id.as_str()),
                ])
                .send()
                .await;
        }
        Ok(())
    }
}

impl AuthSession {
    fn build(
        oidc: OidcClient,
        issuer: String,
        platform: Arc<dyn AuthPlatform>,
        development: Option<&DevelopmentTls>,
        transport: AuthenticatedTransport,
    ) -> Result<Arc<Self>, AuthError> {
        let issuer_url = IssuerUrl::new(issuer).map_err(|_| AuthError::InvalidProvider)?;
        let issuer_url_for_transport =
            openidconnect::url::Url::parse(issuer_url.as_str()).map_err(|_| AuthError::InvalidProvider)?;
        if !transport.allows(&issuer_url_for_transport) || issuer_url_for_transport.query().is_some() {
            return Err(AuthError::InvalidProvider);
        }
        let is_development = development.is_some();
        #[cfg(debug_assertions)]
        let allowed_origin = {
            if let Some(trust) = development
                && !trust.allows(&issuer_url_for_transport)
            {
                return Err(AuthError::InvalidProvider);
            }
            Some(issuer_url_for_transport.origin())
        };
        #[cfg(not(debug_assertions))]
        let allowed_origin = if development.is_some() {
            return Err(AuthError::InvalidProvider);
        } else if matches!(transport, AuthenticatedTransport::Https) {
            let approved = release_configuration().map_err(|_| AuthError::InvalidProvider)?;
            if issuer_url.as_str() != approved.oidc_issuer {
                return Err(AuthError::InvalidProvider);
            }
            Some(issuer_url_for_transport.origin())
        } else {
            None
        };
        #[cfg(test)]
        let allowed_origin = test_loopback_origin(transport, &issuer_url_for_transport).or(allowed_origin);
        let http = OidcHttpClient {
            client: crate::build_http_client(development, HTTP_TIMEOUT).map_err(|_| {
                if is_development {
                    AuthError::InvalidProvider
                } else {
                    AuthError::Provider
                }
            })?,
            allowed_origin,
            transport,
        };
        let client_id = ClientId::new(oidc.client_id.to_owned());
        let redirect_uri = RedirectUrl::new(oidc.callback.to_owned()).map_err(|_| AuthError::InvalidProvider)?;
        let scope = format!("{}:{}", issuer_url.as_str(), client_id.as_str());
        let storage_key = format!(
            "fieldlog-refresh-{}",
            URL_SAFE_NO_PAD.encode(Sha256::digest(scope.as_bytes()))
        );
        let identity_key = format!("{storage_key}-identity");
        let profile_key = format!("{storage_key}-profile");
        let refresh_lock = shared_session_lock(&storage_key)?;
        Ok(Arc::new_cyclic(|this| Self {
            this: this.clone(),
            oidc,
            issuer_url,
            provider: Mutex::new(None),
            client_id,
            redirect_uri,
            platform,
            storage_key,
            identity_key,
            profile_key,
            http,
            refresh_lock,
            access_token: Mutex::new(None),
            unsaved_refresh_token: Mutex::new(None),
            identity: StdMutex::new(None),
        }))
    }

    pub(super) fn session_key(&self) -> &str {
        &self.storage_key
    }

    pub(super) async fn session_lock(&self) -> SessionGuard {
        Arc::new(Arc::clone(&self.refresh_lock).lock_owned().await)
    }

    pub(super) async fn fresh_proof(
        &self,
        scope: &str,
        lock: &SessionGuard,
    ) -> Result<crate::erase::FreshProof, crate::EraseError> {
        // Check that the session still works before asking the user to sign in.
        self.access_locked(Some(scope), lock)
            .await
            .map_err(crate::EraseError::from)?;
        let id = self.fresh_id_token(scope).await?;
        // The access token can expire while the browser is open, so get the one to send afterwards.
        // It comes from the original session, independently of the fresh ID token.
        let access = self
            .access_locked(Some(scope), lock)
            .await
            .map_err(crate::EraseError::from)?;
        Ok(crate::erase::FreshProof { access, id })
    }

    pub(super) async fn recovery_proof(&self, scope: &str) -> Result<crate::erase::FreshProof, crate::EraseError> {
        // A proof-only grant does not have the API audience. Obtain an independent bearer without installing it.
        let grant = self
            .browser_grant(SignInIntent::SignIn, false)
            .await
            .map_err(crate::EraseError::from)?;
        if grant.identity.scope() != scope {
            return Err(crate::EraseError::IdentityMismatch);
        }
        Ok(crate::erase::FreshProof {
            access: grant.access,
            id: self.fresh_id_token(scope).await?,
        })
    }

    pub(super) fn fence_erasure(&self, scope: &str) -> Result<(), AuthError> {
        self.platform
            .save_secret(format!("{}-erasing", self.storage_key), scope.to_owned())
    }

    pub(super) fn unfence_erasure(&self) -> Result<(), AuthError> {
        self.platform.clear_secret(format!("{}-erasing", self.storage_key))
    }

    pub(super) async fn purge_credentials(&self, scope: &str) -> Result<(), AuthError> {
        if let Some(stored) = self.platform.load_secret(self.identity_key.clone())? {
            let identity: AuthIdentity = serde_json::from_str(&stored).map_err(|_| AuthError::Platform)?;
            if identity.scope() != scope {
                return Ok(());
            }
        }
        self.clear_local_session().await
    }

    pub(crate) async fn access_token_for_account(&self, expected_scope: Option<&str>) -> Result<String, AuthError> {
        let lock = self.session_lock().await;
        self.access_locked(expected_scope, &lock).await
    }

    pub(crate) async fn refresh_if_current(
        &self,
        expected_scope: Option<&str>,
        rejected: &str,
    ) -> Result<String, AuthError> {
        let lock = self.session_lock().await;
        let alternate = {
            let mut cached = self.access_token.lock().await;
            let result = match cached.as_ref() {
                Some(token) if token.value == rejected => {
                    *cached = None;
                    None
                }
                Some(token) if token.is_fresh() => Some(token.value.clone()),
                _ => None,
            };
            drop(cached);
            result
        };
        if let Some(token) = alternate {
            let scope = self.account_scope()?;
            if expected_scope.is_some_and(|expected| expected != scope) {
                return Err(AuthError::NotSignedIn);
            }
            return Ok(token);
        }
        self.access_locked(expected_scope, &lock).await
    }

    pub(crate) async fn purge_if_current(&self, expected_scope: &str, rejected: &str) -> Result<(), AuthError> {
        let _refresh = self.refresh_lock.lock().await;
        let still_current = self
            .access_token
            .lock()
            .await
            .as_ref()
            .is_none_or(|token| token.value == rejected);
        if still_current {
            self.purge_credentials(expected_scope).await?;
        }
        Ok(())
    }

    /// An ID token from a new browser login to the account in `scope`.
    async fn fresh_id_token(&self, scope: &str) -> Result<String, crate::EraseError> {
        let grant = self
            .browser_grant(SignInIntent::SignIn, true)
            .await
            .map_err(crate::EraseError::from)?;
        if grant.identity.scope() != scope {
            return Err(crate::EraseError::IdentityMismatch);
        }
        Ok(grant.proof)
    }

    fn ensure_not_erasing(&self) -> Result<(), AuthError> {
        if self
            .platform
            .load_secret(format!("{}-erasing", self.storage_key))?
            .is_some()
        {
            return Err(AuthError::NotSignedIn);
        }
        Ok(())
    }

    /// The cached access token while it is fresh, or a new one from the provider.
    ///
    /// A refresh runs in its own task, which shares `lock` and continues when the caller is cancelled.
    /// The provider replaces the refresh token before it answers,
    /// so abandoning the exchange would lose the only token it still accepts.
    async fn access_locked(&self, expected_scope: Option<&str>, lock: &SessionGuard) -> Result<String, AuthError> {
        let scope = self.account_scope()?;
        if expected_scope.is_some_and(|expected| expected != scope) {
            return Err(AuthError::NotSignedIn);
        }
        self.retry_refresh_token_save().await;
        if let Some(token) = self.access_token.lock().await.as_ref()
            && token.is_fresh()
        {
            return Ok(token.value.clone());
        }
        let session = self.this.upgrade().ok_or(AuthError::Platform)?;
        let lock = Arc::clone(lock);
        tokio::spawn(async move {
            let result = session.exchange_refresh_token().await;
            drop(lock);
            result
        })
        .await
        .map_err(|_| AuthError::Platform)?
    }

    /// Exchange the refresh token and save its replacement, while the caller holds the session lock.
    async fn exchange_refresh_token(&self) -> Result<String, AuthError> {
        let refresh_token = self.current_refresh_token().await?;
        let provider = self.provider_metadata().await?;
        let client = CoreClient::from_provider_metadata(provider, self.client_id.clone(), None)
            .set_redirect_uri(self.redirect_uri.clone());
        let response = match client
            .exchange_refresh_token(&openidconnect::RefreshToken::new(refresh_token))
            .map_err(|_| AuthError::InvalidProvider)?
            .request_async(&self.http)
            .await
        {
            Ok(response) => response,
            Err(RequestTokenError::ServerResponse(response))
                if response.error() == &CoreErrorResponseType::InvalidGrant =>
            {
                self.clear_local_session().await?;
                return Err(AuthError::NotSignedIn);
            }
            Err(_) => return Err(AuthError::Provider),
        };
        if let Some(rotated) = response.refresh_token() {
            let rotated = rotated.secret().to_owned();
            // Keep the session usable when saving fails, because the provider no longer accepts the stored token.
            let unsaved = self
                .platform
                .save_secret(self.storage_key.clone(), rotated.clone())
                .err()
                .map(|_| rotated);
            *self.unsaved_refresh_token.lock().await = unsaved;
        }
        let access_token = response.access_token().secret().to_owned();
        self.store_access_token(&access_token, response.expires_in()).await;
        Ok(access_token)
    }

    /// Save a rotated refresh token that secure storage rejected earlier, keeping it in memory if that fails again.
    async fn retry_refresh_token_save(&self) {
        let mut unsaved = self.unsaved_refresh_token.lock().await;
        if let Some(token) = unsaved.as_ref()
            && self
                .platform
                .save_secret(self.storage_key.clone(), token.clone())
                .is_ok()
        {
            *unsaved = None;
        }
    }

    /// The refresh token the provider accepts, which is the unsaved one when there is one.
    async fn current_refresh_token(&self) -> Result<String, AuthError> {
        let unsaved = self.unsaved_refresh_token.lock().await.clone();
        if let Some(token) = unsaved {
            return Ok(token);
        }
        self.platform
            .load_secret(self.storage_key.clone())
            .map_err(|_| AuthError::Platform)?
            .ok_or(AuthError::NotSignedIn)
    }

    fn stored_identity(&self) -> Result<Option<AuthIdentity>, AuthError> {
        let mut identity = self.identity.lock().map_err(|_| AuthError::Platform)?;
        let Some(stored) = self
            .platform
            .load_secret(self.identity_key.clone())
            .map_err(|_| AuthError::Platform)?
        else {
            return Ok(None);
        };
        let stored: AuthIdentity = serde_json::from_str(&stored).map_err(|_| AuthError::InvalidProvider)?;
        if stored.issuer != self.issuer_url.as_str() {
            return Err(AuthError::InvalidProvider);
        }
        if identity.as_ref().is_some_and(|current| current != &stored) {
            return Err(AuthError::NotSignedIn);
        }
        *identity = Some(stored.clone());
        drop(identity);
        Ok(Some(stored))
    }

    async fn clear_local_session(&self) -> Result<(), AuthError> {
        self.access_token.lock().await.take();
        self.unsaved_refresh_token.lock().await.take();
        let mut identity = self.identity.lock().map_err(|_| AuthError::Platform)?;
        self.platform
            .clear_secret(self.storage_key.clone())
            .map_err(|_| AuthError::Platform)?;
        *identity = None;
        drop(identity);
        self.platform
            .clear_secret(self.identity_key.clone())
            .map_err(|_| AuthError::Platform)?;
        self.platform
            .clear_secret(self.profile_key.clone())
            .map_err(|_| AuthError::Platform)?;
        Ok(())
    }

    async fn store_access_token(&self, value: &str, expires_in: Option<Duration>) {
        let duration = access_token_lifetime(value, expires_in, SystemTime::now());
        let expiry = SystemTime::now()
            .checked_add(duration)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mono = Instant::now().checked_add(duration).unwrap_or_else(Instant::now);
        *self.access_token.lock().await = Some(CachedAccessToken {
            value: value.to_owned(),
            expires_at: expiry,
            expires_mono: mono,
        });
    }

    async fn invalidate_provider(&self) {
        *self.provider.lock().await = None;
    }

    async fn provider_metadata(&self) -> Result<OidcProviderMetadata, AuthError> {
        let mut provider = self.provider.lock().await;
        if provider
            .as_ref()
            .is_none_or(|cached| cached.fetched_at.elapsed() >= PROVIDER_CACHE_TTL)
        {
            let metadata = OidcProviderMetadata::discover_async(self.issuer_url.clone(), &self.http)
                .await
                .map_err(|_| AuthError::Provider)?;
            if !self.http.allows(metadata.authorization_endpoint().url())
                || metadata
                    .token_endpoint()
                    .is_some_and(|endpoint| !self.http.allows(endpoint.url()))
            {
                return Err(AuthError::InvalidProvider);
            }
            *provider = Some(CachedProvider {
                metadata,
                fetched_at: Instant::now(),
            });
        }
        provider
            .as_ref()
            .map(|cached| cached.metadata.clone())
            .ok_or(AuthError::Provider)
    }
}

impl AccountProfile {
    fn from_claims(claims: &CoreIdTokenClaims) -> Self {
        Self {
            display_name: claims
                .name()
                .and_then(|name| name.get(None))
                .map(|name| name.as_str().to_owned()),
            email: claims.email().map(|email| email.as_str().to_owned()),
        }
    }
}

impl AuthIdentity {
    fn scope(&self) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{}\0{}", self.issuer, self.subject).as_bytes()))
    }
}

impl AdditionalProviderMetadata for OidcAdditionalMetadata {}

impl OidcClient {
    fn configured(issuer: &str) -> Result<Self, AuthError> {
        Self::configuration(issuer, !cfg!(debug_assertions))
    }

    fn configuration(issuer: &str, release: bool) -> Result<Self, AuthError> {
        Self::from_embedded(issuer, release, EmbeddedClient::BUILD)
    }

    /// Check `embedded` for `issuer` and return the client it describes.
    fn from_embedded(issuer: &str, release: bool, embedded: EmbeddedClient) -> Result<Self, AuthError> {
        let pinned = if release {
            embedded.release_issuer
        } else {
            embedded.debug_issuer
        };
        if Some(issuer) != pinned {
            return Err(AuthError::InvalidProvider);
        }
        let client_id = embedded
            .client_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or(AuthError::InvalidProvider)?;
        let origin = reqwest::Url::parse(issuer).map_err(|_| AuthError::InvalidProvider)?;
        if !AuthenticatedTransport::Https.allows(&origin) || origin.query().is_some() {
            return Err(AuthError::InvalidProvider);
        }
        let profile = embedded
            .profile
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|raw| {
                let url = reqwest::Url::parse(raw).map_err(|_| AuthError::InvalidProvider)?;
                if !AuthenticatedTransport::Https.allows(&url)
                    || url.query().is_some()
                    || url.origin() != origin.origin()
                {
                    return Err(AuthError::InvalidProvider);
                }
                Ok(url.to_string())
            })
            .transpose()?;
        let audience = embedded.audience.map(str::trim).filter(|value| !value.is_empty());
        let extra_scopes = embedded
            .scopes
            .map_or_else(Vec::new, |raw| raw.split_whitespace().map(ToOwned::to_owned).collect());
        let callback = embedded.callback.ok_or(AuthError::InvalidProvider)?;
        let platform = embedded.platform.ok_or(AuthError::InvalidProvider)?;
        if !is_valid_native_callback(platform, callback, release) {
            return Err(AuthError::InvalidProvider);
        }
        Ok(Self {
            client_id,
            callback,
            audience,
            extra_scopes,
            profile,
        })
    }

    fn scopes(&self, fresh: bool) -> Vec<Scope> {
        if fresh {
            Vec::new()
        } else {
            self.extra_scopes.iter().cloned().map(Scope::new).collect()
        }
    }
}

impl EmbeddedClient {
    /// The settings this build embeds.
    const BUILD: Self = Self {
        debug_issuer: option_env!("FIELDLOG_OIDC_ISSUER"),
        release_issuer: option_env!("FIELDLOG_RELEASE_OIDC_ISSUER"),
        client_id: option_env!("FIELDLOG_OIDC_CLIENT_ID"),
        profile: option_env!("FIELDLOG_OIDC_PROFILE_URL"),
        audience: option_env!("FIELDLOG_OIDC_AUDIENCE"),
        scopes: option_env!("FIELDLOG_OIDC_SCOPES"),
        callback: option_env!("FIELDLOG_OIDC_CALLBACK"),
        platform: option_env!("FIELDLOG_NATIVE_PLATFORM"),
    };
}

impl CachedAccessToken {
    fn is_fresh(&self) -> bool {
        let wall_remaining = self.expires_at.duration_since(SystemTime::now()).unwrap_or_default();
        let mono_remaining = self.expires_mono.saturating_duration_since(Instant::now());
        outlasts_expiry_skew(wall_remaining, mono_remaining)
    }
}

impl<'a> AsyncHttpClient<'a> for OidcHttpClient {
    type Error = OidcHttpError;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, Self::Error>> + Send + 'a>>;

    fn call(&'a self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let url = openidconnect::url::Url::parse(&request.uri().to_string()).map_err(|_| OidcHttpError::Origin)?;
            if !self.allows(&url) {
                return Err(OidcHttpError::Origin);
            }
            let (parts, body) = request.into_parts();
            let mut response = self
                .client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .body(body)
                .send()
                .await?;
            let mut builder = openidconnect::http::Response::builder().status(response.status());
            if let Some(headers) = builder.headers_mut() {
                headers.clone_from(response.headers());
            }
            let bytes =
                read_body_within(&mut response, MAX_OIDC_RESPONSE_BYTES)
                    .await
                    .map_err(|error| match error {
                        BodyReadError::Transfer(error) => OidcHttpError::Http(error),
                        BodyReadError::TooLarge => OidcHttpError::TooLarge,
                    })?;
            builder.body(bytes).map_err(|_| OidcHttpError::Response)
        })
    }
}

impl OidcHttpClient {
    fn allows(&self, url: &openidconnect::url::Url) -> bool {
        self.transport.allows(url)
            && self
                .allowed_origin
                .as_ref()
                .is_none_or(|allowed| url.origin() == *allowed)
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for AuthError {
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Platform
    }
}

/// Check the selected public native client before packaging a mobile core.
///
/// # Errors
/// Returns an error for missing IDs, disallowed callbacks, or an unpinned issuer or profile URL.
pub fn validate_native_client(issuer: &str, release: bool) -> Result<(), AuthError> {
    OidcClient::configuration(issuer, release).map(|_| ())
}

/// Return the embedded native issuer only when this build has a usable OIDC client.
#[uniffi::export]
#[must_use]
pub fn native_issuer() -> Option<String> {
    let issuer = if cfg!(debug_assertions) {
        option_env!("FIELDLOG_OIDC_ISSUER")
    } else {
        option_env!("FIELDLOG_RELEASE_OIDC_ISSUER")
    }?;
    OidcClient::configured(issuer).ok().map(|_| issuer.to_owned())
}

/// Return the embedded OAuth callback URI when this build has a configured native client.
#[uniffi::export]
#[must_use]
pub fn native_callback_url() -> Option<String> {
    option_env!("FIELDLOG_OIDC_CALLBACK").map(ToOwned::to_owned)
}

/// Report the actions configured for this issuer and native client.
#[must_use]
#[uniffi::export]
pub fn broker_options(issuer: &str) -> BrokerOptions {
    let config = OidcClient::configured(issuer).ok();
    BrokerOptions {
        registration: config.is_some(),
    }
}

/// How long to reuse an access token before refreshing it.
///
/// Prefers the token response's `expires_in`, then the `exp` claim of a JWT access token, then a short default.
/// The claim is only read to schedule refreshes. The backend verifies every token it receives.
fn access_token_lifetime(value: &str, expires_in: Option<Duration>, now: SystemTime) -> Duration {
    if let Some(lifetime) = expires_in {
        return lifetime;
    }
    jwt_expiry(value).map_or(DEFAULT_ACCESS_TOKEN_LIFETIME, |expiry| {
        expiry.duration_since(now).unwrap_or_default()
    })
}

/// The `exp` claim of a JWT, without verifying its signature.
pub fn jwt_expiry(value: &str) -> Option<SystemTime> {
    #[derive(serde::Deserialize)]
    struct Expiry {
        exp: u64,
    }
    let payload = value.split('.').nth(1)?;
    let claims: Expiry = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(claims.exp))
}

fn check_fresh_time(started: SystemTime, authenticated: SystemTime, now: SystemTime) -> Result<(), AuthError> {
    if started.duration_since(authenticated).unwrap_or_default() > TOKEN_EXPIRY_SKEW
        || authenticated.duration_since(now).unwrap_or_default() > TOKEN_EXPIRY_SKEW
        || now.duration_since(authenticated).unwrap_or_default() > Duration::from_secs(300)
    {
        return Err(AuthError::InvalidProvider);
    }
    Ok(())
}

/// The issuer origin that a plain HTTP loopback test provider keeps its endpoints on.
#[cfg(test)]
fn test_loopback_origin(
    transport: AuthenticatedTransport,
    issuer: &openidconnect::url::Url,
) -> Option<openidconnect::url::Origin> {
    (matches!(transport, AuthenticatedTransport::TestLoopbackHttp) && issuer.scheme() == "http")
        .then(|| issuer.origin())
}

/// Whether both the wall clock and the monotonic clock leave more than [`TOKEN_EXPIRY_SKEW`] before expiry.
fn outlasts_expiry_skew(wall_remaining: Duration, mono_remaining: Duration) -> bool {
    wall_remaining > TOKEN_EXPIRY_SKEW && mono_remaining > TOKEN_EXPIRY_SKEW
}

fn shared_session_lock(key: &str) -> Result<Arc<Mutex<()>>, AuthError> {
    let mut locks = SESSION_LOCKS
        .get_or_init(StdMutex::default)
        .lock()
        .map_err(|_| AuthError::Platform)?;
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key.to_owned(), Arc::downgrade(&lock));
    drop(locks);
    Ok(lock)
}

const fn is_pending_fresh(started_at_secs: u64, now_secs: u64) -> bool {
    if started_at_secs > now_secs.saturating_add(PENDING_AUTH_SKEW.as_secs()) {
        return false;
    }
    now_secs.saturating_sub(started_at_secs) <= PENDING_AUTH_TTL.as_secs()
}

fn is_valid_native_callback(platform: &str, callback: &str, release: bool) -> bool {
    if !matches!(platform, "ios" | "macos" | "android") {
        return false;
    }
    let expected_https_path = format!("/auth/callback/{platform}");
    if let Ok(url) = reqwest::Url::parse(callback)
        && AuthenticatedTransport::Https.allows(&url)
        && url.path() == expected_https_path
        && url.query().is_none()
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| !host.is_empty() && host.contains('.'))
    {
        return true;
    }
    #[cfg(debug_assertions)]
    {
        if release {
            return false;
        }
        ["debug", "test"]
            .iter()
            .any(|variant| callback == format!("dev.fieldlog.{platform}-{variant}:/oauth2redirect"))
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = release;
        false
    }
}

/// The code and state of a callback that [`parse_callback`] accepts, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub fn callback_parts(callback: &str, expected_redirect: &str) -> Option<crate::fuzzing::CallbackParts> {
    let parsed = parse_callback(callback, expected_redirect).ok()?;
    Some(crate::fuzzing::CallbackParts {
        code: parsed.code.secret().clone(),
        state: parsed.state.secret().clone(),
    })
}

fn parse_callback(callback: &str, expected_redirect: &str) -> Result<AuthorizationCallback, AuthError> {
    let callback = openidconnect::url::Url::parse(callback).map_err(|_| AuthError::InvalidCallback)?;
    let mut expected = openidconnect::url::Url::parse(expected_redirect).map_err(|_| AuthError::InvalidProvider)?;
    let mut actual = callback.clone();
    expected.set_query(None);
    actual.set_query(None);
    if expected != actual || callback.fragment().is_some() {
        return Err(AuthError::InvalidCallback);
    }
    let mut code = None;
    let mut state = None;
    let mut provider_error = false;
    for (name, value) in callback.query_pairs() {
        match name.as_ref() {
            "code" if code.is_none() => code = Some(AuthorizationCode::new(value.into_owned())),
            "state" if state.is_none() => state = Some(CsrfToken::new(value.into_owned())),
            "code" | "state" => return Err(AuthError::InvalidCallback),
            "error" => provider_error = true,
            _ => {}
        }
    }
    if provider_error {
        return Err(AuthError::Cancelled);
    }
    Ok(AuthorizationCallback {
        code: code.ok_or(AuthError::InvalidCallback)?,
        state: state.ok_or(AuthError::InvalidCallback)?,
    })
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Mutex};

    use base64::Engine as _;
    use sha2::{Digest, Sha256};

    use std::time::{Duration, SystemTime};

    use super::{
        AsyncHttpClient, AuthError, AuthPlatform, AuthSession, AuthenticatedTransport, DEFAULT_ACCESS_TOKEN_LIFETIME,
        EmbeddedClient, OidcClient, OidcHttpClient, OidcHttpError, URL_SAFE_NO_PAD, access_token_lifetime,
        check_fresh_time, is_valid_native_callback, outlasts_expiry_skew, parse_callback, validate_native_client,
    };
    #[cfg(not(debug_assertions))]
    use crate::release_configuration;

    #[derive(Default)]
    struct MemoryPlatform {
        secrets: Mutex<HashMap<String, String>>,
    }

    #[async_trait::async_trait]
    impl AuthPlatform for MemoryPlatform {
        async fn authorize(&self, _: String) -> Result<Option<String>, AuthError> {
            Ok(None)
        }

        fn load_secret(&self, key: String) -> Result<Option<String>, AuthError> {
            Ok(self.secrets.lock().map_err(|_| AuthError::Platform)?.get(&key).cloned())
        }

        fn save_secret(&self, key: String, value: String) -> Result<(), AuthError> {
            self.secrets.lock().map_err(|_| AuthError::Platform)?.insert(key, value);
            Ok(())
        }

        fn clear_secret(&self, key: String) -> Result<(), AuthError> {
            self.secrets.lock().map_err(|_| AuthError::Platform)?.remove(&key);
            Ok(())
        }

        fn preferred_language(&self) -> Option<String> {
            None
        }
    }

    /// A complete debug and release client for `https://id.example.test` on iOS.
    const EMBEDDED: EmbeddedClient = EmbeddedClient {
        debug_issuer: Some("https://id.example.test"),
        release_issuer: Some("https://id.example.test"),
        client_id: Some(" fieldlog-ios "),
        profile: Some(" https://id.example.test/account "),
        audience: Some(" fieldlog-api "),
        scopes: Some("notes:read  notes:write"),
        callback: Some("https://app.example.test/auth/callback/ios"),
        platform: Some("ios"),
    };

    #[test]
    fn embedded_clients_trim_their_settings() {
        let client = OidcClient::from_embedded("https://id.example.test", true, EMBEDDED).unwrap();
        assert_eq!(client.client_id, "fieldlog-ios");
        assert_eq!(client.callback, "https://app.example.test/auth/callback/ios");
        assert_eq!(client.audience, Some("fieldlog-api"));
        assert_eq!(client.extra_scopes, ["notes:read", "notes:write"]);
        assert_eq!(client.profile.as_deref(), Some("https://id.example.test/account"));

        let minimal = EmbeddedClient {
            profile: Some(" "),
            audience: Some(" "),
            scopes: None,
            ..EMBEDDED
        };
        let client = OidcClient::from_embedded("https://id.example.test", false, minimal).unwrap();
        assert_eq!(client.profile, None);
        assert_eq!(client.audience, None);
        assert_eq!(client.extra_scopes, Vec::<String>::new());
    }

    #[test]
    fn embedded_clients_refuse_incomplete_or_unsafe_settings() {
        type Change = fn(&mut EmbeddedClient);
        let refused: [(&str, bool, Change); 14] = [
            ("https://other.example.test", true, |_| {}),
            ("https://id.example.test", true, |client| client.release_issuer = None),
            ("https://id.example.test", false, |client| client.debug_issuer = None),
            ("http://id.example.test", false, |client| {
                client.debug_issuer = Some("http://id.example.test");
            }),
            ("https://id.example.test?tenant=a", false, |client| {
                client.debug_issuer = Some("https://id.example.test?tenant=a");
            }),
            ("https://id.example.test", false, |client| client.client_id = Some("  ")),
            ("https://id.example.test", false, |client| client.client_id = None),
            ("https://id.example.test", false, |client| {
                client.profile = Some("http://id.example.test/account");
            }),
            ("https://id.example.test", false, |client| {
                client.profile = Some("https://id.example.test/account?tab=1");
            }),
            ("https://id.example.test", false, |client| {
                client.profile = Some("https://other.example.test/account");
            }),
            ("https://id.example.test", false, |client| {
                client.profile = Some("not a url");
            }),
            ("https://id.example.test", false, |client| client.callback = None),
            ("https://id.example.test", false, |client| client.platform = None),
            ("https://id.example.test", false, |client| {
                client.platform = Some("android");
            }),
        ];
        for (index, (issuer, release, change)) in refused.into_iter().enumerate() {
            let mut embedded = EMBEDDED;
            change(&mut embedded);
            assert!(
                matches!(
                    OidcClient::from_embedded(issuer, release, embedded),
                    Err(AuthError::InvalidProvider)
                ),
                "case {index}"
            );
        }
    }

    #[test]
    fn unpinned_issuers_fail_native_client_validation() {
        for release in [false, true] {
            assert!(matches!(
                validate_native_client("https://unpinned.example.test", release),
                Err(AuthError::InvalidProvider)
            ));
        }
    }

    #[test]
    fn oidc_client_extra_scopes_are_omitted_on_fresh_reauth() {
        let config = super::OidcClient {
            client_id: "fieldlog-ios",
            callback: "dev.fieldlog.ios-test:/oauth2redirect",
            audience: Some("fieldlog-api"),
            extra_scopes: vec!["notes:read".into(), "notes:write".into()],
            profile: Some("https://id.test/account".into()),
        };
        assert_eq!(
            config.scopes(false).iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            ["notes:read", "notes:write"]
        );
        assert_eq!(config.scopes(true), Vec::<super::Scope>::new());
    }

    #[test]
    fn callback_requires_registered_uri_and_unique_code_and_state() {
        let expected = "dev.fieldlog.app:/oauth2redirect";
        let parsed = parse_callback("dev.fieldlog.app:/oauth2redirect?code=abc&state=xyz", expected).unwrap();
        assert_eq!(parsed.code.secret(), "abc");
        assert_eq!(parsed.state.secret(), "xyz");

        for callback in [
            "dev.fieldlog.app:/other?code=abc&state=xyz",
            "dev.fieldlog.app:/oauth2redirect?code=abc&state=xyz&state=other",
            "dev.fieldlog.app:/oauth2redirect?code=abc&code=other&state=xyz",
            "dev.fieldlog.app:/oauth2redirect?code=abc&state=xyz#fragment",
        ] {
            assert!(matches!(
                parse_callback(callback, expected),
                Err(AuthError::InvalidCallback)
            ));
        }
    }

    #[test]
    fn provider_errors_are_not_treated_as_successful_callbacks() {
        assert!(matches!(
            parse_callback(
                "dev.fieldlog.app:/oauth2redirect?error=access_denied&state=xyz",
                "dev.fieldlog.app:/oauth2redirect"
            ),
            Err(AuthError::Cancelled)
        ));
    }

    #[test]
    fn issuer_and_provider_endpoints_require_https() {
        let platform = std::sync::Arc::new(MemoryPlatform::default());
        for issuer in [
            "http://localhost:8180",
            "http://127.0.0.1:8180",
            "http://[::1]:8180",
            "http://id.example.org",
            "https://user@id.example.org",
            "https://id.example.org?query=1",
            "https://id.example.org#fragment",
        ] {
            assert!(matches!(
                AuthSession::new(issuer.to_owned(), platform.clone(),),
                Err(AuthError::InvalidProvider)
            ));
        }
        let http = OidcHttpClient {
            client: reqwest::Client::new(),
            allowed_origin: None,
            transport: AuthenticatedTransport::Https,
        };
        assert!(http.allows(&openidconnect::url::Url::parse("https://id.example.org/token?audience=api").unwrap()));
        for endpoint in [
            "http://localhost:8180/token",
            "http://127.0.0.1:8180/jwks",
            "http://id.example.org/authorize",
            "https://user@id.example.org/token",
            "https://id.example.org/token#fragment",
        ] {
            assert!(!http.allows(&openidconnect::url::Url::parse(endpoint).unwrap()));
        }
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_sessions_accept_only_the_configured_issuer_and_origin() {
        let platform = std::sync::Arc::new(MemoryPlatform::default());
        if let Ok(configuration) = release_configuration() {
            let session = AuthSession::build(
                super::flow_tests::test_client(),
                configuration.oidc_issuer.clone(),
                platform.clone(),
                None,
                AuthenticatedTransport::Https,
            )
            .unwrap();
            let issuer = openidconnect::url::Url::parse(&configuration.oidc_issuer).unwrap();
            assert!(session.http.allows(&issuer));
            let mut outside_origin = issuer.clone();
            let other_host = if issuer.host_str() == Some("other.invalid") {
                "another.invalid"
            } else {
                "other.invalid"
            };
            outside_origin.set_host(Some(other_host)).unwrap();
            assert!(!session.http.allows(&outside_origin));
            let mut other = issuer;
            other.set_path("/unapproved-issuer");
            if other.as_str() == configuration.oidc_issuer {
                other.set_path("/another-unapproved-issuer");
            }
            assert!(matches!(
                AuthSession::new(other.to_string(), platform,),
                Err(AuthError::InvalidProvider)
            ));
        } else {
            assert!(matches!(
                AuthSession::new("https://identity.example/realm".into(), platform,),
                Err(AuthError::InvalidProvider)
            ));
        }
    }

    #[tokio::test]
    async fn oidc_rejects_cleartext_before_opening_a_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = OidcHttpClient {
            client: reqwest::Client::new(),
            allowed_origin: None,
            transport: AuthenticatedTransport::Https,
        };
        let mut request = openidconnect::HttpRequest::new(Vec::new());
        *request.uri_mut() = format!("http://{}/token", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        assert!(matches!(client.call(request).await, Err(OidcHttpError::Origin)));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn oidc_responses_are_read_up_to_256_kib() {
        let app = axum::Router::new().route(
            "/document/{length}",
            axum::routing::get(
                |axum::extract::Path(length): axum::extract::Path<usize>| async move { vec![b'a'; length] },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = OidcHttpClient {
            client: reqwest::Client::new(),
            allowed_origin: None,
            transport: AuthenticatedTransport::TestLoopbackHttp,
        };
        let fetch = |length: usize| {
            let mut request = openidconnect::HttpRequest::new(Vec::new());
            *request.uri_mut() = format!("http://{address}/document/{length}").parse().unwrap();
            client.call(request)
        };
        assert_eq!(fetch(262_144).await.unwrap().body().len(), 262_144);
        assert!(matches!(fetch(262_145).await, Err(OidcHttpError::TooLarge)));
        server.abort();
    }

    #[test]
    fn fresh_sign_ins_allow_30_seconds_of_skew_and_5_minutes_of_age() {
        let authenticated = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let past = |by: Duration| authenticated - by;
        let later = |by: Duration| authenticated + by;
        let skew = Duration::from_secs(30);
        let over = |limit: Duration| limit + Duration::from_nanos(1);
        check_fresh_time(later(skew), authenticated, authenticated).unwrap();
        check_fresh_time(authenticated, authenticated, past(skew)).unwrap();
        check_fresh_time(authenticated, authenticated, later(Duration::from_mins(5))).unwrap();
        for (started, now) in [
            (later(over(skew)), authenticated),
            (authenticated, past(over(skew))),
            (authenticated, later(over(Duration::from_mins(5)))),
        ] {
            assert!(matches!(
                check_fresh_time(started, authenticated, now),
                Err(AuthError::InvalidProvider)
            ));
        }
    }

    #[test]
    fn access_tokens_stay_fresh_while_both_clocks_leave_more_than_30_seconds() {
        let skew = Duration::from_secs(30);
        let more = Duration::from_secs(31);
        assert!(outlasts_expiry_skew(more, more));
        assert!(!outlasts_expiry_skew(skew, more));
        assert!(!outlasts_expiry_skew(more, skew));
    }

    #[test]
    fn https_callbacks_need_a_dotted_host() {
        assert!(is_valid_native_callback(
            "ios",
            "https://app.example.test/auth/callback/ios",
            true
        ));
        assert!(!is_valid_native_callback(
            "ios",
            "https://localhost/auth/callback/ios",
            true
        ));
    }

    #[test]
    fn sessions_with_one_storage_key_share_one_lock_while_it_is_held() {
        let held = super::shared_session_lock("shared-lock-test").unwrap();
        let again = super::shared_session_lock("shared-lock-test").unwrap();
        assert!(std::sync::Arc::ptr_eq(&held, &again));
        let other = super::shared_session_lock("other-lock-test").unwrap();
        assert!(!std::sync::Arc::ptr_eq(&held, &other));
    }

    #[test]
    fn issuers_with_a_query_are_refused() {
        let built = AuthSession::build(
            super::flow_tests::test_client(),
            "http://127.0.0.1:9/?tenant=a".into(),
            std::sync::Arc::new(MemoryPlatform::default()),
            None,
            AuthenticatedTransport::TestLoopbackHttp,
        );
        assert!(matches!(built, Err(AuthError::InvalidProvider)));
    }

    #[test]
    fn account_scope_is_derived_from_the_persisted_issuer_and_subject() {
        let platform = std::sync::Arc::new(MemoryPlatform::default());
        let session = AuthSession::build(
            super::flow_tests::test_client(),
            "https://id.example.org".into(),
            platform.clone(),
            None,
            AuthenticatedTransport::TestLoopbackHttp,
        )
        .unwrap();
        assert!(matches!(session.account_scope(), Err(AuthError::NotSignedIn)));

        let scope = format!("{}:{}", "https://id.example.org", "fieldlog-ios");
        let storage_key = format!(
            "fieldlog-refresh-{}-identity",
            URL_SAFE_NO_PAD.encode(Sha256::digest(scope.as_bytes()))
        );
        platform
            .save_secret(
                storage_key.clone(),
                r#"{"issuer":"https://id.example.org","subject":"user-123"}"#.into(),
            )
            .unwrap();
        platform
            .save_secret(storage_key.trim_end_matches("-identity").into(), "refresh".into())
            .unwrap();
        let first = session.account_scope().unwrap();
        assert_eq!(first, session.account_scope().unwrap());

        platform
            .save_secret(
                storage_key,
                r#"{"issuer":"https://id.example.org","subject":"user-456"}"#.into(),
            )
            .unwrap();
        let switched_session = AuthSession::build(
            super::flow_tests::test_client(),
            "https://id.example.org".into(),
            platform,
            None,
            AuthenticatedTransport::TestLoopbackHttp,
        )
        .unwrap();
        assert_ne!(first, switched_session.account_scope().unwrap());
    }

    #[test]
    fn release_callbacks_require_verified_https_paths_and_reject_custom_schemes() {
        assert!(super::is_valid_native_callback(
            "ios",
            "https://fieldlog.example/auth/callback/ios",
            true
        ));
        assert!(super::is_valid_native_callback(
            "android",
            "https://fieldlog.example/auth/callback/android",
            true
        ));
        assert!(!super::is_valid_native_callback(
            "ios",
            "dev.fieldlog.ios-release:/oauth2redirect",
            true
        ));
        assert!(!super::is_valid_native_callback(
            "android",
            "dev.fieldlog.android-release:/oauth2redirect",
            true
        ));
        assert!(!super::is_valid_native_callback(
            "ios",
            "https://fieldlog.example/auth/callback/android",
            true
        ));
        assert!(!super::is_valid_native_callback(
            "android",
            "http://fieldlog.example/auth/callback/android",
            true
        ));
        assert_eq!(
            super::is_valid_native_callback("android", "dev.fieldlog.android-debug:/oauth2redirect", false),
            cfg!(debug_assertions)
        );
        assert_eq!(
            super::is_valid_native_callback("ios", "dev.fieldlog.ios-test:/oauth2redirect", false),
            cfg!(debug_assertions)
        );
        assert!(super::is_valid_native_callback(
            "android",
            "https://fieldlog.example/auth/callback/android",
            false
        ));
    }

    #[test]
    fn macos_callbacks_accept_its_own_https_path_and_debug_schemes() {
        assert!(super::is_valid_native_callback(
            "macos",
            "https://fieldlog.example/auth/callback/macos",
            true
        ));
        assert!(super::is_valid_native_callback(
            "macos",
            "https://fieldlog.example/auth/callback/macos",
            false
        ));
        assert_eq!(
            super::is_valid_native_callback("macos", "dev.fieldlog.macos-debug:/oauth2redirect", false),
            cfg!(debug_assertions)
        );
        assert_eq!(
            super::is_valid_native_callback("macos", "dev.fieldlog.macos-test:/oauth2redirect", false),
            cfg!(debug_assertions)
        );
    }

    #[test]
    fn macos_callbacks_reject_other_paths_schemes_and_queries() {
        for callback in [
            "https://fieldlog.example/auth/callback/ios",
            "http://fieldlog.example/auth/callback/macos",
            "https://fieldlog.example/auth/callback/macos?next=/",
            "dev.fieldlog.macos-debug:/oauth2redirect",
            "dev.fieldlog.macos-release:/oauth2redirect",
        ] {
            assert!(!super::is_valid_native_callback("macos", callback, true), "{callback}");
        }
        assert!(!super::is_valid_native_callback(
            "macos",
            "dev.fieldlog.ios-debug:/oauth2redirect",
            false
        ));
        assert!(!super::is_valid_native_callback(
            "ios",
            "https://fieldlog.example/auth/callback/macos",
            true
        ));
    }

    #[test]
    fn pending_authorization_freshness_rejects_expired_and_future_timestamps() {
        assert!(super::is_pending_fresh(1000, 1000));
        assert!(super::is_pending_fresh(1000, 1600));
        assert!(!super::is_pending_fresh(1000, 1601));
        assert!(super::is_pending_fresh(1060, 1000));
        assert!(!super::is_pending_fresh(1061, 1000));
    }

    #[test]
    fn access_tokens_without_expires_in_use_their_jwt_expiry_or_a_default() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let claims = URL_SAFE_NO_PAD.encode(br#"{"exp":1000600,"sub":"user"}"#);
        let jwt = format!("e30.{claims}.signature");
        assert_eq!(access_token_lifetime(&jwt, None, now), Duration::from_secs(600));
        assert_eq!(
            access_token_lifetime(&jwt, Some(Duration::from_secs(60)), now),
            Duration::from_secs(60)
        );
        assert_eq!(
            access_token_lifetime("opaque-token", None, now),
            DEFAULT_ACCESS_TOKEN_LIFETIME
        );
    }
}
