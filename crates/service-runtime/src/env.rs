//! Shared environment, log-format, and socket-address configuration parsing.

use std::env;
use std::net::SocketAddr;

use thiserror::Error;

/// Reads one environment variable, as [`env::var`] does.
type Lookup<'a> = &'a dyn Fn(&'static str) -> Result<String, env::VarError>;

/// Deployment environment selected with `API_ENV`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ServiceEnvironment {
    /// Local or cloud development: documentation and dev diagnostics may be enabled.
    #[default]
    Development,
    /// Production: documentation and development shortcuts are disabled.
    Production,
}

/// Log output format selected with `LOG_FORMAT`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// Human-readable lines.
    #[default]
    Text,
    /// One JSON object per line for log collectors.
    Json,
}

/// Errors returned when parsing runtime environment variables.
#[derive(Debug, Error)]
pub enum RuntimeEnvError {
    /// An environment variable is not valid UTF-8.
    #[error("{0} must be valid UTF-8")]
    InvalidUnicode(&'static str),
    /// An environment variable contains an unsupported value.
    #[error("invalid {name}: expected {expected}")]
    InvalidValue {
        /// Environment variable name.
        name: &'static str,
        /// Rejected value.
        value: String,
        /// Human-readable description of accepted values.
        expected: &'static str,
    },
}

impl ServiceEnvironment {
    /// Parse `API_ENV` from the process environment, defaulting to [`Self::Development`] when unset or blank.
    ///
    /// # Errors
    /// Returns [`RuntimeEnvError`] if `API_ENV` is not valid UTF-8 or is neither `development` nor `production`.
    pub fn from_env() -> Result<Self, RuntimeEnvError> {
        Self::from_lookup(&env::var)
    }

    fn from_lookup(lookup: Lookup<'_>) -> Result<Self, RuntimeEnvError> {
        read_optional_var(lookup, "API_ENV")?.map_or(Ok(Self::Development), |raw| Self::parse(&raw))
    }

    /// Parse a single `API_ENV` value (`development` or `production`, case-insensitive).
    ///
    /// # Errors
    /// Returns [`RuntimeEnvError::InvalidValue`] if `value` is not recognized.
    pub fn parse(value: &str) -> Result<Self, RuntimeEnvError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "development" => Ok(Self::Development),
            "production" => Ok(Self::Production),
            _ => Err(RuntimeEnvError::InvalidValue {
                name: "API_ENV",
                value: value.to_owned(),
                expected: "development or production",
            }),
        }
    }

    /// Return `true` when running in [`Self::Development`].
    #[must_use]
    pub const fn is_development(self) -> bool {
        matches!(self, Self::Development)
    }

    /// Return `true` when running in [`Self::Production`].
    #[must_use]
    pub const fn is_production(self) -> bool {
        matches!(self, Self::Production)
    }
}

impl LogFormat {
    /// Parse `LOG_FORMAT` from the process environment, defaulting to [`Self::Text`] when unset or blank.
    ///
    /// # Errors
    /// Returns [`RuntimeEnvError`] if `LOG_FORMAT` is not valid UTF-8 or is neither `text` nor `json`.
    pub fn from_env() -> Result<Self, RuntimeEnvError> {
        Self::from_lookup(&env::var)
    }

    fn from_lookup(lookup: Lookup<'_>) -> Result<Self, RuntimeEnvError> {
        read_optional_var(lookup, "LOG_FORMAT")?.map_or(Ok(Self::Text), |raw| Self::parse(&raw))
    }

    /// Parse a single `LOG_FORMAT` value (`text` or `json`, case-insensitive).
    ///
    /// # Errors
    /// Returns [`RuntimeEnvError::InvalidValue`] if `value` is not recognized.
    pub fn parse(value: &str) -> Result<Self, RuntimeEnvError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "text" => Ok(Self::Text),
            "json" => Ok(Self::Json),
            _ => Err(RuntimeEnvError::InvalidValue {
                name: "LOG_FORMAT",
                value: value.to_owned(),
                expected: "text or json",
            }),
        }
    }
}

/// Parse an optional `SocketAddr` from environment variable `name`.
///
/// Returns `Ok(None)` when the variable is unset or empty/whitespace.
///
/// # Errors
/// Returns [`RuntimeEnvError`] if the variable is not valid UTF-8 or cannot be parsed as a [`SocketAddr`].
pub fn parse_optional_socket_addr(name: &'static str) -> Result<Option<SocketAddr>, RuntimeEnvError> {
    socket_addr_from_lookup(&env::var, name)
}

