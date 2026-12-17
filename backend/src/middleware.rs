//! Request IDs, structured logs, metrics, CORS, security headers, and handler deadlines.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse as _, Response};
use tokio::sync::Semaphore;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::errors::{ApiError, FailureKind, PoolAcquireTimeoutMarker};
use crate::telemetry::Telemetry;

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");
const MAX_ACTIVE_REQUESTS: usize = 128;

/// Apply admission, security headers and route-template observability after merging all public routes.
pub fn with_request_middleware(router: Router, telemetry: Arc<Telemetry>, hsts_enabled: bool) -> Router {
    let concurrency_state = (Arc::new(Semaphore::new(MAX_ACTIVE_REQUESTS)), Arc::clone(&telemetry));
    router
        .layer(from_fn_with_state(concurrency_state, limit_concurrency))
        .layer(axum::middleware::map_response(move |response| async move {
            add_security_headers(response, hsts_enabled)
        }))
        .layer(from_fn_with_state(telemetry, observe_request))
}

/// Keep cross-origin permissions on API routes, not the same-origin authenticated browser.
pub fn with_api_cors(router: Router, cors_origins: &[HeaderValue]) -> Router {
    if cors_origins.is_empty() {
        router
    } else {
        router.layer(
            CorsLayer::new()
                .allow_origin(AllowOrigin::list(cors_origins.iter().cloned()))
                .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
                .allow_headers([
                    header::AUTHORIZATION,
                    header::CONTENT_TYPE,
                    header::IF_MATCH,
                    header::IF_NONE_MATCH,
                    REQUEST_ID,
                ])
                .expose_headers([header::ETAG, REQUEST_ID])
                .max_age(Duration::from_hours(1)),
        )
    }
}

/// Enforce the processing deadline for a request without a separate transfer phase.
pub async fn limit_request_time(
    State(timeout): State<Duration>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    processing_deadline(timeout, async { Ok(next.run(request).await) }).await
}

/// Bound the time available to compute an API response.
pub async fn processing_deadline<T>(
    timeout: Duration,
    processing: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    tokio::time::timeout(timeout, processing)
        .await
        .map_err(|_| ApiError::RequestTimeout)?
}

async fn limit_concurrency(
    State((slots, telemetry)): State<(Arc<Semaphore>, Arc<Telemetry>)>,
    request: Request,
    next: Next,
) -> Response {
    let Ok(_permit) = slots.try_acquire() else {
        telemetry.record_admission_rejection("global_concurrency");
        return ApiError::RequestCapacity.into_response();
    };
    next.run(request).await
}

async fn observe_request(State(telemetry): State<Arc<Telemetry>>, mut request: Request, next: Next) -> Response {
    let matched_path = request.extensions().get::<MatchedPath>().cloned();
    let route = matched_path.as_ref().map_or("unmatched", MatchedPath::as_str);
    let method = method_label(request.method());
    let request_id = generate_request_id();
    request.headers_mut().insert(REQUEST_ID, request_id.clone());

    let span = tracing::info_span!(
        "http_request",
        request_id = request_id.to_str().unwrap_or_default(),
        method,
        route
    );
    async move {
        let in_flight = telemetry.start_request(route, method);
        let start = Instant::now();
        let mut response = next.run(request).await;
        let elapsed = start.elapsed();
        let status = response.status();
        if response.extensions().get::<PoolAcquireTimeoutMarker>().is_some() {
            telemetry.record_db_pool_acquire_timeout();
        }
        in_flight.record_response(status.as_u16(), elapsed);
        let kind = response.extensions().get::<FailureKind>().map(|kind| kind.0);
        log_response(route, status, elapsed, kind);
        response.headers_mut().insert(REQUEST_ID, request_id);
        response
    }
    .instrument(span)
    .await
}

