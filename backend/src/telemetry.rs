//! OpenTelemetry HTTP and operational metrics with an always-on Prometheus reader and optional OTLP export.

use std::env;
use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::Uri;
use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Histogram, MeterProvider as _, ObservableGauge, UpDownCounter};
use opentelemetry_otlp::tonic_types::transport::ClientTlsConfig;
use opentelemetry_otlp::{ExporterBuildError, MetricExporter, WithExportConfig as _, WithTonicConfig as _};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::error::OTelSdkError;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use prometheus::Registry;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;

const SERVICE_NAME: &str = "fieldlog-backend";

/// HTTP and operational metrics plus the lifecycle of their exporters.
pub struct Telemetry {
    provider: SdkMeterProvider,
    registry: Registry,
    requests: Counter<u64>,
    request_duration: Histogram<f64>,
    in_flight: UpDownCounter<i64>,
    db_pool_acquire_timeouts: Counter<u64>,
    admission_rejections: Counter<u64>,
    operational: Arc<Mutex<OperationalState>>,
    _gauges: Vec<ObservableGauge<u64>>,
}

/// Balances the in-flight counter even if a request is cancelled before producing a response.
pub(crate) struct InFlightRequest<'a> {
    telemetry: &'a Telemetry,
    attributes: [KeyValue; 2],
}

#[derive(Default)]
struct OperationalState {
    db_pool: Option<PoolHandle>,
    upload_permits: Option<PermitHandle>,
}

struct PoolHandle {
    pool: PgPool,
    max_connections: u64,
}

struct PermitHandle {
    semaphore: Arc<Semaphore>,
    max_permits: u64,
}

