//! Checks the log lines of failed requests made through the real router.
//!
//! `tracing` caches for the whole process whether an event is enabled.
//! Tests running in parallel without a subscriber could turn these events off, so this file holds a single test.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "test setup and assertions may panic"
)]

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use backend::telemetry::Telemetry;
use backend::{AppState, AuthConfig, Authenticator, PhotoStore, RouterConfig, build_router};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;
use tracing::instrument::WithSubscriber as _;

use self::support::{MULTIPART_TYPE, entry_body, json_body, write_request};

/// Collects log output for one test.
#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl LogCapture {
    /// Send `request` to `app`, and return the response and the JSON log lines written meanwhile.
    async fn send(app: &Router, request: Request<Body>) -> (axum::response::Response, Vec<Value>) {
        let capture = Self::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer(move || writer.clone())
            .finish();
        let response = app.clone().oneshot(request).with_subscriber(subscriber).await.unwrap();
        let logs = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
        let lines = logs.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        (response, lines)
    }
}

impl Write for LogCapture {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn failed_requests_log_their_kind_next_to_the_request_id_from_the_response() {
    // Nothing listens on this port, so every query fails.
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://unused@127.0.0.1:1/unused")
        .unwrap();
    let auth = AuthConfig {
        oidc: None,
        dev_anonymous: true,
    };
    let photo_dir = tempfile::tempdir().unwrap();
    let state = AppState::new(
        pool,
        Arc::new(Authenticator::new(auth).unwrap()),
        Arc::new(PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap()),
    );
    let telemetry = Arc::new(Telemetry::new().unwrap());
    let app = build_router(state, telemetry, &RouterConfig::default(), None);
    let invalid = entry_body(
        &json!({"title": "private-title", "location": {"latitude": 91.0, "longitude": 24.0}}),
        None,
        false,
    );
    let get = |path: &str| Request::get(path).body(Body::empty()).unwrap();
    let rejected_token = Request::get("/entries")
        .header(header::AUTHORIZATION, "Bearer private-token")
        .body(Body::empty())
        .unwrap();
    for (request, status, level, kind) in [
        (get("/entries"), 503, "ERROR", "database"),
        (get("/entries/private-id"), 400, "WARN", "invalid_entry_id"),
        (
            write_request(Method::POST, "/entries", Some(MULTIPART_TYPE), Body::from(invalid)),
            422,
            "WARN",
            "validation",
        ),
        (rejected_token, 401, "INFO", "unauthorized"),
        (get("/private-path"), 404, "INFO", "not_found"),
    ] {
        let (response, lines) = LogCapture::send(&app, request).await;
        assert_eq!(response.status().as_u16(), status, "{kind}");
        let request_id = response.headers()["x-request-id"].to_str().unwrap();
        let failure = lines
            .iter()
            .find(|line| line["fields"]["kind"] == kind)
            .unwrap_or_else(|| panic!("no log line for {kind}: {lines:?}"));
        assert_eq!(failure["level"], level, "{kind}");
        assert_eq!(failure["fields"]["message"], "request failed");
        assert_eq!(failure["fields"]["status"], status, "{kind}");
        assert_eq!(failure["span"]["request_id"], request_id, "{kind}");
        assert!(!format!("{lines:?}").contains("private-"), "{lines:?}");

        // The kind is only for the log.
        assert!(!format!("{:?}", response.headers()).contains(kind), "{kind}");
        let body: Value = json_body(response).await;
        assert_eq!(
            body.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["error"],
            "{kind}"
        );
    }

    let (_, lines) = LogCapture::send(&app, get("/version")).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["level"], "INFO");
    assert_eq!(lines[0]["fields"]["message"], "request completed");
    assert_eq!(lines[0]["fields"].get("kind"), None);
}