/// Log the outcome of a request, with the failure kind when the API produced the error.
///
/// Signed-out clients, missing notes, and stale edits are part of normal use, so they are not warnings.
fn log_response(route: &str, status: StatusCode, elapsed: Duration, kind: Option<&'static str>) {
    let latency_ms = elapsed.as_millis();
    let code = status.as_u16();
    if status.is_server_error() {
        tracing::error!(route, status = code, latency_ms, kind, "request failed");
    } else if matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND | StatusCode::PRECONDITION_FAILED
    ) {
        tracing::info!(route, status = code, latency_ms, kind, "request failed");
    } else if status.is_client_error() {
        tracing::warn!(route, status = code, latency_ms, kind, "request failed");
    } else {
        tracing::info!(route, status = code, latency_ms, "request completed");
    }
}

/// Set conservative browser security headers unless a handler already chose its own.
fn add_security_headers(mut response: Response, hsts_enabled: bool) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.entry(name).or_insert(HeaderValue::from_static(value));
    }
    if hsts_enabled {
        headers
            .entry(header::STRICT_TRANSPORT_SECURITY)
            .or_insert(HeaderValue::from_static("max-age=31536000; includeSubDomains"));
    }
    response
}

const fn method_label(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::DELETE => "DELETE",
        Method::CONNECT => "CONNECT",
        Method::OPTIONS => "OPTIONS",
        Method::TRACE => "TRACE",
        Method::PATCH => "PATCH",
        _ => "_OTHER",
    }
}