/// Errors that prevent a metrics exporter from being initialized.
#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    /// The Prometheus reader could not be registered.
    #[error("could not initialize Prometheus metrics")]
    Prometheus(#[from] OTelSdkError),
    /// The configured OTLP endpoint is not an HTTP(S) URL.
    #[error("OTLP metrics endpoint must be an http:// or https:// URL")]
    InvalidOtlpEndpoint,
    /// The OTLP exporter could not be built.
    #[error("could not initialize OTLP metrics")]
    Otlp(#[from] ExporterBuildError),
    /// OTLP gRPC channels require a Tokio runtime.
    #[error("OTLP metrics require a Tokio runtime")]
    MissingRuntime,
}

impl Telemetry {
    /// Initialize metrics with local Prometheus scraping only.
    ///
    /// # Errors
    /// Returns an error if the Prometheus reader cannot be registered.
    pub fn new() -> Result<Self, TelemetryError> {
        Self::with_exporter(None, service_instance_id(None))
    }

    /// Initialize metrics, opting into OTLP gRPC only when an endpoint is configured.
    /// `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` takes precedence over `OTEL_EXPORTER_OTLP_ENDPOINT`.
    ///
    /// # Errors
    /// Returns an error if an exporter cannot be initialized or if OTLP is requested outside Tokio.
    pub fn from_env() -> Result<Self, TelemetryError> {
        Self::from_lookup(|name| env::var_os(name))
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Result<Self, TelemetryError> {
        let configured_instance = lookup("SERVICE_INSTANCE_ID")
            .and_then(|value| value.into_string().ok())
            .filter(|value| !value.trim().is_empty());
        let instance_id = service_instance_id(configured_instance.as_deref());
        let endpoint = ["OTEL_EXPORTER_OTLP_METRICS_ENDPOINT", "OTEL_EXPORTER_OTLP_ENDPOINT"]
            .into_iter()
            .filter_map(|name| lookup(name)?.into_string().ok())
            .find(|value| !value.trim().is_empty());
        let Some(endpoint) = endpoint else {
            return Self::with_exporter(None, instance_id);
        };

        let endpoint = endpoint
            .trim()
            .parse::<Uri>()
            .map_err(|_| TelemetryError::InvalidOtlpEndpoint)?;
        if !matches!(endpoint.scheme_str(), Some("http" | "https")) {
            return Err(TelemetryError::InvalidOtlpEndpoint);
        }
        tokio::runtime::Handle::try_current().map_err(|_| TelemetryError::MissingRuntime)?;

        let builder = MetricExporter::builder()
            .with_tonic()
            .with_endpoint(endpoint.to_string());
        let builder = if endpoint.scheme_str() == Some("https") {
            builder.with_tls_config(ClientTlsConfig::new().with_native_roots())
        } else {
            builder
        };
        let exporter = builder.build()?;
        Self::with_exporter(Some(exporter), instance_id)
    }

    fn with_exporter(exporter: Option<MetricExporter>, instance_id: String) -> Result<Self, TelemetryError> {
        let registry = Registry::new();
        let prometheus = opentelemetry_prometheus::exporter()
            .with_registry(registry.clone())
            .build()?;
        let resource = Resource::builder()
            .with_service_name(SERVICE_NAME)
            .with_attribute(KeyValue::new("service.instance.id", instance_id))
            .build();
        let mut builder = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_reader(prometheus);
        if let Some(exporter) = exporter {
            builder = builder.with_periodic_exporter(exporter);
            tracing::info!("OpenTelemetry OTLP metric export enabled");
        }
        let provider = builder.build();
        let meter = provider.meter(SERVICE_NAME);
        let operational = Arc::new(Mutex::new(OperationalState::default()));
        let gauges = register_operational_gauges(&meter, &operational);

        Ok(Self {
            provider,
            registry,
            requests: meter
                .u64_counter("fieldlog_http_requests")
                .with_description("HTTP requests that produced a response")
                .build(),
            request_duration: meter
                .f64_histogram("fieldlog_http_request_duration")
                .with_description("Time until an HTTP response is ready")
                .with_unit("s")
                .with_boundaries(vec![0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0])
                .build(),
            in_flight: meter
                .i64_up_down_counter("fieldlog_http_in_flight_requests")
                .with_description("HTTP requests currently being handled")
                .build(),
            db_pool_acquire_timeouts: meter
                .u64_counter("fieldlog_db_pool_acquire_timeouts")
                .with_description("Postgres connection pool acquire timeouts")
                .build(),
            admission_rejections: meter
                .u64_counter("fieldlog_admission_rejections")
                .with_description("Requests rejected by global, per-account, or upload admission limits")
                .build(),
            operational,
            _gauges: gauges,
        })
    }

    /// Register the Postgres connection pool so scrapes observe in-memory occupancy without running SQL.
    pub fn observe_db_pool(&self, pool: PgPool, max_connections: u32) {
        if let Ok(mut state) = self.operational.lock() {
            state.db_pool = Some(PoolHandle {
                pool,
                max_connections: u64::from(max_connections),
            });
        }
    }

    /// Register the shared upload admission semaphore so scrapes observe live permit saturation.
    pub fn observe_upload_permits(&self, semaphore: Arc<Semaphore>, max_permits: usize) {
        if let Ok(mut state) = self.operational.lock() {
            state.upload_permits = Some(PermitHandle {
                semaphore,
                max_permits: u64::try_from(max_permits).unwrap_or(u64::MAX),
            });
        }
    }

    /// Increment the counter for Postgres pool connection acquire timeouts.
    pub fn record_db_pool_acquire_timeout(&self) {
        self.db_pool_acquire_timeouts.add(1, &[]);
    }

    /// Increment the counter for fixed-reason admission rejections without account or identity labels.
    pub fn record_admission_rejection(&self, reason: &'static str) {
        self.admission_rejections.add(1, &[KeyValue::new("reason", reason)]);
    }

    /// Flush pending metrics and stop exporting after HTTP connections have drained.
    /// Call from a blocking thread when using OTLP.
    ///
    /// # Errors
    /// Returns an SDK error if shutdown fails or the provider has already shut down.
    pub fn shutdown(&self) -> Result<(), OTelSdkError> {
        self.provider.shutdown()
    }

    /// Render the current metrics in Prometheus text format, as the admin `/metrics` route serves them.
    #[cfg(test)]
    pub(crate) fn render_prometheus(&self) -> Result<String, prometheus::Error> {
        fieldlog_service_runtime::encode_prometheus_text(&self.registry)
    }

    pub(crate) fn registry(&self) -> Registry {
        self.registry.clone()
    }

    pub(crate) fn start_request(&self, route: &str, method: &'static str) -> InFlightRequest<'_> {
        let attributes = [
            KeyValue::new("route", route.to_owned()),
            KeyValue::new("method", method),
        ];
        self.in_flight.add(1, &attributes);
        InFlightRequest {
            telemetry: self,
            attributes,
        }
    }
}

impl InFlightRequest<'_> {
    pub(crate) fn record_response(self, status: u16, elapsed: Duration) {
        let [route, method] = self.attributes.clone();
        let attributes = [route, method, KeyValue::new("status_code", i64::from(status))];
        self.telemetry.requests.add(1, &attributes);
        self.telemetry
            .request_duration
            .record(elapsed.as_secs_f64(), &attributes);
    }
}

impl Drop for InFlightRequest<'_> {
    fn drop(&mut self) {
        self.telemetry.in_flight.add(-1, &self.attributes);
    }
}

fn service_instance_id(configured: Option<&str>) -> String {
    let instance = Uuid::now_v7();
    configured.map_or_else(|| instance.to_string(), |prefix| format!("{prefix}-{instance}"))
}

fn register_operational_gauges(
    meter: &opentelemetry::metrics::Meter,
    operational: &Arc<Mutex<OperationalState>>,
) -> Vec<ObservableGauge<u64>> {
    let mut gauges = Vec::with_capacity(7);
    gauges.extend(register_db_pool_gauges(meter, operational));
    gauges.extend(register_upload_gauges(meter, operational));
    gauges
}

fn register_db_pool_gauges(
    meter: &opentelemetry::metrics::Meter,
    operational: &Arc<Mutex<OperationalState>>,
) -> [ObservableGauge<u64>; 4] {
    let pool_max = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_db_pool_connections_max")
            .with_description("Configured maximum Postgres pool connections")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.db_pool
                {
                    observer.observe(handle.max_connections, &[]);
                }
            })
            .build()
    };
    let pool_total = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_db_pool_connections_total")
            .with_description("Current total Postgres pool connections")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.db_pool
                {
                    observer.observe(u64::from(handle.pool.size()), &[]);
                }
            })
            .build()
    };
    let pool_idle = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_db_pool_connections_idle")
            .with_description("Current idle Postgres pool connections")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.db_pool
                {
                    observer.observe(u64::try_from(handle.pool.num_idle()).unwrap_or(u64::MAX), &[]);
                }
            })
            .build()
    };
    let pool_in_use = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_db_pool_connections_in_use")
            .with_description("Current checked-out Postgres pool connections")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.db_pool
                {
                    let total = u64::from(handle.pool.size());
                    let idle = u64::try_from(handle.pool.num_idle()).unwrap_or(u64::MAX);
                    observer.observe(total.saturating_sub(idle), &[]);
                }
            })
            .build()
    };
    [pool_max, pool_total, pool_idle, pool_in_use]
}

