//! Database-independent checks for responses and requests made through the real router.

#![allow(clippy::unwrap_used, reason = "test setup and assertions may panic")]

mod support;

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use api_types::{ENTRY_METADATA_MAX_BYTES, ErrorResponse, VersionResponse};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use backend::telemetry::Telemetry;
use backend::{
    AppState, AuthConfig, Authenticator, PhotoStore, RouterConfig, UploadTimeouts, build_admin_router, build_router,
};
use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tokio::time::{Instant, sleep};
use tower::ServiceExt as _;
use uuid::Uuid;

use self::support::{BOUNDARY, MULTIPART_TYPE, entry_body, json_body, multipart_body, write_request};

const RED_JPEG: &[u8] = include_bytes!("fixtures/photos/red.jpg");

#[tokio::test]
async fn version_reports_the_compiled_backend_without_a_database() {
    let request = Request::get("/version").body(Body::empty()).unwrap();
    let response = router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let version = serde_json::from_slice::<VersionResponse>(&bytes).unwrap();
    assert_eq!(version.package, env!("CARGO_PKG_NAME"));
    assert_eq!(version.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(version.git_commit, env!("GIT_COMMIT"));
    assert_eq!(version.rust_version, env!("RUST_VERSION"));
    assert_eq!(version.version_string, backend::version::VERSION_STRING);
}

#[tokio::test]
async fn unknown_paths_return_json_and_a_request_id() {
    let app = router();
    for incoming in [Some("upstream-id_1.ok"), Some("not a valid id"), None] {
        let mut request = Request::get("/not-a-route");
        if let Some(incoming) = incoming {
            request = request.header("x-request-id", incoming);
        }
        let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
        let request_id = response.headers().get("x-request-id").unwrap().to_str().unwrap();
        assert_ne!(Some(request_id), incoming);
        assert!(Uuid::parse_str(request_id).is_ok(), "{request_id}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"error": "not found"})
        );
    }
}

#[tokio::test]
async fn metrics_use_the_route_template_and_are_served_only_on_the_admin_router() {
    let telemetry = Arc::new(Telemetry::new().unwrap());
    let app = router_with(
        Arc::clone(&telemetry),
        Duration::from_secs(5),
        UploadTimeouts::default(),
    );
    let admin = build_admin_router(&telemetry);
    let request = Request::delete("/entries/not-a-uuid").body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let request = Request::get("/metrics").body(Body::empty()).unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    for _ in 0..2 {
        let request = Request::get("/metrics").body(Body::empty()).unwrap();
        let response = admin.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            fieldlog_service_runtime::PROMETHEUS_CONTENT_TYPE
        );
        let bytes = to_bytes(response.into_body(), 32 * 1024).await.unwrap();
        let metrics = std::str::from_utf8(&bytes).unwrap();
        for name in [
            "fieldlog_http_requests_total{",
            "fieldlog_http_request_duration_seconds_count{",
        ] {
            assert!(
                metrics.lines().any(|sample| sample.starts_with(name)
                    && sample.contains("method=\"DELETE\"")
                    && sample.contains("route=\"/entries/{id}\"")
                    && sample.contains("status_code=\"400\"")
                    && sample.ends_with(" 1")),
                "{metrics}"
            );
        }
        assert!(!metrics.contains("not-a-uuid"), "{metrics}");
        assert!(!metrics.contains("route=\"/metrics\""), "{metrics}");
    }
}