/// A random ID, so its first characters alone are enough to find one request in the log.
///
/// A version 7 UUID starts with a timestamp, which every request of the same minute shares.
fn generate_request_id() -> HeaderValue {
    HeaderValue::try_from(Uuid::new_v4().to_string()).unwrap_or_else(|_| HeaderValue::from_static("unknown"))
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{HeaderValue, Method, Request, StatusCode, header};
    use axum::middleware::from_fn_with_state;
    use axum::routing::get;
    use serde_json::{Value, json};
    use tokio::sync::Notify;
    use tower::ServiceExt as _;
    use tracing::instrument::WithSubscriber as _;

    use super::{
        REQUEST_ID, generate_request_id, limit_request_time, method_label, with_api_cors, with_request_middleware,
    };
    use crate::telemetry::Telemetry;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn request_events_never_echo_private_inputs_or_error_details() {
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer(move || writer.clone())
            .finish();
        let telemetry = Arc::new(Telemetry::new().unwrap());
        let routes = Router::new().route(
            "/notes/{id}",
            axum::routing::post(|| async {
                crate::errors::ApiError::Database(sqlx::Error::Protocol("private-db-detail".into()))
            }),
        );
        let request = Request::post("/notes/private-note-id?code=private-callback&q=private-search")
            .header(header::AUTHORIZATION, "Bearer private-access")
            .header(header::COOKIE, "session=private-cookie")
            .header(&REQUEST_ID, "private-request-id")
            .body(Body::from("private-title=private-location"))
            .unwrap();
        let response = with_request_middleware(routes, telemetry.clone(), false)
            .oneshot(request)
            .with_subscriber(subscriber)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        for output in [logs, telemetry.render_prometheus().unwrap()] {
            assert!(output.contains("/notes/{id}"), "{output:?}");
            assert!(!output.contains("private-"));
        }
    }

    #[tokio::test]
    async fn deadline_returns_json_with_cors_and_request_id() {
        let telemetry = Arc::new(Telemetry::new().unwrap());
        let router = Router::new().route("/slow", get(pending::<()>));
        let router = router.layer(from_fn_with_state(Duration::ZERO, limit_request_time));
        let origins = [HeaderValue::from_static("https://example.test")];
        let app = with_request_middleware(with_api_cors(router, &origins), Arc::clone(&telemetry), false);
        let request = Request::get("/slow")
            .header(header::ORIGIN, "https://example.test")
            .header(&REQUEST_ID, "timeout-test")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(),
            "https://example.test"
        );
        assert_eq!(response.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_ne!(response.headers().get(&REQUEST_ID).unwrap(), "timeout-test");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"error": "request timed out"})
        );

        let scrape = telemetry.render_prometheus().unwrap();
        assert!(
            scrape
                .lines()
                .any(|line| line.starts_with("fieldlog_http_requests_total{")
                    && line.contains("route=\"/slow\"")
                    && line.contains("status_code=\"503\"")
                    && line.ends_with(" 1")),
            "{scrape}"
        );
        assert!(has_in_flight_sample(&scrape, "0"), "{scrape}");
    }

    #[tokio::test]
    async fn cancelling_a_request_decrements_in_flight_without_recording_a_response() {
        let telemetry = Arc::new(Telemetry::new().unwrap());
        let started = Arc::new(Notify::new());
        let notify = Arc::clone(&started);
        let router = Router::new().route(
            "/slow",
            get(move || async move {
                notify.notify_one();
                pending::<()>().await;
            }),
        );
        let router = router.layer(from_fn_with_state(Duration::from_secs(30), limit_request_time));
        let app = with_request_middleware(router, Arc::clone(&telemetry), false);
        let request = Request::get("/slow").body(Body::empty()).unwrap();
        let task = tokio::spawn(app.oneshot(request));
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .unwrap();

        let scrape = telemetry.render_prometheus().unwrap();
        assert!(has_in_flight_sample(&scrape, "1"), "{scrape}");
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let scrape = telemetry.render_prometheus().unwrap();
        assert!(has_in_flight_sample(&scrape, "0"), "{scrape}");
        assert!(!scrape.contains("fieldlog_http_requests_total"), "{scrape}");
        assert!(!scrape.contains("fieldlog_http_request_duration"), "{scrape}");
    }

    #[tokio::test]
    async fn unlisted_origins_get_no_cors_headers() {
        let telemetry = Arc::new(Telemetry::new().unwrap());
        let router = Router::new().route("/ok", get(|| async { "ok" }));
        let origins = [HeaderValue::from_static("https://app.example.test")];
        let app = with_request_middleware(with_api_cors(router, &origins), telemetry, false);
        let request = Request::get("/ok")
            .header(header::ORIGIN, "https://evil.example.test")
            .body(Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
        assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
        assert!(response.headers().get(header::STRICT_TRANSPORT_SECURITY).is_none());
    }

    #[tokio::test]
    async fn production_mode_adds_hsts_header() {
        let telemetry = Arc::new(Telemetry::new().unwrap());
        let router = Router::new().route("/ok", get(|| async { "ok" }));
        let app = with_request_middleware(router, telemetry, true);
        let response = app
            .oneshot(Request::get("/ok").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::STRICT_TRANSPORT_SECURITY],
            "max-age=31536000; includeSubDomains"
        );
        assert_eq!(response.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
    }

    #[test]
    fn request_ids_differ_in_their_first_eight_characters() {
        let [first, second] = [generate_request_id(), generate_request_id()];
        assert_ne!(first.as_bytes()[..8], second.as_bytes()[..8], "{first:?} {second:?}");
    }

    #[test]
    fn method_labels_are_bounded() {
        for (method, label) in [
            (Method::GET, "GET"),
            (Method::HEAD, "HEAD"),
            (Method::POST, "POST"),
            (Method::PUT, "PUT"),
            (Method::DELETE, "DELETE"),
            (Method::CONNECT, "CONNECT"),
            (Method::OPTIONS, "OPTIONS"),
            (Method::TRACE, "TRACE"),
            (Method::PATCH, "PATCH"),
            (Method::from_bytes(b"PROPFIND").unwrap(), "_OTHER"),
        ] {
            assert_eq!(method_label(&method), label);
        }
    }

    fn has_in_flight_sample(scrape: &str, value: &str) -> bool {
        scrape.lines().any(|line| {
            line.starts_with("fieldlog_http_in_flight_requests{")
                && line.contains("route=\"/slow\"")
                && line.rsplit_once(' ').is_some_and(|(_, sample)| sample == value)
        })
    }
}