fn register_upload_gauges(
    meter: &opentelemetry::metrics::Meter,
    operational: &Arc<Mutex<OperationalState>>,
) -> [ObservableGauge<u64>; 3] {
    let upload_max = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_upload_permits_max")
            .with_description("Configured maximum concurrent multipart uploads")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.upload_permits
                {
                    observer.observe(handle.max_permits, &[]);
                }
            })
            .build()
    };
    let upload_in_use = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_upload_permits_in_use")
            .with_description("Multipart upload permits currently held through validation")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.upload_permits
                {
                    let available = u64::try_from(handle.semaphore.available_permits()).unwrap_or(u64::MAX);
                    observer.observe(handle.max_permits.saturating_sub(available), &[]);
                }
            })
            .build()
    };
    let upload_available = {
        let state = Arc::clone(operational);
        meter
            .u64_observable_gauge("fieldlog_upload_permits_available")
            .with_description("Available multipart upload admission permits")
            .with_callback(move |observer| {
                if let Ok(guard) = state.lock()
                    && let Some(handle) = &guard.upload_permits
                {
                    observer.observe(
                        u64::try_from(handle.semaphore.available_permits()).unwrap_or(u64::MAX),
                        &[],
                    );
                }
            })
            .build()
    };
    [upload_max, upload_in_use, upload_available]
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;

    use super::{Telemetry, TelemetryError};

    const METRICS_ENDPOINT: &str = "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT";
    const GENERIC_ENDPOINT: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";

    fn telemetry(vars: &[(&str, &str)]) -> Result<Telemetry, TelemetryError> {
        let vars: HashMap<String, OsString> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), OsString::from(value)))
            .collect();
        Telemetry::from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn missing_or_blank_endpoints_skip_otlp() {
        telemetry(&[]).unwrap().shutdown().unwrap();
        telemetry(&[(METRICS_ENDPOINT, "  "), (GENERIC_ENDPOINT, "")])
            .unwrap()
            .shutdown()
            .unwrap();
    }

    #[test]
    fn endpoints_must_be_http_uris() {
        for endpoint in ["not a uri", "ftp://collector:4317", "collector:4317"] {
            assert!(
                matches!(
                    telemetry(&[(GENERIC_ENDPOINT, endpoint)]),
                    Err(TelemetryError::InvalidOtlpEndpoint)
                ),
                "{endpoint}"
            );
        }
    }

    #[test]
    fn metrics_endpoint_takes_precedence() {
        assert!(matches!(
            telemetry(&[
                (METRICS_ENDPOINT, "ftp://collector"),
                (GENERIC_ENDPOINT, "http://collector:4317")
            ]),
            Err(TelemetryError::InvalidOtlpEndpoint)
        ));
        assert!(matches!(
            telemetry(&[(METRICS_ENDPOINT, " "), (GENERIC_ENDPOINT, "ftp://collector")]),
            Err(TelemetryError::InvalidOtlpEndpoint)
        ));
    }

    #[test]
    fn otlp_requires_a_tokio_runtime() {
        assert!(matches!(
            telemetry(&[(GENERIC_ENDPOINT, "http://127.0.0.1:4317")]),
            Err(TelemetryError::MissingRuntime)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn otlp_exporter_connects_lazily() {
        let telemetry = telemetry(&[(GENERIC_ENDPOINT, "http://127.0.0.1:1")]).unwrap();
        tokio::task::spawn_blocking(move || drop(telemetry)).await.unwrap();
    }

    #[test]
    fn a_configured_instance_id_prefixes_the_exported_resource() {
        for (configured, prefix) in [("fieldlog-backend-00007", "fieldlog-backend-00007-"), ("  ", "")] {
            let telemetry = telemetry(&[("SERVICE_INSTANCE_ID", configured)]).unwrap();
            telemetry.record_db_pool_acquire_timeout();
            let scrape = telemetry.render_prometheus().unwrap();
            let instance = scrape
                .split("service_instance_id=\"")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .unwrap_or_else(|| panic!("no instance label: {scrape}"));
            let generated = instance.strip_prefix(prefix).unwrap();
            assert!(uuid::Uuid::parse_str(generated).is_ok(), "{instance}");
        }
    }

    #[test]
    fn shutdown_succeeds_once() {
        let telemetry = telemetry(&[]).unwrap();
        telemetry.shutdown().unwrap();
        assert!(telemetry.shutdown().is_err());
    }

    #[test]
    fn service_instance_id_uses_optional_prefix() {
        let plain = super::service_instance_id(None);
        assert!(uuid::Uuid::parse_str(&plain).is_ok());
        let with_prefix = super::service_instance_id(Some("fieldlog-backend-00007"));
        assert!(with_prefix.starts_with("fieldlog-backend-00007-"));
    }
}