#[tokio::test]
async fn writes_reject_out_of_range_coordinates_before_accessing_the_database() {
    let app = router();
    let update_path = format!("/entries/{}", Uuid::now_v7());
    for (method, path) in [(Method::POST, "/entries"), (Method::PUT, update_path.as_str())] {
        for (location, expected) in [
            (
                json!({"latitude": 91.0, "longitude": 24.0}),
                "latitude must be between -90 and 90 degrees",
            ),
            (
                json!({"latitude": 60.0, "longitude": -181.0}),
                "longitude must be between -180 and 180 degrees",
            ),
        ] {
            let metadata = json!({"title": "Invalid location", "location": location});
            let body = entry_body(&metadata, None, false);
            let request = write_request(method.clone(), path, Some(MULTIPART_TYPE), Body::from(body));
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{method} {metadata}"
            );
            let error = json_body::<ErrorResponse>(response).await;
            assert_eq!(error.error, expected);
        }
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the rejection matrix exercises both upload methods with the same cases"
)]
async fn writes_reject_malformed_multipart_and_unsupported_media_types() {
    let app = router();
    let update_path = format!("/entries/{}", Uuid::now_v7());
    let valid_json = br#"{"title":"Multipart test"}"#;
    let metadata = ("metadata", Some("application/json"), valid_json.as_slice());
    let photo = ("photo", Some("image/jpeg"), RED_JPEG);
    let malformed = StatusCode::BAD_REQUEST;
    let unsupported = StatusCode::UNSUPPORTED_MEDIA_TYPE;
    let mut oversized_metadata = valid_json.to_vec();
    oversized_metadata.resize(ENTRY_METADATA_MAX_BYTES.saturating_add(1), b' ');
    for (label, content_type, body, expected) in [
        ("no content type", None, multipart_body(&[metadata]), unsupported),
        (
            "no boundary",
            Some("multipart/form-data"),
            multipart_body(&[metadata]),
            malformed,
        ),
        (
            "truncated body",
            Some(MULTIPART_TYPE),
            format!("--{BOUNDARY}\r\n").into_bytes(),
            malformed,
        ),
        (
            "missing metadata",
            Some(MULTIPART_TYPE),
            multipart_body(&[photo]),
            malformed,
        ),
        (
            "duplicate metadata",
            Some(MULTIPART_TYPE),
            multipart_body(&[metadata, metadata]),
            malformed,
        ),
        (
            "too many photos",
            Some(MULTIPART_TYPE),
            multipart_body(&[metadata, photo, photo, photo, photo, photo]),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "unknown part",
            Some(MULTIPART_TYPE),
            multipart_body(&[metadata, ("extra", None, b"value")]),
            malformed,
        ),
        (
            "malformed JSON",
            Some(MULTIPART_TYPE),
            multipart_body(&[("metadata", Some("application/json"), b"{")]),
            malformed,
        ),
        (
            "oversized metadata",
            Some(MULTIPART_TYPE),
            multipart_body(&[("metadata", Some("application/json"), &oversized_metadata)]),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            "duplicate metadata field",
            Some(MULTIPART_TYPE),
            multipart_body(&[(
                "metadata",
                Some("application/json"),
                br#"{"title":"first","title":"second"}"#,
            )]),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "unspecified metadata type",
            Some(MULTIPART_TYPE),
            multipart_body(&[("metadata", None, valid_json)]),
            unsupported,
        ),
        (
            "wrong metadata type",
            Some(MULTIPART_TYPE),
            multipart_body(&[("metadata", Some("text/plain"), valid_json)]),
            unsupported,
        ),
        (
            "wrong photo type",
            Some(MULTIPART_TYPE),
            multipart_body(&[metadata, ("photo", Some("image/png"), RED_JPEG)]),
            unsupported,
        ),
        (
            "unspecified photo type",
            Some(MULTIPART_TYPE),
            multipart_body(&[("photo", None, RED_JPEG), metadata]),
            unsupported,
        ),
    ] {
        for (method, path) in [(Method::POST, "/entries"), (Method::PUT, update_path.as_str())] {
            assert_write_error(
                &app,
                method,
                path,
                content_type,
                Body::from(body.clone()),
                expected,
                label,
            )
            .await;
        }
    }
}

