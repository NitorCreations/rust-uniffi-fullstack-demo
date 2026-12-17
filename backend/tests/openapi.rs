//! In-process checks for the documentation pages and the API contract they present.

#![allow(clippy::unwrap_used, reason = "test setup and assertions may panic")]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use backend::telemetry::Telemetry;
use backend::{AppState, AuthConfig, Authenticator, PhotoStore, RouterConfig, build_router};
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;

const SPEC_PATH: &str = "/api-docs/openapi.json";

#[tokio::test]
async fn docs_pages_load_and_reference_the_spec() {
    let app = router(true);
    for (path, markers) in [
        ("/docs", ["@scalar/api-reference", "Fieldlog API"]),
        ("/redoc", ["Redoc.init", SPEC_PATH]),
        ("/doc/", ["swagger-ui-bundle.js", "swagger-initializer.js"]),
    ] {
        let response = get(&app, path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let content_type = response.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap();
        assert_eq!(content_type.split(';').next(), Some("text/html"), "{path}");
        let html = response_text(response).await;
        for marker in markers {
            assert!(html.contains(marker), "{path} is missing {marker}");
        }
    }

    let initializer = get(&app, "/doc/swagger-initializer.js").await;
    assert_eq!(initializer.status(), StatusCode::OK);
    assert!(response_text(initializer).await.contains(SPEC_PATH));
    assert_eq!(get(&app, "/doc/swagger-ui-bundle.js").await.status(), StatusCode::OK);

    for (path, target) in [("/scalar", "/docs"), ("/doc", "/doc/")] {
        let response = get(&app, path).await;
        assert!(response.status().is_redirection());
        assert_eq!(response.headers().get(header::LOCATION).unwrap(), target);
    }
}

#[tokio::test]
async fn production_hides_docs_but_keeps_service_routes() {
    let app = router(false);
    for path in [
        "/docs",
        "/scalar",
        "/redoc",
        "/doc",
        "/doc/",
        "/doc/swagger-ui-bundle.js",
        SPEC_PATH,
        "/notes",
        "/static/htmx.min.js",
    ] {
        assert_eq!(get(&app, path).await.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(get(&app, "/version").await.status(), StatusCode::OK);
    assert_eq!(get(&app, "/").await.status(), StatusCode::OK);
}

#[tokio::test]
async fn openapi_json_lists_every_entry_listing_filter() {
    let response = get(&router(true), SPEC_PATH).await;
    let spec: Value = serde_json::from_str(&response_text(response).await).unwrap();
    let list_parameters: Vec<_> = spec
        .pointer("/paths/~1entries/get/parameters")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|parameter| parameter.get("name").and_then(Value::as_str))
        .collect();
    assert_eq!(
        list_parameters,
        [
            "cursor",
            "limit",
            "q",
            "observed_from",
            "observed_to",
            "has_photo",
            "has_location",
            "tag"
        ]
    );
}

#[tokio::test]
async fn openapi_json_describes_each_operation_and_shared_schema() {
    let response = get(&router(true), SPEC_PATH).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let spec: Value = serde_json::from_str(&response_text(response).await).unwrap();
    assert_eq!(
        spec.pointer("/info/title").and_then(Value::as_str),
        Some("Fieldlog API")
    );
    assert_eq!(
        spec.pointer("/info/version").and_then(Value::as_str),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert!(
        spec.get("openapi")
            .and_then(Value::as_str)
            .is_some_and(|version| version.starts_with("3."))
    );

    for (path, method, status) in [
        ("/health", "get", "200"),
        ("/version", "get", "200"),
        ("/me", "get", "200"),
        ("/me", "get", "401"),
        ("/entries", "get", "200"),
        ("/entries", "get", "401"),
        ("/entries/changes", "get", "200"),
        ("/entries/changes", "get", "410"),
        ("/entries/{id}", "get", "200"),
        ("/entries", "post", "201"),
        ("/entries", "post", "409"),
        ("/entries/{id}", "put", "200"),
        ("/entries/{id}", "put", "412"),
        ("/entries/{id}", "put", "428"),
        ("/entries/{id}", "delete", "204"),
        ("/entries/{id}/photos/{photo_id}", "get", "200"),
        ("/entries/{id}/photos/{photo_id}", "get", "404"),
        ("/auth/login", "get", "303"),
        ("/auth/callback", "get", "303"),
        ("/auth/logout", "post", "303"),
        ("/account", "get", "200"),
        ("/notes", "get", "200"),
        ("/notes/new", "post", "303"),
        ("/language", "post", "303"),
        ("/", "get", "200"),
    ] {
        let path_item = spec.get("paths").unwrap().get(path).unwrap();
        assert!(
            path_item
                .get(method)
                .unwrap()
                .get("responses")
                .unwrap()
                .get(status)
                .is_some(),
            "{method} {path}"
        );
    }
    for schema in [
        "Entry",
        "EntryLocation",
        "EntryChanges",
        "NewEntry",
        "UpdateEntry",
        "ErrorResponse",
        "VersionResponse",
        "AccountResponse",
    ] {
        assert!(
            spec.pointer(&format!("/components/schemas/{schema}")).is_some(),
            "missing {schema}"
        );
    }
    assert!(spec.pointer("/paths/~1metrics").is_none());
    assert_eq!(
        spec.pointer("/components/securitySchemes/bearer/scheme"),
        Some(&Value::from("bearer"))
    );
    assert!(spec.pointer("/paths/~1entries/get/security").is_some());
    assert!(spec.pointer("/paths/~1health/get/security").is_none());
    assert_multipart_write_schemas(&spec);
    assert_photo_and_metadata_formats(&spec);
}

fn assert_multipart_write_schemas(spec: &Value) {
    for (operation, metadata_schema, fields) in [
        (
            "/paths/~1entries/post",
            "NewEntry",
            &["title", "note", "location", "tags", "request_id", "observed_at"][..],
        ),
        (
            "/paths/~1entries~1{id}/put",
            "UpdateEntry",
            &[
                "title",
                "note",
                "location",
                "tags",
                "observed_at",
                "keep_photo_ids",
                "keep_audio",
                "request_id",
            ][..],
        ),
    ] {
        let operation = spec.pointer(operation).unwrap();
        let content = operation.pointer("/requestBody/content").unwrap().as_object().unwrap();
        assert_eq!(content.len(), 1, "write bodies must only accept multipart");
        let multipart = content.get("multipart/form-data").unwrap();
        let envelope = resolve_schema(spec, multipart.get("schema").unwrap());
        assert_eq!(envelope.get("required"), Some(&serde_json::json!(["metadata"])));
        assert_eq!(envelope.get("properties").unwrap().as_object().unwrap().len(), 3);
        let metadata = envelope.pointer("/properties/metadata").unwrap();
        assert_eq!(
            resolve_schema(spec, metadata),
            spec.pointer(&format!("/components/schemas/{metadata_schema}")).unwrap(),
        );
        let properties = resolve_schema(spec, metadata)
            .get("properties")
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(properties.len(), fields.len());
        for &field in fields {
            assert!(properties.contains_key(field), "missing {metadata_schema}.{field}");
        }
        assert_eq!(
            envelope
                .pointer("/properties/photo/items/format")
                .and_then(Value::as_str),
            Some("binary")
        );
        assert_eq!(
            envelope.pointer("/properties/photo/maxItems").and_then(Value::as_u64),
            Some(u64::try_from(api_types::MAX_PHOTOS_PER_ENTRY).unwrap())
        );
        assert_eq!(
            envelope.pointer("/properties/audio/format").and_then(Value::as_str),
            Some("binary")
        );
        assert_eq!(
            multipart.pointer("/encoding/audio/contentType").and_then(Value::as_str),
            Some("audio/mp4")
        );
        assert_eq!(
            multipart
                .pointer("/encoding/metadata/contentType")
                .and_then(Value::as_str),
            Some("application/json")
        );
        assert_eq!(
            multipart.pointer("/encoding/photo/contentType").and_then(Value::as_str),
            Some("image/jpeg")
        );
        for status in ["400", "408", "413", "415", "422", "503"] {
            assert!(
                operation.pointer(&format!("/responses/{status}")).is_some(),
                "missing status {status}"
            );
        }
    }
}

fn assert_photo_and_metadata_formats(spec: &Value) {
    assert!(
        spec.pointer("/paths/~1entries~1{id}~1photos~1{photo_id}/get/responses/200/content/image~1jpeg")
            .is_some()
    );
    assert!(
        spec.pointer("/paths/~1entries~1{id}~1photos~1{photo_id}/get/responses/200/headers/Cache-Control")
            .is_some()
    );
    for (pointer, value) in [
        ("/components/schemas/Entry/properties/created_at/format", "date-time"),
        ("/components/schemas/Entry/properties/observed_at/format", "date-time"),
        (
            "/components/schemas/NewEntry/properties/observed_at/format",
            "date-time",
        ),
        ("/components/schemas/Entry/properties/photos/type", "array"),
        ("/components/schemas/EntryPhoto/properties/id/format", "uuid"),
        ("/paths/~1entries~1{id}/delete/parameters/0/schema/format", "uuid"),
    ] {
        assert_eq!(spec.pointer(pointer).and_then(Value::as_str), Some(value), "{pointer}");
    }
}

fn resolve_schema<'a>(spec: &'a Value, schema: &'a Value) -> &'a Value {
    schema.get("$ref").and_then(Value::as_str).map_or(schema, |reference| {
        spec.pointer(reference.strip_prefix('#').unwrap()).unwrap()
    })
}

fn router(docs_enabled: bool) -> Router {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap();
    let auth = Arc::new(Authenticator::new(AuthConfig::default()).unwrap());
    let config = RouterConfig {
        docs_enabled,
        ..RouterConfig::default()
    };
    let photo_dir = std::env::temp_dir().join(format!("fieldlog-openapi-photos-{}", uuid::Uuid::now_v7()));
    let photos = Arc::new(PhotoStore::local_dir(photo_dir).unwrap());
    build_router(
        AppState::new(pool, auth, photos),
        Arc::new(Telemetry::new().unwrap()),
        &config,
        None,
    )
}

async fn get(app: &Router, path: &str) -> Response {
    app.clone()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn response_text(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 128 * 1024).await.unwrap();
    std::str::from_utf8(&bytes).unwrap().to_owned()
}
