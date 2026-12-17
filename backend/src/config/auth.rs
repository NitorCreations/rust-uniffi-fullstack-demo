//! Bearer-token verification and authenticated notebook settings read from OIDC_* and WEB_* variables.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::time::Duration;

use reqwest::Url;

use super::{ConfigError, DEFAULT_REQUEST_TIMEOUT, ServiceEnvironment, invalid, provider_url, read_timeout, read_var};

/// Browser application configuration. Debug output omits the client secret.
#[derive(Clone)]
pub struct WebConfig {
    pub(crate) origin: Url,
    pub(crate) issuer: openidconnect::IssuerUrl,
    pub(crate) profile: Option<Url>,
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) timeout: Duration,
    #[cfg(feature = "local-dev")]
    pub(crate) development_ca: Option<std::path::PathBuf>,
}

/// Request authentication settings.
#[derive(Debug, Clone, Default)]
pub struct AuthConfig {
    /// OpenID Connect access-token verification, if configured.
    pub oidc: Option<OidcConfig>,
    /// Treat requests without a bearer token as the seeded development account.
    /// Only allowed in development.
    #[cfg(feature = "local-dev")]
    pub dev_anonymous: bool,
}

/// OpenID Connect provider settings for verifying bearer access tokens.
#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// Expected `iss` claim, exactly as the provider issues it.
    pub issuer: String,
    /// Expected `aud` claim identifying this API.
    pub audience: String,
    /// Optional allowlist of OIDC client IDs permitted as `azp`/`client_id` callers.
    pub allowed_clients: HashSet<String>,
    /// Where to fetch signing keys.
    /// Defaults to the `jwks_uri` from the issuer's discovery document.
    /// Set it when the backend reaches the provider through a different network address than clients.
    pub jwks_url: Option<Url>,
    /// Exclusive root for development-only discovery on the exact HTTPS issuer origin.
    #[cfg(feature = "local-dev")]
    pub development_ca: Option<reqwest::Certificate>,
}

impl fmt::Debug for WebConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebConfig")
            .field("origin", &self.origin)
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

pub(super) fn read_web(
    lookup: &impl Fn(&str) -> Option<OsString>,
    auth: &AuthConfig,
    environment: ServiceEnvironment,
) -> Result<Option<WebConfig>, ConfigError> {
    let read = |name| read_var(lookup, name);
    let origin = read("WEB_ORIGIN")?;
    let client_id = read("WEB_OIDC_CLIENT_ID")?;
    let client_secret = read("WEB_OIDC_CLIENT_SECRET")?;
    let development_ca = read("WEB_OIDC_DEVELOPMENT_CA")?;
    #[cfg(feature = "local-dev")]
    let dev_ca_forbidden = development_ca.is_some() && environment != ServiceEnvironment::Development;
    #[cfg(not(feature = "local-dev"))]
    let dev_ca_forbidden = {
        let _ = environment;
        development_ca.is_some()
    };
    if dev_ca_forbidden {
        return Err(invalid(
            "WEB_OIDC_DEVELOPMENT_CA",
            "set".into(),
            "only allowed in development",
        ));
    }
    if origin.is_none() && client_id.is_none() && client_secret.is_none() && development_ca.is_none() {
        return Ok(None);
    }
    #[cfg(feature = "local-dev")]
    let oidc = auth
        .oidc
        .as_ref()
        .filter(|_| !auth.dev_anonymous)
        .ok_or(ConfigError::WebRequiresOidc)?;
    #[cfg(not(feature = "local-dev"))]
    let oidc = auth.oidc.as_ref().ok_or(ConfigError::WebRequiresOidc)?;
    let origin = web_url("WEB_ORIGIN", &origin.ok_or(ConfigError::Missing("WEB_ORIGIN"))?, true)?;
    let issuer_url = web_url("OIDC_ISSUER", &oidc.issuer, false)?;
    let profile = if let Some(value) = read("WEB_OIDC_PROFILE_URL")? {
        let endpoint = web_url("WEB_OIDC_PROFILE_URL", &value, false)?;
        if endpoint.origin() != issuer_url.origin() {
            return Err(invalid(
                "WEB_OIDC_PROFILE_URL",
                "[redacted]".into(),
                "an HTTPS URL on the issuer origin",
            ));
        }
        Some(endpoint)
    } else {
        None
    };
    // OIDC compares the exact issuer identifier, including the distinction between an absent path and `/`.
    let issuer = openidconnect::IssuerUrl::new(oidc.issuer.clone())
        .map_err(|_| invalid("OIDC_ISSUER", "[redacted]".into(), "an HTTPS issuer URL"))?;
    let client_id = client_id
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .ok_or(ConfigError::Missing("WEB_OIDC_CLIENT_ID"))?;
    Ok(Some(WebConfig {
        origin,
        issuer,
        profile,
        client_id,
        client_secret: client_secret
            .filter(|secret| !secret.trim().is_empty())
            .ok_or(ConfigError::Missing("WEB_OIDC_CLIENT_SECRET"))?,
        timeout: read_timeout(lookup, "WEB_OIDC_TIMEOUT_SECONDS", DEFAULT_REQUEST_TIMEOUT)?,
        #[cfg(feature = "local-dev")]
        development_ca: development_ca.map(Into::into),
    }))
}

