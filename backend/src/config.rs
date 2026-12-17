//! Runtime configuration from environment variables.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use axum::http::HeaderValue;
use fieldlog_service_runtime::ServiceEnvironment;
use reqwest::Url;

mod auth;
mod photos;

pub use auth::{AuthConfig, OidcConfig, WebConfig};
use auth::{read_auth, read_web};
use photos::read_photo_store;
pub use photos::{PhotoStoreConfig, S3PhotoStoreConfig};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_DATABASE_MAX_CONNECTIONS: u32 = 10;
const DEFAULT_ADMIN_PORT: u16 = 9090;

/// Backend configuration.
#[derive(Clone)]
pub struct Config {
    /// Address of the public API listener.
    pub address: SocketAddr,
    /// Address of the private listener for Prometheus metrics. Never expose it publicly.
    pub admin_address: SocketAddr,
    /// Postgres connection string.
    pub database_url: String,
    /// Maximum number of pooled Postgres connections.
    pub database_max_connections: u32,
    /// Deployment environment.
    pub environment: ServiceEnvironment,
    /// Router deadlines, documentation, and CORS settings.
    pub router: RouterConfig,
    /// How requests are authenticated.
    pub auth: AuthConfig,
    /// Optional confidential client for the authenticated notebook.
    pub web: Option<WebConfig>,
    /// Object storage backend for validated entry JPEG photos.
    pub photos: PhotoStoreConfig,
}

/// Settings that shape the public HTTP router.
#[derive(Debug, Clone)]
pub struct RouterConfig {
    /// Maximum time allowed for request processing, excluding authentication and the entry write body transfer.
    pub request_timeout: Duration,
    /// Deadlines for receiving an entry write body.
    pub upload_timeouts: UploadTimeouts,
    /// Serve the `OpenAPI` specification and documentation UIs. The local notebook also requires anonymous access.
    pub docs_enabled: bool,
    /// Emit `Strict-Transport-Security` on responses when serving behind HTTPS termination in production.
    pub hsts_enabled: bool,
    /// Browser origins allowed to call the API cross-origin. Empty disables CORS.
    pub cors_allowed_origins: Vec<HeaderValue>,
}

/// Deadlines for receiving a multipart entry write, before the processing deadline starts.
#[derive(Debug, Clone, Copy)]
pub struct UploadTimeouts {
    /// Maximum time to receive the entire body.
    pub total: Duration,
    /// Maximum time to wait for the next nonempty body chunk.
    pub idle: Duration,
}

/// Configuration errors. Invalid values fail startup instead of silently using defaults.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// A required variable is not set.
    #[error("{0} must be set")]
    Missing(&'static str),
    /// A variable has an invalid value.
    #[error("invalid {name}: expected {expected}")]
    Invalid {
        /// Variable name.
        name: &'static str,
        /// Rejected value.
        value: String,
        /// Description of the accepted values.
        expected: &'static str,
    },
    /// `AUTH_DEV_ANONYMOUS` was enabled outside development.
    #[error("AUTH_DEV_ANONYMOUS=true is only allowed with API_ENV=development")]
    DevAnonymousOutsideDevelopment,
    /// No authentication method is configured.
    #[error("set OIDC_ISSUER and OIDC_AUDIENCE, or AUTH_DEV_ANONYMOUS=true in development")]
    NoAuthentication,
    /// Browser sessions may not share a deployment with anonymous API access.
    #[error("authenticated web browsing requires OIDC without AUTH_DEV_ANONYMOUS")]
    WebRequiresOidc,
}

