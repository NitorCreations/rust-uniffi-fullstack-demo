//! Tracing subscriber initialization shared across Fieldlog HTTP services.

use tracing_subscriber::EnvFilter;

use crate::env::{LogFormat, ServiceEnvironment};

/// Initialize the global `tracing` subscriber for a service binary.
///
/// In [`ServiceEnvironment::Production`], `production_filter` is applied
/// so dependency debug logs cannot emit URLs, SQL, or protocol frames.
/// In [`ServiceEnvironment::Development`], `RUST_LOG` is honored and defaults to `"info"`.
pub fn init_tracing(environment: ServiceEnvironment, format: LogFormat, production_filter: &str) {
    let filter = if environment.is_production() {
        EnvFilter::new(production_filter)
    } else {
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
    };
    let result = match format {
        LogFormat::Text => tracing_subscriber::fmt().with_env_filter(filter).try_init(),
        LogFormat::Json => tracing_subscriber::fmt()
            .with_env_filter(filter)
            .json()
            .flatten_event(true)
            .try_init(),
    };
    if let Err(err) = result {
        eprintln!("failed to initialize tracing subscriber: {err}");
    }
}