fn web_url(name: &'static str, value: &str, origin_only: bool) -> Result<Url, ConfigError> {
    Url::parse(value)
        .ok()
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && url.query().is_none()
                && (!origin_only || url.path() == "/")
        })
        .ok_or_else(|| {
            invalid(
                name,
                "[redacted]".into(),
                "an HTTPS URL without user info, query or fragment (origin only for WEB_ORIGIN)",
            )
        })
}

pub(super) fn read_auth(
    lookup: &impl Fn(&str) -> Option<OsString>,
    environment: ServiceEnvironment,
) -> Result<AuthConfig, ConfigError> {
    let dev_anonymous = match read_var(lookup, "AUTH_DEV_ANONYMOUS")?.as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(other) => return Err(invalid("AUTH_DEV_ANONYMOUS", other.to_owned(), "true or false")),
    };
    #[cfg(feature = "local-dev")]
    if dev_anonymous && environment != ServiceEnvironment::Development {
        return Err(ConfigError::DevAnonymousOutsideDevelopment);
    }
    #[cfg(not(feature = "local-dev"))]
    if dev_anonymous {
        return Err(ConfigError::DevAnonymousOutsideDevelopment);
    }
    let issuer = read_var(lookup, "OIDC_ISSUER")?;
    let audience = read_var(lookup, "OIDC_AUDIENCE")?;
    let jwks_url = read_var(lookup, "OIDC_JWKS_URL")?
        .map(|value| provider_url("OIDC_JWKS_URL", &value, environment))
        .transpose()?;
    let oidc = match (issuer, audience) {
        (Some(issuer), Some(audience)) => {
            provider_url("OIDC_ISSUER", &issuer, environment)?;
            let audience = audience.trim().to_owned();
            if audience.is_empty() {
                return Err(invalid("OIDC_AUDIENCE", audience, "a non-empty audience identifier"));
            }
            let allowed_clients = read_var(lookup, "OIDC_ALLOWED_CLIENTS")?
                .map(|value| parse_allowed_clients(&value))
                .transpose()?
                .unwrap_or_default();
            #[cfg(feature = "local-dev")]
            let development_ca = read_var(lookup, "OIDC_DEVELOPMENT_CA")?
                .map(|path| {
                    let error = || {
                        invalid(
                            "OIDC_DEVELOPMENT_CA",
                            "[redacted]".into(),
                            "a readable PEM CA for development HTTPS discovery without a JWKS override",
                        )
                    };
                    if environment != ServiceEnvironment::Development
                        || !issuer.starts_with("https://")
                        || jwks_url.is_some()
                    {
                        return Err(error());
                    }
                    let bytes = std::fs::read(path).map_err(|_| error())?;
                    reqwest::Certificate::from_pem(&bytes).map_err(|_| error())
                })
                .transpose()?;
            #[cfg(not(feature = "local-dev"))]
            if read_var(lookup, "OIDC_DEVELOPMENT_CA")?.is_some() {
                return Err(invalid(
                    "OIDC_DEVELOPMENT_CA",
                    "[redacted]".into(),
                    "only allowed in development builds",
                ));
            }
            Some(OidcConfig {
                issuer,
                audience,
                allowed_clients,
                jwks_url,
                #[cfg(feature = "local-dev")]
                development_ca,
            })
        }
        (Some(_), None) => return Err(ConfigError::Missing("OIDC_AUDIENCE")),
        (None, Some(_)) => return Err(ConfigError::Missing("OIDC_ISSUER")),
        (None, None) => None,
    };
    if oidc.is_none() && !dev_anonymous {
        return Err(ConfigError::NoAuthentication);
    }
    Ok(AuthConfig {
        oidc,
        #[cfg(feature = "local-dev")]
        dev_anonymous,
    })
}

fn parse_allowed_clients(value: &str) -> Result<HashSet<String>, ConfigError> {
    let error = || {
        invalid(
            "OIDC_ALLOWED_CLIENTS",
            "[redacted]".into(),
            "comma-separated non-empty OIDC client IDs",
        )
    };
    let mut clients = HashSet::new();
    for entry in value.split(',') {
        let client = entry.trim();
        if client.is_empty() || !clients.insert(client.to_owned()) {
            return Err(error());
        }
    }
    if clients.is_empty() {
        return Err(error());
    }
    Ok(clients)
}