impl Config {
    /// Read the configuration from the environment.
    ///
    /// See the backend README for every variable and its default.
    ///
    /// # Errors
    /// Returns a [`ConfigError`] if a value is missing or invalid,
    /// or if the authentication settings are unsafe for the environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|name| env::var_os(name))
    }

    pub(crate) fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, ConfigError> {
        let read = |name: &'static str| read_var(&lookup, name);
        let database_url = read("DATABASE_URL")?.ok_or(ConfigError::Missing("DATABASE_URL"))?;
        let host = read("HOST")?.map_or(Ok(IpAddr::V4(Ipv4Addr::LOCALHOST)), |value| {
            value.parse().map_err(|_| invalid("HOST", value, "an IP address"))
        })?;
        let port = read("PORT")?.map_or(Ok(8080), |value| {
            value.parse().map_err(|_| invalid("PORT", value, "a port number"))
        })?;
        let admin_address = read("ADMIN_ADDRESS")?.map_or(
            Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_ADMIN_PORT)),
            |value| {
                value
                    .parse()
                    .map_err(|_| invalid("ADMIN_ADDRESS", value, "an IP address and port"))
            },
        )?;
        let database_max_connections =
            read("DATABASE_MAX_CONNECTIONS")?.map_or(Ok(DEFAULT_DATABASE_MAX_CONNECTIONS), |value| {
                value
                    .parse::<NonZeroU32>()
                    .map(NonZeroU32::get)
                    .map_err(|_| invalid("DATABASE_MAX_CONNECTIONS", value, "a positive integer"))
            })?;
        let environment = read("API_ENV")?.map_or(Ok(ServiceEnvironment::Development), parse_environment)?;
        if environment == ServiceEnvironment::Production {
            validate_private_listener(admin_address)?;
        }
        validate_telemetry(&lookup, environment)?;
        let upload_defaults = UploadTimeouts::default();
        let router = RouterConfig {
            request_timeout: read_timeout(&lookup, "REQUEST_TIMEOUT_SECONDS", DEFAULT_REQUEST_TIMEOUT)?,
            upload_timeouts: UploadTimeouts {
                total: read_timeout(&lookup, "UPLOAD_TIMEOUT_SECONDS", upload_defaults.total)?,
                idle: read_timeout(&lookup, "UPLOAD_IDLE_TIMEOUT_SECONDS", upload_defaults.idle)?,
            },
            docs_enabled: environment == ServiceEnvironment::Development,
            hsts_enabled: environment == ServiceEnvironment::Production,
            cors_allowed_origins: read("CORS_ALLOWED_ORIGINS")?
                .map_or(Ok(Vec::new()), |value| parse_origins(&value))?,
        };
        let auth = read_auth(&lookup, environment)?;
        #[cfg(feature = "local-dev")]
        if auth.dev_anonymous
            && !host.is_loopback()
            && read("FIELDLOG_LOOPBACK_PUBLICATION")?.as_deref() != Some("true")
        {
            return Err(invalid(
                "HOST",
                host.to_string(),
                "a loopback address for anonymous development",
            ));
        }
        let web = read_web(&lookup, &auth, environment)?;
        let photos = read_photo_store(&lookup, environment)?;
        Ok(Self {
            address: SocketAddr::new(host, port),
            admin_address,
            database_url,
            database_max_connections,
            environment,
            router,
            auth,
            web,
            photos,
        })
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Config")
            .field("environment", &self.environment)
            .finish_non_exhaustive()
    }
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            upload_timeouts: UploadTimeouts::default(),
            docs_enabled: false,
            hsts_enabled: false,
            cors_allowed_origins: Vec::new(),
        }
    }
}

impl Default for UploadTimeouts {
    fn default() -> Self {
        Self {
            total: Duration::from_secs(120),
            idle: Duration::from_secs(15),
        }
    }
}

