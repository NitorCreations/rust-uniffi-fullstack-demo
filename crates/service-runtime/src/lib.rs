//! Shared HTTP service bootstrap, tracing, Prometheus metrics, and graceful shutdown.

pub mod env;
pub mod logging;
pub mod metrics;
pub mod server;

pub use env::{LogFormat, RuntimeEnvError, ServiceEnvironment, parse_optional_socket_addr};
pub use logging::init_tracing;
pub use metrics::{PROMETHEUS_CONTENT_TYPE, encode_prometheus_text, prometheus_admin_router};
pub use server::{serve_with_optional_admin, shutdown_signal};