#[tokio::test]
async fn writes_reject_unknown_metadata_fields_and_invalid_photo_lists() {
    let app = router();
    let update_path = format!("/entries/{}", Uuid::now_v7());
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let photo = "0199c0de-0000-7000-8000-000000000001";
    let five: Vec<String> = (1..=5)
        .map(|n| format!("0199c0de-0000-7000-8000-00000000000{n}"))
        .collect();
    for (method, path, metadata, jpeg, label) in [
        (
            Method::POST,
            "/entries",
            json!({"title": "Create", "keep_photo_ids": []}),
            None,
            "create keeps photos",
        ),
        (
            Method::PUT,
            update_path.as_str(),
            json!({"title": "Edit", "request_id": false}),
            None,
            "update request ID",
        ),
        (
            Method::PUT,
            update_path.as_str(),
            json!({"title": "Edit", "photo_action": "replace"}),
            Some(RED_JPEG),
            "unknown photo field",
        ),
        (
            Method::PUT,
            update_path.as_str(),
            json!({"title": "Edit", "keep_photo_ids": photo}),
            None,
            "kept photos not a list",
        ),
        (
            Method::PUT,
            update_path.as_str(),
            json!({"title": "Edit", "keep_photo_ids": [photo, photo]}),
            None,
            "repeated kept photo",
        ),
        (
            Method::PUT,
            update_path.as_str(),
            json!({"title": "Edit", "keep_photo_ids": five}),
            None,
            "too many kept photos",
        ),
    ] {
        let body = entry_body(&metadata, jpeg, false);
        assert_write_error(
            &app,
            method,
            path,
            Some(MULTIPART_TYPE),
            Body::from(body),
            invalid,
            label,
        )
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn progressing_upload_can_outlast_processing_deadline_but_not_transfer_deadline() {
    let request_timeout = Duration::from_millis(500);
    let idle = Duration::from_secs(2);
    let update_path = format!("/entries/{}", Uuid::now_v7());
    // Use a structurally valid upload that reaches draft validation without needing a database.
    let body = entry_body(&json!({"title": "   "}), Some(RED_JPEG), true);
    for (total, expected) in [
        (Duration::from_secs(30), StatusCode::UNPROCESSABLE_ENTITY),
        (Duration::from_millis(1500), StatusCode::REQUEST_TIMEOUT),
    ] {
        let app = router_with_timeouts(request_timeout, UploadTimeouts { total, idle });
        for (method, path) in [(Method::POST, "/entries"), (Method::PUT, update_path.as_str())] {
            let chunks = stream::unfold(Bytes::copy_from_slice(&body), |mut remaining| async {
                if remaining.is_empty() {
                    return None;
                }
                sleep(Duration::from_secs(1)).await;
                let chunk = remaining.split_to(remaining.len().min(64));
                Some((Ok::<_, Infallible>(chunk), remaining))
            });
            assert_write_error(
                &app,
                method,
                path,
                Some(MULTIPART_TYPE),
                Body::from_stream(chunks),
                expected,
                "progressing upload",
            )
            .await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_stalled_upload_returns_408_before_the_total_deadline() {
    let total = Duration::from_secs(30);
    let idle = Duration::from_secs(2);
    let app = router_with_timeouts(Duration::from_millis(500), UploadTimeouts { total, idle });
    let body = entry_body(&json!({"title": "   "}), None, false);
    let chunks = stream::iter([Ok::<_, Infallible>(Bytes::from(body))]).chain(stream::pending());
    let start = Instant::now();
    assert_write_error(
        &app,
        Method::POST,
        "/entries",
        Some(MULTIPART_TYPE),
        Body::from_stream(chunks),
        StatusCode::REQUEST_TIMEOUT,
        "HTTP body stalls after the closing boundary",
    )
    .await;
    let elapsed = start.elapsed();
    assert!(elapsed >= idle && elapsed < total, "elapsed: {elapsed:?}");
}

#[tokio::test(start_paused = true)]
async fn entry_writes_reject_overload_and_accept_requests_again_after_timeouts() {
    let app = router();
    // Exceed the shared upload limit without making the precise capacity part of the API contract.
    let requests = (0..32).map(|_| {
        let body = Body::from_stream(stream::pending::<Result<Bytes, Infallible>>());
        app.clone()
            .oneshot(write_request(Method::POST, "/entries", Some(MULTIPART_TYPE), body))
    });
    let mut responses = requests.collect::<stream::FuturesUnordered<_>>();
    let mut timed_out = false;
    let mut overloaded = false;
    while let Some(response) = responses.next().await {
        let response = response.unwrap();
        let status = response.status();
        timed_out |= status == StatusCode::REQUEST_TIMEOUT;
        overloaded |= status == StatusCode::TOO_MANY_REQUESTS;
        assert!(
            matches!(status, StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS),
            "{status}"
        );
        assert_ne!(json_body::<ErrorResponse>(response).await.error, "");
    }
    assert!(overloaded && timed_out);

    let body = Body::from(entry_body(&json!({"title": "   "}), None, false));
    assert_write_error(
        &app,
        Method::POST,
        "/entries",
        Some(MULTIPART_TYPE),
        body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation after capacity is released",
    )
    .await;
}

async fn assert_write_error(
    app: &Router,
    method: Method,
    path: &str,
    content_type: Option<&str>,
    body: Body,
    expected: StatusCode,
    label: &str,
) {
    let request = write_request(method.clone(), path, content_type, body);
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), expected, "{method}: {label}");
    assert!(
        !json_body::<ErrorResponse>(response).await.error.is_empty(),
        "{method}: {label}"
    );
}

fn router() -> Router {
    router_with_timeouts(Duration::from_secs(5), UploadTimeouts::default())
}

fn router_with_timeouts(request_timeout: Duration, upload_timeouts: UploadTimeouts) -> Router {
    router_with(Arc::new(Telemetry::new().unwrap()), request_timeout, upload_timeouts)
}

/// Build a router whose token-less requests use the development account, so writes are validated without Postgres.
fn router_with(telemetry: Arc<Telemetry>, request_timeout: Duration, upload_timeouts: UploadTimeouts) -> Router {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    let auth = AuthConfig {
        oidc: None,
        dev_anonymous: true,
    };
    let auth = Arc::new(Authenticator::new(auth).unwrap());
    let config = RouterConfig {
        request_timeout,
        upload_timeouts,
        ..RouterConfig::default()
    };
    let photo_dir = std::env::temp_dir().join(format!("fieldlog-obs-photos-{}", uuid::Uuid::now_v7()));
    let photos = Arc::new(PhotoStore::local_dir(photo_dir).unwrap());
    build_router(AppState::new(pool, auth, photos), telemetry, &config, None)
}

#[tokio::test]
async fn operational_metrics_report_pool_upload_saturation_and_admission() {
    let telemetry = Arc::new(Telemetry::new().unwrap());
    let pool = PgPoolOptions::new()
        .max_connections(7)
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    telemetry.observe_db_pool(pool, 7);
    let _app = router_with(
        Arc::clone(&telemetry),
        Duration::from_secs(5),
        UploadTimeouts::default(),
    );
    telemetry.record_db_pool_acquire_timeout();
    telemetry.record_admission_rejection("upload_concurrency");
    telemetry.record_admission_rejection("account_rate_limit");

    let admin = build_admin_router(&telemetry);
    let response = admin
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let text = std::str::from_utf8(&to_bytes(response.into_body(), 64 * 1024).await.unwrap())
        .unwrap()
        .to_owned();
    let has_sample = |text: &str, name: &str, extra: &str, value: &str| {
        text.lines()
            .any(|line| line.starts_with(name) && line.contains(extra) && line.ends_with(value))
    };
    assert!(
        has_sample(&text, "fieldlog_db_pool_connections_max{", "", " 7"),
        "{text}"
    );
    assert!(has_sample(&text, "fieldlog_upload_permits_max{", "", " 8"), "{text}");
    assert!(
        has_sample(&text, "fieldlog_upload_permits_available{", "", " 8"),
        "{text}"
    );
    assert!(
        has_sample(&text, "fieldlog_db_pool_acquire_timeouts_total{", "", " 1"),
        "{text}"
    );
    assert!(
        has_sample(
            &text,
            "fieldlog_admission_rejections_total{",
            "reason=\"upload_concurrency\"",
            " 1"
        ),
        "{text}"
    );
    assert!(
        has_sample(
            &text,
            "fieldlog_admission_rejections_total{",
            "reason=\"account_rate_limit\"",
            " 1"
        ),
        "{text}"
    );
}
