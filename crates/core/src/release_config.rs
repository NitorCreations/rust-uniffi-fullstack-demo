//! Build-time configuration for release clients.

use reqwest::Url;

use crate::{AuthenticatedTransport, FieldlogError, parse_backend_url};

/// Backend and identity-provider URLs embedded in a release core.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReleaseConfiguration {
    /// HTTPS backend root, including any deployment prefix.
    pub api_base_url: String,
    /// Exact HTTPS OpenID Connect issuer URL.
    pub oidc_issuer: String,
}

/// Return the configured release URLs.
///
/// The URLs are supplied when compiling the core, not at runtime.
///
/// # Errors
/// Returns [`FieldlogError::InvalidInput`] if either URL is missing or invalid.
#[uniffi::export]
pub fn release_configuration() -> Result<ReleaseConfiguration, FieldlogError> {
    parse_release_configuration(
        option_env!("FIELDLOG_RELEASE_API_URL"),
        option_env!("FIELDLOG_RELEASE_OIDC_ISSUER"),
    )
}

fn parse_release_configuration(
    api_base_url: Option<&str>,
    oidc_issuer: Option<&str>,
) -> Result<ReleaseConfiguration, FieldlogError> {
    let api = api_base_url.ok_or_else(|| FieldlogError::InvalidInput {
        detail: "FIELDLOG_RELEASE_API_URL is required at build time".into(),
    })?;
    let issuer = oidc_issuer.ok_or_else(|| FieldlogError::InvalidInput {
        detail: "FIELDLOG_RELEASE_OIDC_ISSUER is required at build time".into(),
    })?;
    let api_url = parse_backend_url(api)?;
    let issuer_url = Url::parse(issuer).map_err(|_| FieldlogError::InvalidInput {
        detail: "release identity issuer must be an HTTPS URL".into(),
    })?;
    if !AuthenticatedTransport::Https.allows(&api_url)
        || !AuthenticatedTransport::Https.allows(&issuer_url)
        || issuer_url.query().is_some()
    {
        return Err(FieldlogError::InvalidInput {
            detail: "release backend and identity issuer must be HTTPS URLs without credentials, queries, or fragments"
                .into(),
        });
    }
    Ok(ReleaseConfiguration {
        api_base_url: api_url.to_string(),
        oidc_issuer: issuer.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_configuration_preserves_exact_root_issuer() {
        for issuer in ["https://identity.example", "https://identity.example/"] {
            let config = parse_release_configuration(Some("https://api.example"), Some(issuer)).unwrap();
            assert_eq!(config.oidc_issuer, issuer);
        }
    }

    #[test]
    fn release_configuration_requires_valid_https_urls() {
        for (api, issuer) in [
            (None, Some("https://identity.example/realm")),
            (Some("https://api.example"), None),
            (Some("https://api.example"), Some("not a url")),
            (Some("http://api.example"), Some("https://identity.example/realm")),
            (Some("https://api.example"), Some("http://identity.example/realm")),
            (Some("https://user@api.example"), Some("https://identity.example/realm")),
            (
                Some("https://api.example?query=1"),
                Some("https://identity.example/realm"),
            ),
            (
                Some("https://api.example"),
                Some("https://identity.example/realm?query=1"),
            ),
            (
                Some("https://api.example"),
                Some("https://identity.example/realm#fragment"),
            ),
        ] {
            assert!(matches!(
                parse_release_configuration(api, issuer),
                Err(FieldlogError::InvalidInput { .. })
            ));
        }
        assert_eq!(
            parse_release_configuration(Some("https://api.example/v1"), Some("https://identity.example/realm"))
                .unwrap(),
            ReleaseConfiguration {
                api_base_url: "https://api.example/v1/".into(),
                oidc_issuer: "https://identity.example/realm".into(),
            }
        );
    }
}
