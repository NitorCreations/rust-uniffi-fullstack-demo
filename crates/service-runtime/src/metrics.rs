//! Shared Prometheus text exposition and loopback `/metrics` admin router.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use prometheus::{Encoder as _, Registry, TextEncoder};

/// Content type for Prometheus text exposition format 0.0.4.
pub const PROMETHEUS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Encode all metric families registered in `registry` as Prometheus text exposition format.
///
/// # Errors
/// Returns [`prometheus::Error`] if encoding fails or produces invalid UTF-8.
pub fn encode_prometheus_text(registry: &Registry) -> Result<String, prometheus::Error> {
    let encoder = TextEncoder::new();
    let families = registry.gather();
    let mut buffer = Vec::new();
    encoder.encode(&families, &mut buffer)?;
    String::from_utf8(buffer).map_err(|err| prometheus::Error::Msg(err.to_string()))
}

/// Build a private admin router exposing Prometheus metrics from `registry` at `GET /metrics`.
pub fn prometheus_admin_router(registry: Registry) -> Router {
    Router::new()
        .route("/metrics", get(serve_metrics))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .with_state(registry)
}

async fn serve_metrics(State(registry): State<Registry>) -> Response {
    encode_prometheus_text(&registry).map_or_else(
        |_| StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        |body| ([(CONTENT_TYPE, PROMETHEUS_CONTENT_TYPE)], body).into_response(),
    )
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use prometheus::{IntCounter, Registry};
    use tower::ServiceExt as _;

    use super::{PROMETHEUS_CONTENT_TYPE, prometheus_admin_router};

    #[tokio::test]
    async fn admin_router_serves_metrics_and_rejects_other_paths() {
        let registry = Registry::new();
        let counter = IntCounter::new("test_requests_total", "Test counter").unwrap();
        registry.register(Box::new(counter.clone())).unwrap();
        counter.inc();

        let app = prometheus_admin_router(registry);

        let metrics_res = app
            .clone()
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(metrics_res.status(), StatusCode::OK);
        assert_eq!(metrics_res.headers()[header::CONTENT_TYPE], PROMETHEUS_CONTENT_TYPE);
        let body = axum::body::to_bytes(metrics_res.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.lines().any(|line| line == "test_requests_total 1"), "{text}");

        let missing_res = app
            .oneshot(Request::get("/other").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(missing_res.status(), StatusCode::NOT_FOUND);
    }
}
