//! Construct the application pool without allowing ambiguous or downgraded production transports.

use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use url::Url;

use super::ServerError;

const POOL_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(4);
const POOL_IDLE_TIMEOUT: Duration = Duration::from_mins(5);
const POOL_MAX_LIFETIME: Duration = Duration::from_mins(30);

/// Open a pool, requiring the restricted production login and authenticated TCP when production mode is selected.
pub(super) async fn connect(url: &str, maximum: u32, production: bool) -> Result<PgPool, ServerError> {
    // Both aws-lc-rs (sqlx/reqwest) and ring (opentelemetry-otlp) are present in the dependency graph;
    // install aws-lc-rs explicitly so sqlx's verify-ca rustls builder has a process-wide CryptoProvider.
    if tokio_rustls::rustls::crypto::CryptoProvider::get_default().is_none()
        && tokio_rustls::rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .is_err()
    {
        tracing::debug!("rustls CryptoProvider was already installed concurrently");
    }
    let options = if production {
        production_options(url)?
    } else {
        url.parse().map_err(ServerError::Database)?
    };
    let options = options.options([
        ("statement_timeout", "15000"),
        ("lock_timeout", "5000"),
        ("idle_in_transaction_session_timeout", "30000"),
    ]);
    PgPoolOptions::new()
        .max_connections(maximum)
        .acquire_timeout(POOL_ACQUIRE_TIMEOUT)
        .idle_timeout(POOL_IDLE_TIMEOUT)
        .max_lifetime(POOL_MAX_LIFETIME)
        .connect_with(options)
        .await
        .map_err(ServerError::Database)
}

fn production_options(value: &str) -> Result<PgConnectOptions, ServerError> {
    let url = Url::parse(value).map_err(|_| ServerError::ProductionDatabase)?;
    let Some(host) = url.host_str() else {
        return Err(ServerError::ProductionDatabase);
    };
    if !matches!(url.scheme(), "postgres" | "postgresql")
        || host.contains('%')
        || url.username() != "fieldlog_runtime"
        || url.path() != "/fieldlog"
        || url.fragment().is_some()
    {
        return Err(ServerError::ProductionDatabase);
    }
    let mut mode: Option<&str> = None;
    let mut root = false;
    let mut hostaddr: Option<IpAddr> = None;
    for (key, value) in url.query_pairs() {
        match &*key {
            "sslmode" if mode.is_none() && matches!(&*value, "verify-full" | "verify-ca") => {
                mode = Some(if value == "verify-full" {
                    "verify-full"
                } else {
                    "verify-ca"
                });
            }
            "sslrootcert" if !root && Path::new(value.as_ref()).is_absolute() => root = true,
            "hostaddr" if hostaddr.is_none() => {
                let parsed = value.parse::<IpAddr>().map_err(|_| ServerError::ProductionDatabase)?;
                hostaddr = Some(parsed);
            }
            _ => return Err(ServerError::ProductionDatabase),
        }
    }
    if !root {
        return Err(ServerError::ProductionDatabase);
    }
    // Cloud SQL GOOGLE_MANAGED_CAS_CA server certificates sign the PSA DNS name with a trailing dot
    // (`*.sql-psa.goog.`), whereas rustls-pki-types strips trailing dots from ServerName.
    // Permit verify-ca only for private-IP Cloud SQL PSA connections pinned to an explicit CA bundle.
    let cloud_sql_psa_private =
        is_cloud_sql_psa_host(host) && matches!(hostaddr, Some(IpAddr::V4(ip)) if ip.is_private());
    match mode {
        Some("verify-full") => {}
        Some("verify-ca") if cloud_sql_psa_private => {}
        _ => return Err(ServerError::ProductionDatabase),
    }
    value.parse().map_err(|_| ServerError::ProductionDatabase)
}

fn is_cloud_sql_psa_host(host: &str) -> bool {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    trimmed.ends_with(".sql-psa.goog") && trimmed.len() > ".sql-psa.goog".len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_requires_unambiguous_verified_tcp() {
        let cert_path = if cfg!(windows) { "C:/ca.crt" } else { "/ca.crt" };
        let valid = format!("postgres://fieldlog_runtime@db/fieldlog?sslmode=verify-full&sslrootcert={cert_path}");
        assert!(production_options(&valid).is_ok());
        assert!(production_options(&format!("{valid}&hostaddr=10.10.0.5")).is_ok());
        assert!(production_options(&format!("{valid}&hostaddr=2001:db8::1")).is_ok());
        let psa_verify_ca = format!(
            "postgres://fieldlog_runtime@abc.europe-north1.sql-psa.goog./fieldlog?hostaddr=10.9.64.3&sslmode=verify-ca&sslrootcert={cert_path}"
        );
        assert!(production_options(&psa_verify_ca).is_ok());
        for invalid in [
            valid.replace("verify-full", "require"),
            valid.replace("verify-full", "verify-ca"),
            format!("{}&hostaddr=10.10.0.5", valid.replace("verify-full", "verify-ca")),
            psa_verify_ca.replace("hostaddr=10.9.64.3", "hostaddr=8.8.8.8"),
            psa_verify_ca.replace("hostaddr=10.9.64.3&", ""),
            valid.replace(cert_path, "ca.crt"),
            valid.replace("@db", "@%2Ftmp"),
            valid.replace("fieldlog_runtime", "postgres"),
            format!("{valid}&ssl-mode=disable"),
            format!("{valid}&host=/tmp"),
            format!("{valid}&sslmode=verify-full"),
            format!("{valid}&hostaddr="),
            format!("{valid}&hostaddr=db.internal"),
            format!("{valid}&hostaddr=/tmp"),
            format!("{valid}&hostaddr=10.10.0.5&hostaddr=10.10.0.6"),
            format!("{valid}#fragment"),
            valid.replace("/fieldlog?", "/postgres?"),
            valid.replace("postgres://", "mysql://"),
        ] {
            assert!(production_options(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn cloud_sql_psa_hosts_need_a_name_before_the_suffix() {
        for (host, expected) in [
            ("abc.europe-north1.sql-psa.goog", true),
            ("abc.europe-north1.sql-psa.goog.", true),
            ("a.sql-psa.goog", true),
            (".sql-psa.goog", false),
            (".sql-psa.goog.", false),
            ("sql-psa.goog", false),
            ("abc.sql-psa.google", false),
        ] {
            assert_eq!(is_cloud_sql_psa_host(host), expected, "{host}");
        }
    }

    #[tokio::test]
    #[ignore = "requires the disposable Postgres and certificates from tests/test-production-db.sh"]
    async fn isolated_production_tls() {
        for (setting, expected) in [
            ("FIELDLOG_TEST_TLS_GOOD", true),
            ("FIELDLOG_TEST_TLS_WRONG_CA", false),
            ("FIELDLOG_TEST_TLS_WRONG_HOST", false),
        ] {
            let options = production_options(&std::env::var(setting).unwrap()).unwrap();
            let result = PgPoolOptions::new()
                .acquire_timeout(std::time::Duration::from_secs(3))
                .connect_with(options)
                .await;
            if expected {
                let pool = result.unwrap();
                assert!(
                    sqlx::query_scalar::<_, bool>("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
                        .fetch_one(&pool)
                        .await
                        .unwrap()
                );
            } else {
                let error = result.unwrap_err().to_string().to_ascii_lowercase();
                assert!(
                    error.contains("cert"),
                    "{setting} did not fail certificate verification: {error}"
                );
            }
        }
    }
}