/// Parse an optional `SocketAddr` from `name` as `lookup` reads it, as [`parse_optional_socket_addr`] does.
fn socket_addr_from_lookup(lookup: Lookup<'_>, name: &'static str) -> Result<Option<SocketAddr>, RuntimeEnvError> {
    let Some(raw) = read_optional_var(lookup, name)? else {
        return Ok(None);
    };
    raw.parse::<SocketAddr>()
        .map(Some)
        .map_err(|_| RuntimeEnvError::InvalidValue {
            name,
            value: raw,
            expected: "a socket address such as 127.0.0.1:9090",
        })
}

fn read_optional_var(lookup: Lookup<'_>, name: &'static str) -> Result<Option<String>, RuntimeEnvError> {
    match lookup(name) {
        Ok(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(RuntimeEnvError::InvalidUnicode(name)),
    }
}

#[cfg(test)]
mod tests {
    use std::env::VarError;
    use std::ffi::OsString;

    use super::*;

    /// A lookup that finds only `value` under `name`.
    fn only(name: &'static str, value: &'static str) -> impl Fn(&'static str) -> Result<String, VarError> {
        move |asked| {
            if asked == name {
                Ok(value.to_owned())
            } else {
                Err(VarError::NotPresent)
            }
        }
    }

    fn not_unicode(_: &'static str) -> Result<String, VarError> {
        Err(VarError::NotUnicode(OsString::from("invalid")))
    }

    #[test]
    fn environment_settings_default_when_unset_or_blank() {
        for lookup in [only("OTHER", "production"), only("API_ENV", "  ")] {
            assert_eq!(
                ServiceEnvironment::from_lookup(&lookup).unwrap(),
                ServiceEnvironment::Development
            );
        }
        assert_eq!(
            ServiceEnvironment::from_lookup(&only("API_ENV", " production ")).unwrap(),
            ServiceEnvironment::Production
        );
        assert_eq!(
            LogFormat::from_lookup(&only("LOG_FORMAT", "")).unwrap(),
            LogFormat::Text
        );
        assert_eq!(
            LogFormat::from_lookup(&only("LOG_FORMAT", "json")).unwrap(),
            LogFormat::Json
        );
        assert!(matches!(
            LogFormat::from_lookup(&not_unicode),
            Err(RuntimeEnvError::InvalidUnicode("LOG_FORMAT"))
        ));
    }

    #[test]
    fn socket_addresses_are_optional_but_must_parse() {
        assert_eq!(
            socket_addr_from_lookup(&only("OTHER", "x"), "ADMIN_ADDR").unwrap(),
            None
        );
        assert_eq!(
            socket_addr_from_lookup(&only("ADMIN_ADDR", " 127.0.0.1:9090 "), "ADMIN_ADDR").unwrap(),
            Some(SocketAddr::from(([127, 0, 0, 1], 9090)))
        );
        assert!(matches!(
            socket_addr_from_lookup(&only("ADMIN_ADDR", "localhost"), "ADMIN_ADDR"),
            Err(RuntimeEnvError::InvalidValue { name: "ADMIN_ADDR", .. })
        ));
    }

    #[test]
    fn environments_know_which_they_are() {
        assert!(ServiceEnvironment::Development.is_development());
        assert!(!ServiceEnvironment::Development.is_production());
        assert!(ServiceEnvironment::Production.is_production());
        assert!(!ServiceEnvironment::Production.is_development());
    }

    #[test]
    fn parses_service_environment_values() {
        assert_eq!(
            ServiceEnvironment::parse("development").unwrap(),
            ServiceEnvironment::Development
        );
        assert_eq!(
            ServiceEnvironment::parse("PRODUCTION").unwrap(),
            ServiceEnvironment::Production
        );
        assert!(ServiceEnvironment::parse("prod").is_err());
    }

    #[test]
    fn parses_log_format_values() {
        assert_eq!(LogFormat::parse("text").unwrap(), LogFormat::Text);
        assert_eq!(LogFormat::parse("JSON").unwrap(), LogFormat::Json);
        assert!(LogFormat::parse("yaml").is_err());
    }
}