/// A provider or collector URL must not carry externally supplied secrets in its authority or suffix.
pub(crate) fn clean_endpoint(url: &Url) -> bool {
    url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

fn read_var(lookup: &impl Fn(&str) -> Option<OsString>, name: &'static str) -> Result<Option<String>, ConfigError> {
    lookup(name)
        .map(|value| {
            value
                .into_string()
                .map_err(|_| invalid(name, "[redacted]".into(), "valid UTF-8"))
        })
        .transpose()
}

fn read_timeout(
    lookup: &impl Fn(&str) -> Option<OsString>,
    name: &'static str,
    default: Duration,
) -> Result<Duration, ConfigError> {
    read_var(lookup, name)?.map_or(Ok(default), |value| parse_timeout(name, value))
}

fn parse_timeout(name: &'static str, value: String) -> Result<Duration, ConfigError> {
    value
        .parse::<NonZeroU64>()
        .map(|seconds| Duration::from_secs(seconds.get()))
        .map_err(|_| invalid(name, value, "a positive integer"))
}

fn parse_environment(value: String) -> Result<ServiceEnvironment, ConfigError> {
    ServiceEnvironment::parse(&value).map_err(|_| invalid("API_ENV", value, "development or production"))
}

fn parse_origins(value: &str) -> Result<Vec<HeaderValue>, ConfigError> {
    value
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .map(|origin| {
            let expected = "comma-separated origins such as https://app.example.com";
            let url = Url::parse(origin).map_err(|_| invalid("CORS_ALLOWED_ORIGINS", origin.to_owned(), expected))?;
            let serialized = url.origin().ascii_serialization();
            if !matches!(url.scheme(), "http" | "https") || serialized != origin {
                return Err(invalid("CORS_ALLOWED_ORIGINS", origin.to_owned(), expected));
            }
            HeaderValue::from_str(origin).map_err(|_| invalid("CORS_ALLOWED_ORIGINS", origin.to_owned(), expected))
        })
        .collect()
}

fn provider_url(name: &'static str, value: &str, environment: ServiceEnvironment) -> Result<Url, ConfigError> {
    #[cfg(feature = "local-dev")]
    let allow_http = environment == ServiceEnvironment::Development;
    #[cfg(not(feature = "local-dev"))]
    let allow_http = {
        let _ = environment;
        false
    };
    Url::parse(value)
        .ok()
        .filter(|url| (url.scheme() == "https" || allow_http && url.scheme() == "http") && clean_endpoint(url))
        .ok_or_else(|| {
            invalid(
                name,
                "[redacted]".into(),
                "a provider endpoint without credentials, query or fragment; HTTPS is required outside development",
            )
        })
}

fn validate_private_listener(address: SocketAddr) -> Result<(), ConfigError> {
    let ip = address.ip().to_canonical();
    if ip.is_loopback()
        || match ip {
            IpAddr::V4(v4) => v4.is_private(),
            IpAddr::V6(v6) => v6.is_unique_local(),
        }
    {
        Ok(())
    } else {
        Err(invalid(
            "ADMIN_ADDRESS",
            address.to_string(),
            "a loopback or private interface in production",
        ))
    }
}

fn validate_telemetry(
    lookup: &impl Fn(&str) -> Option<OsString>,
    environment: ServiceEnvironment,
) -> Result<(), ConfigError> {
    let has_headers = ["OTEL_EXPORTER_OTLP_HEADERS", "OTEL_EXPORTER_OTLP_METRICS_HEADERS"]
        .into_iter()
        .any(|name| lookup(name).is_some_and(|value| !value.is_empty()));
    let policy = if has_headers {
        ServiceEnvironment::Production
    } else {
        environment
    };
    for name in ["OTEL_EXPORTER_OTLP_METRICS_ENDPOINT", "OTEL_EXPORTER_OTLP_ENDPOINT"] {
        if let Some(value) = read_var(lookup, name)?.filter(|value| !value.trim().is_empty()) {
            provider_url(name, value.trim(), policy)?;
        }
    }
    Ok(())
}

const fn invalid(name: &'static str, value: String, expected: &'static str) -> ConfigError {
    ConfigError::Invalid { name, value, expected }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt as _;
    use std::time::Duration;

    use super::{Config, ConfigError, parse_timeout};
    #[cfg(feature = "local-dev")]
    use super::{PhotoStoreConfig, ServiceEnvironment};

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<String, OsString> = std::iter::once(&("DATABASE_URL", "postgres://localhost/fieldlog"))
            .chain(vars)
            .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
            .collect();
        Config::from_lookup(|name| vars.get(name).cloned())
    }

    /// Complete bearer-token and S3 photo settings whose secret key is read from `secret`.
    fn s3_settings(secret: &std::path::Path) -> Vec<(&'static str, &str)> {
        vec![
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
            ("PHOTOS_S3_ENDPOINT", "https://object.example.test"),
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "eu-north-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
            ("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", secret.to_str().unwrap()),
        ]
    }

    /// [`s3_settings`] plus a complete browser client.
    fn web_settings(secret: &std::path::Path) -> Vec<(&'static str, &str)> {
        let mut vars = s3_settings(secret);
        vars.extend([
            ("WEB_ORIGIN", "https://app.example.test"),
            ("WEB_OIDC_CLIENT_ID", "fieldlog-web"),
            ("WEB_OIDC_CLIENT_SECRET", "fixture"),
        ]);
        vars
    }

    #[test]
    fn root_browser_issuer_is_exact_and_profile_must_stay_on_origin() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let mut vars = vec![
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
            ("OIDC_ALLOWED_CLIENTS", "fieldlog-ios, fieldlog-android"),
            ("WEB_ORIGIN", "https://app.example.test"),
            ("WEB_OIDC_CLIENT_ID", "fieldlog-web"),
            ("WEB_OIDC_CLIENT_SECRET", "fixture"),
            ("WEB_OIDC_PROFILE_URL", "https://id.example.test/account"),
            ("PHOTOS_S3_ENDPOINT", "https://object.example.test"),
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "eu-north-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
            ("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", s3_secret.to_str().unwrap()),
        ];
        let web = config(&vars).unwrap().web.unwrap();
        assert_eq!(web.issuer.as_str(), "https://id.example.test");
        assert_eq!(web.profile.as_ref().map(url::Url::path), Some("/account"));
        vars.push(("WEB_OIDC_PROFILE_URL", "https://other.example.test/profile"));
        assert!(matches!(
            config(&vars),
            Err(ConfigError::Invalid {
                name: "WEB_OIDC_PROFILE_URL",
                ..
            })
        ));
    }

    #[cfg(feature = "local-dev")]
    #[test]
    fn docs_are_enabled_in_development_only() {
        let development = config(&[("AUTH_DEV_ANONYMOUS", "true")]).unwrap();
        assert_eq!(development.environment, ServiceEnvironment::Development);
        assert!(development.router.docs_enabled);
        assert!(matches!(
            config(&[
                ("API_ENV", "production"),
                ("OIDC_ISSUER", "https://id.example.com"),
                ("OIDC_AUDIENCE", "fieldlog-api"),
            ]),
            Err(ConfigError::Missing("PHOTOS_S3_ENDPOINT"))
        ));
        assert!(matches!(
            config(&[("API_ENV", "prod")]),
            Err(ConfigError::Invalid { name: "API_ENV", .. })
        ));
    }

    #[test]
    fn production_requires_secure_authentication_and_private_operations() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-s3-secret\n").unwrap();
        let settings = [
            ("API_ENV", "production"),
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
            ("OIDC_ALLOWED_CLIENTS", "fieldlog-ios,fieldlog-android"),
            ("PHOTOS_S3_ENDPOINT", "https://object.example.test"),
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "eu-north-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
            ("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", s3_secret.to_str().unwrap()),
        ];
        let configured = config(&settings).unwrap();
        assert!(!configured.router.docs_enabled);
        assert!(!format!("{configured:?}").contains("fixture-s3-secret"));
        for (name, value) in [
            ("AUTH_DEV_ANONYMOUS", "true"),
            ("OIDC_ISSUER", "http://id.test"),
            ("OIDC_ALLOWED_CLIENTS", "fieldlog-ios,fieldlog-ios"),
            ("OIDC_ALLOWED_CLIENTS", " , "),
            ("OIDC_JWKS_URL", "http://id.test/keys"),
            ("OIDC_JWKS_URL", "https://name:pass@id.test/keys"),
            ("ADMIN_ADDRESS", "0.0.0.0:9090"),
            ("ADMIN_ADDRESS", "[::]:9090"),
            ("ADMIN_ADDRESS", "8.8.8.8:9090"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector.test:4317"),
            ("WEB_OIDC_DEVELOPMENT_CA", "development-ca"),
        ] {
            let mut vars = settings.to_vec();
            vars.push((name, value));
            assert!(config(&vars).is_err(), "{name}={value}");
        }
        let credentialed = [
            ("AUTH_DEV_ANONYMOUS", "true"),
            ("OTEL_EXPORTER_OTLP_METRICS_HEADERS", "fixture"),
            ("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT", "http://localhost:4317"),
        ];
        assert!(config(&credentialed).is_err());
    }

    #[test]
    fn anonymous_access_is_refused_outside_development() {
        assert!(matches!(
            config(&[("API_ENV", "production"), ("AUTH_DEV_ANONYMOUS", "true")]),
            Err(ConfigError::DevAnonymousOutsideDevelopment)
        ));
        assert!(matches!(config(&[]), Err(ConfigError::NoAuthentication)));
        assert!(matches!(
            config(&[("OIDC_ISSUER", "https://id.example.com")]),
            Err(ConfigError::Missing("OIDC_AUDIENCE"))
        ));
        assert!(matches!(
            config(&[("OIDC_ISSUER", "id.example.com"), ("OIDC_AUDIENCE", "api")]),
            Err(ConfigError::Invalid {
                name: "OIDC_ISSUER",
                ..
            })
        ));
    }

    #[cfg(feature = "local-dev")]
    #[test]
    fn native_anonymous_listener_requires_loopback() {
        for host in ["0.0.0.0", "192.0.2.10", "::"] {
            assert!(matches!(
                config(&[("HOST", host), ("AUTH_DEV_ANONYMOUS", "true")]),
                Err(ConfigError::Invalid { name: "HOST", .. })
            ));
        }
        for host in ["127.0.0.1", "::1"] {
            assert!(config(&[("HOST", host), ("AUTH_DEV_ANONYMOUS", "true")]).is_ok());
        }
        assert!(
            config(&[
                ("HOST", "0.0.0.0"),
                ("AUTH_DEV_ANONYMOUS", "true"),
                ("FIELDLOG_LOOPBACK_PUBLICATION", "true")
            ])
            .is_ok()
        );
    }

    #[test]
    fn invalid_values_name_the_rejected_variable() {
        let cases = [
            ("HOST", "localhost"),
            ("PORT", "70000"),
            ("PORT", "http"),
            ("ADMIN_ADDRESS", "127.0.0.1"),
            ("DATABASE_MAX_CONNECTIONS", "0"),
            ("DATABASE_MAX_CONNECTIONS", "ten"),
            ("AUTH_DEV_ANONYMOUS", "yes"),
        ];
        for (variable, value) in cases {
            let result = config(&[(variable, value)]);
            assert!(
                matches!(&result, Err(ConfigError::Invalid { name, value: rejected, .. })
                    if *name == variable && rejected == value),
                "{variable}={value}: {result:?}"
            );
        }
    }

    #[test]
    fn oidc_requires_issuer_and_non_empty_audience() {
        assert!(matches!(
            config(&[("OIDC_AUDIENCE", "fieldlog-api")]),
            Err(ConfigError::Missing("OIDC_ISSUER"))
        ));
        assert!(matches!(
            config(&[("OIDC_ISSUER", "https://id.example.com"), ("OIDC_AUDIENCE", "")]),
            Err(ConfigError::Invalid {
                name: "OIDC_AUDIENCE",
                ..
            })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_values_are_rejected() {
        let result = Config::from_lookup(|name| match name {
            "DATABASE_URL" => Some(OsString::from_vec(vec![0x66, 0xff])),
            _ => None,
        });
        assert!(matches!(
            result,
            Err(ConfigError::Invalid {
                name: "DATABASE_URL",
                expected: "valid UTF-8",
                ..
            })
        ));
    }

    #[test]
    fn cors_origins_must_be_exact_origins() {
        let parsed = super::parse_origins("https://app.example.com, http://localhost:3000").unwrap();
        assert_eq!(parsed.len(), 2);
        for origin in ["https://app.example.com/", "app.example.com", "*", "ftp://example.com"] {
            assert!(
                matches!(
                    super::parse_origins(origin),
                    Err(ConfigError::Invalid {
                        name: "CORS_ALLOWED_ORIGINS",
                        ..
                    })
                ),
                "{origin}"
            );
        }
    }

    #[test]
    fn timeouts_require_positive_whole_seconds() {
        assert_eq!(parse_timeout("T", "3".into()).unwrap(), Duration::from_secs(3));
        for invalid in ["", "0", "-1", "1.5"] {
            assert!(matches!(
                parse_timeout("T", invalid.into()),
                Err(ConfigError::Invalid { name: "T", .. })
            ));
        }
    }

    #[test]
    fn photo_store_requires_object_storage_in_production_and_rejects_multiple_backends() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "super-secret-key\n").unwrap();
        let base_prod = [
            ("API_ENV", "production"),
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
        ];
        assert!(matches!(
            config(&base_prod),
            Err(ConfigError::Missing("PHOTOS_S3_ENDPOINT"))
        ));
        let mut with_local = base_prod.to_vec();
        with_local.push(("PHOTOS_LOCAL_DIR", "/tmp/photos"));
        assert!(config(&with_local).is_err());

        let mut with_s3 = base_prod.to_vec();
        with_s3.extend([
            ("PHOTOS_S3_ENDPOINT", "https://object.example.test"),
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "europe-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
            ("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", s3_secret.to_str().unwrap()),
        ]);
        let s3_cfg = config(&with_s3).unwrap();
        assert!(!format!("{:?}", s3_cfg.photos).contains("super-secret-key"));

        with_s3.push(("PHOTOS_LOCAL_DIR", "/tmp/photos"));
        assert!(config(&with_s3).is_err());
    }

    #[test]
    fn a_secret_file_that_is_set_but_unusable_is_invalid_and_not_reported_as_unset() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.secret");
        std::fs::write(&empty, " \n").unwrap();
        let absent = dir.path().join("absent.secret");
        let base = [
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
            ("PHOTOS_S3_ENDPOINT", "https://object.example.test"),
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "eu-north-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
        ];
        assert!(matches!(
            config(&base),
            Err(ConfigError::Missing("PHOTOS_S3_SECRET_ACCESS_KEY_FILE"))
        ));
        for path in [&empty, &absent] {
            let mut vars = base.to_vec();
            vars.push(("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", path.to_str().unwrap()));
            let error = config(&vars).unwrap_err();
            assert!(
                matches!(
                    error,
                    ConfigError::Invalid {
                        name: "PHOTOS_S3_SECRET_ACCESS_KEY_FILE",
                        ..
                    }
                ),
                "{error}"
            );
        }
    }

    #[test]
    fn production_enables_hsts_and_debug_output_names_only_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let mut vars = s3_settings(&s3_secret);
        assert!(!config(&vars).unwrap().router.hsts_enabled);
        vars.push(("API_ENV", "production"));
        let production = config(&vars).unwrap();
        assert!(production.router.hsts_enabled);
        assert_eq!(format!("{production:?}"), "Config { environment: Production, .. }");
    }

    #[test]
    fn configured_timeouts_replace_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let mut vars = web_settings(&s3_secret);
        vars.extend([
            ("REQUEST_TIMEOUT_SECONDS", "7"),
            ("UPLOAD_TIMEOUT_SECONDS", "8"),
            ("UPLOAD_IDLE_TIMEOUT_SECONDS", "9"),
            ("WEB_OIDC_TIMEOUT_SECONDS", "11"),
        ]);
        let configured = config(&vars).unwrap();
        assert_eq!(configured.router.request_timeout, Duration::from_secs(7));
        assert_eq!(configured.router.upload_timeouts.total, Duration::from_secs(8));
        assert_eq!(configured.router.upload_timeouts.idle, Duration::from_secs(9));
        assert_eq!(configured.web.unwrap().timeout, Duration::from_secs(11));
    }

    #[test]
    fn provider_endpoints_reject_credentials_query_fragment_and_other_schemes() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let base = s3_settings(&s3_secret);
        assert!(config(&base).is_ok());
        for endpoint in [
            "https://user@object.example.test",
            "https://:pass@object.example.test",
            "https://object.example.test/?region=1",
            "https://object.example.test/#fragment",
            "ftp://object.example.test",
            "unix:/run/object.sock",
        ] {
            let mut vars = base.clone();
            vars.push(("PHOTOS_S3_ENDPOINT", endpoint));
            assert!(
                matches!(
                    config(&vars),
                    Err(ConfigError::Invalid {
                        name: "PHOTOS_S3_ENDPOINT",
                        ..
                    })
                ),
                "{endpoint}"
            );
        }
    }

    #[cfg(feature = "local-dev")]
    #[test]
    fn plain_http_providers_are_accepted_in_development_only() {
        let dev = config(&[
            ("OIDC_ISSUER", "http://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
        ]);
        assert!(dev.is_ok(), "{dev:?}");
        let production = config(&[
            ("API_ENV", "production"),
            ("OIDC_ISSUER", "http://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
        ]);
        assert!(
            matches!(
                production,
                Err(ConfigError::Invalid {
                    name: "OIDC_ISSUER",
                    ..
                })
            ),
            "{production:?}"
        );
    }

    #[test]
    fn web_origin_must_be_a_bare_https_origin() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let base = web_settings(&s3_secret);
        assert!(config(&base).is_ok());
        for origin in [
            "http://app.example.test",
            "https://user@app.example.test",
            "https://:pass@app.example.test",
            "https://app.example.test/#top",
            "https://app.example.test/?lang=fi",
            "https://app.example.test/notes",
        ] {
            let mut vars = base.clone();
            vars.push(("WEB_ORIGIN", origin));
            assert!(
                matches!(config(&vars), Err(ConfigError::Invalid { name: "WEB_ORIGIN", .. })),
                "{origin}"
            );
        }
        for profile in [
            "https://user@id.example.test/account",
            "https://id.example.test/account?tab=1",
            "https://id.example.test/account#tab",
        ] {
            let mut vars = base.clone();
            vars.push(("WEB_OIDC_PROFILE_URL", profile));
            assert!(
                matches!(
                    config(&vars),
                    Err(ConfigError::Invalid {
                        name: "WEB_OIDC_PROFILE_URL",
                        ..
                    })
                ),
                "{profile}"
            );
        }
    }

    #[test]
    fn any_single_web_setting_turns_the_browser_client_on() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let base = s3_settings(&s3_secret);
        assert!(config(&base).unwrap().web.is_none());
        for (name, value, missing) in [
            ("WEB_ORIGIN", "https://app.example.test", "WEB_OIDC_CLIENT_ID"),
            ("WEB_OIDC_CLIENT_ID", "fieldlog-web", "WEB_ORIGIN"),
            ("WEB_OIDC_CLIENT_SECRET", "fixture", "WEB_ORIGIN"),
        ] {
            let mut vars = base.clone();
            vars.push((name, value));
            let result = config(&vars);
            assert!(
                matches!(&result, Err(ConfigError::Missing(variable)) if *variable == missing),
                "{name}: {result:?}"
            );
        }
        // Development builds accept a development CA only in development, and other builds never do.
        let mut development = base.clone();
        development.push(("WEB_OIDC_DEVELOPMENT_CA", "/tmp/dev-ca.pem"));
        let mut production = development.clone();
        production.push(("API_ENV", "production"));
        let refused = |result: &Result<Config, ConfigError>| {
            matches!(
                result,
                Err(ConfigError::Invalid {
                    name: "WEB_OIDC_DEVELOPMENT_CA",
                    ..
                })
            )
        };
        assert_eq!(refused(&config(&development)), !cfg!(feature = "local-dev"));
        assert!(refused(&config(&production)));
    }

    #[test]
    fn web_debug_output_omits_the_client_secret() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let mut vars = web_settings(&s3_secret);
        vars.push(("WEB_OIDC_CLIENT_SECRET", "web-client-secret"));
        let debug = format!("{:?}", config(&vars).unwrap().web.unwrap());
        assert!(debug.starts_with("WebConfig { origin: "), "{debug}");
        assert!(debug.contains("client_id: \"fieldlog-web\""), "{debug}");
        assert!(!debug.contains("web-client-secret"), "{debug}");
    }

    #[cfg(feature = "local-dev")]
    #[test]
    fn a_development_ca_needs_development_https_discovery_and_no_key_override() {
        let dir = tempfile::tempdir().unwrap();
        let ca = dir.path().join("ca.pem");
        let key = rcgen::KeyPair::generate().unwrap();
        let certificate = rcgen::CertificateParams::new(Vec::<String>::new())
            .unwrap()
            .self_signed(&key)
            .unwrap();
        std::fs::write(&ca, certificate.pem()).unwrap();
        let ca = ca.to_str().unwrap();
        let base = [
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
            ("OIDC_DEVELOPMENT_CA", ca),
        ];
        let accepted = config(&base);
        assert!(
            accepted.is_ok_and(|accepted| accepted.auth.oidc.unwrap().development_ca.is_some()),
            "development HTTPS discovery"
        );
        for (name, value) in [
            ("OIDC_ISSUER", "http://id.example.test"),
            ("OIDC_JWKS_URL", "https://id.example.test/keys"),
            ("API_ENV", "production"),
        ] {
            let mut vars = base.to_vec();
            vars.push((name, value));
            assert!(
                matches!(
                    config(&vars),
                    Err(ConfigError::Invalid {
                        name: "OIDC_DEVELOPMENT_CA",
                        ..
                    })
                ),
                "{name}={value}"
            );
        }
    }

    #[test]
    fn any_single_s3_setting_selects_object_storage() {
        let base = [
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
        ];
        for (name, value) in [
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "eu-north-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
            ("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", "/run/secrets/s3"),
        ] {
            let mut vars = base.to_vec();
            vars.push((name, value));
            let result = config(&vars);
            assert!(
                matches!(result, Err(ConfigError::Missing("PHOTOS_S3_ENDPOINT"))),
                "{name}: {result:?}"
            );
        }
    }

    #[cfg(feature = "local-dev")]
    #[test]
    fn development_photos_use_the_configured_or_temporary_directory() {
        let base = [
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
        ];
        let PhotoStoreConfig::LocalDir(default) = config(&base).unwrap().photos else {
            panic!("expected a local photo directory");
        };
        assert_eq!(default, std::env::temp_dir().join("fieldlog-dev-photos"));
        let mut vars = base.to_vec();
        vars.push(("PHOTOS_LOCAL_DIR", "/srv/photos"));
        let PhotoStoreConfig::LocalDir(configured) = config(&vars).unwrap().photos else {
            panic!("expected a local photo directory");
        };
        assert_eq!(configured, std::path::Path::new("/srv/photos"));
    }

    #[cfg(feature = "local-dev")]
    #[test]
    fn any_single_s3_setting_conflicts_with_a_local_photo_directory() {
        for name in [
            "PHOTOS_S3_ENDPOINT",
            "PHOTOS_S3_BUCKET",
            "PHOTOS_S3_REGION",
            "PHOTOS_S3_ACCESS_KEY_ID",
            "PHOTOS_S3_SECRET_ACCESS_KEY_FILE",
        ] {
            let vars = [
                ("OIDC_ISSUER", "https://id.example.test"),
                ("OIDC_AUDIENCE", "fieldlog-api"),
                ("PHOTOS_LOCAL_DIR", "/srv/photos"),
                (name, "set"),
            ];
            let result = config(&vars);
            assert!(
                matches!(
                    result,
                    Err(ConfigError::Invalid { name: "PHOTOS_LOCAL_DIR", expected, .. })
                        if expected == "at most one photo storage backend (S3 or local directory)"
                ),
                "{name}: {result:?}"
            );
        }
    }

    #[test]
    fn bucket_names_follow_the_object_storage_rules() {
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let longest = "a".repeat(63);
        let too_long = "a".repeat(64);
        for (bucket, valid) in [
            ("ab", false),
            ("abc", true),
            (longest.as_str(), true),
            (too_long.as_str(), false),
            ("field.log_photos-1", true),
            ("Fieldlog", false),
            ("field log", false),
            (".fieldlog", false),
            ("fieldlog.", false),
            ("field..log", false),
        ] {
            let mut vars = s3_settings(&s3_secret);
            vars.push(("PHOTOS_S3_BUCKET", bucket));
            let result = config(&vars);
            if valid {
                assert!(result.is_ok(), "{bucket}: {result:?}");
            } else {
                assert!(
                    matches!(
                        result,
                        Err(ConfigError::Invalid {
                            name: "PHOTOS_S3_BUCKET",
                            ..
                        })
                    ),
                    "{bucket}: {result:?}"
                );
            }
        }
    }

    #[cfg(not(feature = "local-dev"))]
    #[test]
    fn production_build_rejects_local_dev_settings_even_when_api_env_is_development() {
        assert!(matches!(
            config(&[("AUTH_DEV_ANONYMOUS", "true")]),
            Err(ConfigError::DevAnonymousOutsideDevelopment)
        ));
        let dir = tempfile::tempdir().unwrap();
        let s3_secret = dir.path().join("s3.secret");
        std::fs::write(&s3_secret, "fixture-secret\n").unwrap();
        let base = [
            ("OIDC_ISSUER", "https://id.example.test"),
            ("OIDC_AUDIENCE", "fieldlog-api"),
            ("PHOTOS_S3_ENDPOINT", "https://object.example.test"),
            ("PHOTOS_S3_BUCKET", "fieldlog-photos"),
            ("PHOTOS_S3_REGION", "eu-north-1"),
            ("PHOTOS_S3_ACCESS_KEY_ID", "access-id"),
            ("PHOTOS_S3_SECRET_ACCESS_KEY_FILE", s3_secret.to_str().unwrap()),
        ];
        assert!(config(&base).is_ok());

        for (name, value) in [
            ("OIDC_ISSUER", "http://id.example.test"),
            ("OIDC_DEVELOPMENT_CA", "/tmp/dev-ca.pem"),
            ("WEB_OIDC_DEVELOPMENT_CA", "/tmp/dev-ca.pem"),
            ("PHOTOS_LOCAL_DIR", "/tmp/photos"),
        ] {
            let mut vars = base.to_vec();
            vars.push((name, value));
            assert!(config(&vars).is_err(), "{name}={value}");
        }
    }
}
