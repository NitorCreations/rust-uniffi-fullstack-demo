//! Direct database checks. Run with `DATABASE_URL` against a database initialized from `backend/schema.sql`.
//! Skip when the Compose service-mode test runner supplies only `FIELDLOG_TEST_BASE_URL`.
//!
//! Entry tests sign in as new accounts through an in-process token issuer,
//! isolating their data from each other and from the seed notes, and delete their accounts at the end.
//! Startup tests use the development account and OS-assigned ports without deleting existing data.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test setup and assertions may panic"
)]

mod support;

use std::env;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use api_types::{
    AccountResponse, ENTRY_SEARCH_MAX_CHARS, Entry, EntryChanges, EntryPage, EntryPageQuery, ErrorResponse,
    NOTE_MAX_CHARS, PHOTO_MAX_BYTES, PHOTO_MAX_DIMENSION, ValidationError,
};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::Response;
use backend::db::MediaId;
use backend::errors::ApiError;
use backend::telemetry::Telemetry;
use backend::{
    AppState, AuthConfig, Authenticator, Config, DEV_ACCOUNT_ID, ObjectKind, PhotoStore, PhotoStoreConfig,
    RouterConfig, Server, ServerError, UploadTimeouts, build_router, db,
};
use fieldlog_service_runtime::ServiceEnvironment;
use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use sqlx::{ConnectOptions as _, PgPool};
use tokio::net::TcpListener;
use tokio::sync::{RwLock, oneshot};
use tokio::time::timeout;
use tower::ServiceExt as _;
use uuid::Uuid;

use self::support::issuer::{TestIssuer, router, signed_in};
use self::support::{MULTIPART_TYPE, entry_body, json_body, multipart_body, write_request};

const RED_JPEG: &[u8] = include_bytes!("fixtures/photos/red.jpg");
const BLUE_JPEG: &[u8] = include_bytes!("fixtures/photos/blue-progressive.jpg");
const TWO_SECOND_CLIP: &[u8] = include_bytes!("../../crates/api-types/tests/fixtures/audio/two-seconds.m4a");
const LONG_CLIP: &[u8] = include_bytes!("../../crates/api-types/tests/fixtures/audio/thirty-one-seconds.m4a");

/// Serializes tests that run maintenance against each other
/// and against tests that spawn a background `Server::run` photo-deletion worker on the shared Postgres database.
/// A maintenance pass drains every due photo deletion with its own photo store.
/// `cargo nextest` runs each test in its own process, so `.config/nextest.toml` puts these tests in one test group.
static PHOTO_DELETION_LOCK: RwLock<()> = RwLock::const_new(());

/// A new account signed in through a test issuer.
struct TestAccount {
    app: Router,
    id: Uuid,
    pool: PgPool,
    _issuer: TestIssuer,
}

impl TestAccount {
    async fn new(pool: &PgPool) -> Self {
        Self::with_config(pool, &test_config()).await
    }

    async fn with_config(pool: &PgPool, config: &RouterConfig) -> Self {
        let issuer = TestIssuer::start().await;
        let app = router(pool, issuer.auth_config(), config);
        let app = signed_in(app, &issuer.token(&Uuid::now_v7().to_string()));
        let me = send_empty(&app, Method::GET, "/me").await;
        assert_eq!(me.status(), StatusCode::OK);
        let id = json_body::<AccountResponse>(me).await.id;
        Self {
            app,
            id,
            pool: pool.clone(),
            _issuer: issuer,
        }
    }

    async fn entries(&self) -> Vec<Entry> {
        db::list_entries(&self.pool, self.id).await.unwrap()
    }

    /// Delete the account and, through the cascade, its entries and photos.
    async fn delete(self) {
        let deleted = sqlx::query!("DELETE FROM accounts WHERE id = $1", self.id)
            .execute(&self.pool)
            .await
            .unwrap();
        assert_eq!(deleted.rows_affected(), 1);
    }
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn server_serves_both_listeners_and_shuts_down() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.read().await;
    let server = Server::bind(server_config(&pool)).await.unwrap();
    let address = server.local_addr().unwrap();
    let admin_address = server.admin_local_addr().unwrap();
    let (stop, stopping) = oneshot::channel::<()>();
    let serving = tokio::spawn(server.run(async move { stopping.await.unwrap() }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    let health = client.get(format!("http://{address}/health")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(health.text().await.unwrap(), "ok");
    let me = client
        .get(format!("http://{address}/me"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<AccountResponse>()
        .await
        .unwrap();
    assert_eq!(me.id, DEV_ACCOUNT_ID);
    let metrics = client
        .get(format!("http://{admin_address}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(metrics.status(), StatusCode::OK);
    assert!(metrics.text().await.unwrap().contains("fieldlog_http_requests_total"));
    let public_metrics = client.get(format!("http://{address}/metrics")).send().await.unwrap();
    assert_eq!(public_metrics.status(), StatusCode::NOT_FOUND);
    for probe in ["ready", "live"] {
        assert_eq!(
            client
                .get(format!("http://{admin_address}/{probe}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .get(format!("http://{address}/{probe}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
    }

    stop.send(()).unwrap();
    timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // Both listeners must be released before run returns.
    let _public = TcpListener::bind(address).await.unwrap();
    let _admin = TcpListener::bind(admin_address).await.unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn readiness_fails_while_signing_keys_are_unavailable_even_with_a_healthy_database() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.read().await;
    let issuer = TestIssuer::start().await;
    issuer.serve_keys_from(None);
    let mut config = server_config(&pool);
    config.auth = issuer.auth_config();
    let server = Server::bind(config).await.unwrap();
    let address = server.local_addr().unwrap();
    let admin_address = server.admin_local_addr().unwrap();
    let (stop, stopping) = oneshot::channel::<()>();
    let serving = tokio::spawn(server.run(async move { stopping.await.unwrap() }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    let health = client.get(format!("http://{address}/health")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    let ready = client
        .get(format!("http://{admin_address}/ready"))
        .send()
        .await
        .unwrap();
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ready.text().await.unwrap(), "");

    stop.send(()).unwrap();
    timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn an_account_holds_at_most_two_writes_but_more_reads_at_once() {
    let Some(pool) = test_pool().await else { return };
    let issuer = TestIssuer::start().await;
    let app = signed_in(
        router(&pool, issuer.auth_config(), &test_config()),
        &issuer.token(&Uuid::now_v7().to_string()),
    );
    // Uploads whose bodies never arrive keep their write slots until they are cancelled.
    let stalled = || {
        let body = Body::from_stream(stream::pending::<Result<Bytes, io::Error>>());
        app.clone()
            .oneshot(write_request(Method::POST, "/entries", Some(MULTIPART_TYPE), body))
    };
    let first = tokio::spawn(stalled());
    let second = tokio::spawn(stalled());

    // A loaded machine may take a while to start both uploads, so wait until a third write is refused.
    let empty = || write_request(Method::POST, "/entries", Some(MULTIPART_TYPE), Body::empty());
    let refused = timeout(Duration::from_secs(10), async {
        loop {
            let status = app.clone().oneshot(empty()).await.unwrap().status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                break;
            }
            assert_eq!(status, StatusCode::BAD_REQUEST);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        refused.is_ok(),
        "a third write was never refused while two uploads stalled"
    );
    assert_eq!(send_empty(&app, Method::GET, "/me").await.status(), StatusCode::OK);
    first.abort();
    second.abort();
    let _ = (first.await, second.await);
    assert_eq!(
        app.clone().oneshot(empty()).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn server_rejects_missing_schema_before_binding() {
    let Some(pool) = test_pool().await else { return };
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = server_config(&pool);
    config.address = occupied.local_addr().unwrap();
    let mut database_url = reqwest::Url::parse(&config.database_url).unwrap();
    database_url
        .query_pairs_mut()
        .append_pair("options[search_path]", "pg_catalog");
    config.database_url = database_url.to_string();

    let result = Server::bind(config).await;
    assert!(
        matches!(&result, Err(ServerError::Schema(_))),
        "expected a schema error, got {:?}",
        result.err()
    );
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn server_reports_occupied_public_and_admin_ports() {
    let Some(pool) = test_pool().await else { return };
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied_address = occupied.local_addr().unwrap();
    for listener in ["public", "admin"] {
        let mut config = server_config(&pool);
        if listener == "public" {
            config.address = occupied_address;
        } else {
            config.admin_address = occupied_address;
        }
        let result = Server::bind(config).await;
        assert!(
            matches!(
                result,
                Err(ServerError::Bind { listener: failed, address, source })
                    if failed == listener && address == occupied_address && source.kind() == io::ErrorKind::AddrInUse
            ),
            "expected an address-in-use error for the {listener} listener"
        );
    }
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn put_validates_before_replacing_and_clears_omitted_or_null_fields() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let location = json!({"latitude": 60.125, "longitude": 24.9375});
    let created = send_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Original", "note": "Original note", "location": location, "request_id": Uuid::now_v7(),
            "observed_at": "2003-06-25T02:05:07Z"}),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    assert_eq!(created.revision, 1);
    assert_eq!(created.observed_at.to_string(), "2003-06-25T02:05:07Z");
    assert!(created.created_at > created.observed_at);
    let id = created.id;
    let path = format!("/entries/{id}");
    let invalid = send_entry(
        app,
        Method::PUT,
        &path,
        &json!({"title": "Rejected edit", "note": "x".repeat(NOTE_MAX_CHARS.saturating_add(1))}),
        None,
    )
    .await;
    let after_invalid = account.entries().await;
    let omitted = send_entry(app, Method::PUT, &path, &json!({"title": "  Edited  "}), None).await;
    let restored = send_entry(
        app,
        Method::PUT,
        &path,
        &json!({"title": "Edited", "note": "  Restored note  ", "location": location}),
        None,
    )
    .await;
    let cleared = send_entry(
        app,
        Method::PUT,
        &path,
        &json!({"title": "Edited", "note": null, "location": null}),
        None,
    )
    .await;

    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error = json_body::<ErrorResponse>(invalid).await;
    assert_eq!(error.error, ValidationError::NoteTooLong.to_string());
    assert_eq!(after_invalid, std::slice::from_ref(&created));

    assert_eq!(restored.status(), StatusCode::OK);
    let restored = json_body::<Entry>(restored).await;
    assert_eq!(restored.location, created.location);
    assert_eq!(restored.note.as_deref(), Some("Restored note"));
    for (response, revision) in [(omitted, 2), (cleared, 4)] {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::ETAG], format!("\"{revision}\""));
        assert_eq!(
            json_body::<Value>(response).await,
            json!({"id": id, "revision": revision, "title": "Edited", "note": null, "created_at": created.created_at, "observed_at": created.observed_at})
        );
    }
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn observation_times_outside_1900_to_now_are_rejected() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let ahead = jiff::Timestamp::now()
        .checked_add(jiff::SignedDuration::from_hours(1))
        .unwrap()
        .to_string();
    for observed_at in ["1899-12-31T23:59:59Z", ahead.as_str()] {
        let response = send_entry(
            &account.app,
            Method::POST,
            "/entries",
            &json!({"title": "Odd clock", "request_id": Uuid::now_v7(), "observed_at": observed_at}),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{observed_at}");
        let error = json_body::<ErrorResponse>(response).await;
        assert_eq!(error.error, ValidationError::InvalidObservedAt.to_string());
    }
    assert_eq!(account.entries().await, Vec::<Entry>::new());

    db::ensure_account(&pool, DEV_ACCOUNT_ID).await.unwrap();
    let mut transaction = pool.begin().await.unwrap();
    let result = sqlx::query(
        "INSERT INTO entries (id, owner_id, title, observed_at) VALUES ($1, $2, 'Too early', '1899-12-31T23:59:59Z')",
    )
    .bind(Uuid::now_v7())
    .bind(DEV_ACCOUNT_ID)
    .execute(&mut *transaction)
    .await;
    transaction.rollback().await.unwrap();
    let error = result.unwrap_err();
    let error = error.as_database_error().expect("expected a Postgres constraint error");
    assert_eq!(error.code().as_deref(), Some("23514"));
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn edits_may_correct_the_observation_time() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let mut ids = Vec::new();
    for (title, observed_at) in [("Older", "2025-01-01T08:00:00Z"), ("Newer", "2025-06-01T08:00:00Z")] {
        let created = send_entry(
            app,
            Method::POST,
            "/entries",
            &json!({"title": title, "observed_at": observed_at}),
            None,
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        ids.push(json_body::<Entry>(created).await.id);
    }
    let older = format!("/entries/{}", ids.first().unwrap());

    let kept = send_entry(app, Method::PUT, &older, &json!({"title": "Older"}), None).await;
    assert_eq!(kept.status(), StatusCode::OK);
    let kept = json_body::<Entry>(kept).await;
    assert_eq!(
        kept.observed_at,
        "2025-01-01T08:00:00Z".parse::<jiff::Timestamp>().unwrap()
    );
    assert_eq!(kept.revision, 2);

    let moved = json!({"title": "Older", "observed_at": "2025-09-01T08:00:00Z"});
    let moved = send_entry(app, Method::PUT, &older, &moved, None).await;
    assert_eq!(moved.status(), StatusCode::OK);
    let moved = json_body::<Entry>(moved).await;
    assert_eq!(
        moved.observed_at,
        "2025-09-01T08:00:00Z".parse::<jiff::Timestamp>().unwrap()
    );
    assert_eq!(moved.revision, 3);
    let later = "/entries?observed_from=2025-08-01T00:00:00Z";
    let page = json_body::<api_types::EntryPage>(send_empty(app, Method::GET, later).await).await;
    let titles: Vec<&str> = page.entries.iter().map(|entry| entry.title.as_str()).collect();
    assert_eq!(titles, ["Older"]);

    for observed_at in ["1899-12-31T23:59:59Z", "2999-01-01T00:00:00Z"] {
        let invalid = json!({"title": "Older", "observed_at": observed_at});
        let response = send_entry(app, Method::PUT, &older, &invalid, None).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{observed_at}");
    }
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn listing_filters_by_text_observation_time_photo_and_location() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let location = json!({"latitude": 60.125, "longitude": 24.9375});
    for (title, note, observed_at, with_location, jpeg) in [
        ("Lichen on rock", None, "2024-05-01T08:00:00Z", true, Some(RED_JPEG)),
        (
            "Heron",
            Some("near the LICHEN bed"),
            "2024-06-15T08:00:00Z",
            false,
            None,
        ),
        ("Moss", None, "2024-07-01T08:00:00Z", true, None),
    ] {
        let mut metadata =
            json!({"title": title, "note": note, "observed_at": observed_at, "request_id": Uuid::now_v7()});
        if with_location {
            metadata["location"] = location.clone();
        }
        let created = send_entry(app, Method::POST, "/entries", &metadata, jpeg).await;
        assert_eq!(created.status(), StatusCode::CREATED);
    }
    let titles = |query: &'static str| async move {
        let response = send_empty(app, Method::GET, &format!("/entries?{query}")).await;
        assert_eq!(response.status(), StatusCode::OK, "{query}");
        let mut titles: Vec<_> = json_body::<EntryPage>(response)
            .await
            .entries
            .into_iter()
            .map(|entry| entry.title)
            .collect();
        titles.sort();
        titles
    };
    assert_eq!(titles("q=lichen").await, ["Heron", "Lichen on rock"]);
    assert_eq!(titles("has_photo=true").await, ["Lichen on rock"]);
    assert_eq!(titles("has_photo=false").await, ["Heron", "Moss"]);
    assert_eq!(titles("has_location=false").await, ["Heron"]);
    assert_eq!(
        titles("observed_from=2024-06-01T00:00:00Z&observed_to=2024-07-01T08:00:00Z").await,
        ["Heron"]
    );
    assert_eq!(titles("q=lichen&has_location=true").await, ["Lichen on rock"]);
    assert_eq!(titles("q=%20%20").await.len(), 3);

    // The web notebook reads every match at once and sorts and pages them itself.
    let other = TestAccount::new(&pool).await;
    let foreign = json!({"title": "Lichen elsewhere", "request_id": Uuid::now_v7()});
    let created = send_entry(&other.app, Method::POST, "/entries", &foreign, None).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let web_titles = |query: EntryPageQuery| {
        let pool = pool.clone();
        async move {
            let mut titles: Vec<_> = db::matching_entries(&pool, account.id, &query)
                .await
                .unwrap()
                .entries
                .into_iter()
                .map(|entry| entry.title)
                .collect();
            titles.sort();
            titles
        }
    };
    let search = |text: &str| EntryPageQuery {
        q: Some(text.to_owned()),
        limit: Some(1),
        ..EntryPageQuery::default()
    };
    assert_eq!(web_titles(search(" lichen ")).await, ["Heron", "Lichen on rock"]);
    assert_eq!(
        web_titles(EntryPageQuery {
            has_location: Some(true),
            ..search("")
        })
        .await,
        ["Lichen on rock", "Moss"]
    );
    assert!(matches!(
        db::matching_entries(
            &pool,
            account.id,
            &search(&"x".repeat(ENTRY_SEARCH_MAX_CHARS.saturating_add(1)))
        )
        .await,
        Err(ApiError::InvalidPage)
    ));
    assert!(
        web_titles(search(&"x".repeat(120))).await.is_empty(),
        "a search of exactly 120 characters is accepted"
    );

    let too_long = "x".repeat(ENTRY_SEARCH_MAX_CHARS.saturating_add(1));
    for query in [
        format!("q={too_long}"),
        "has_photo=maybe".to_owned(),
        "observed_from=yesterday".to_owned(),
    ] {
        let response = send_empty(app, Method::GET, &format!("/entries?{query}")).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn location_constraint_rejects_half_populated_pairs() {
    let Some(pool) = test_pool().await else { return };
    db::ensure_account(&pool, DEV_ACCOUNT_ID).await.unwrap();
    for (latitude, longitude) in [(Some(60.125), None), (None, Some(24.9375))] {
        let mut transaction = pool.begin().await.unwrap();
        let result = sqlx::query!(
            "INSERT INTO entries (id, owner_id, title, latitude, longitude)
             VALUES ($1, $2, 'Pair constraint test', $3, $4)",
            Uuid::now_v7(),
            DEV_ACCOUNT_ID,
            latitude,
            longitude,
        )
        .execute(&mut *transaction)
        .await;
        // Leave no row behind if the schema unexpectedly accepts the insert.
        transaction.rollback().await.unwrap();
        let error = result.unwrap_err();
        let error = error.as_database_error().expect("expected a Postgres constraint error");
        assert_eq!(error.code().as_deref(), Some("23514"));
        assert_eq!(error.constraint(), Some("entries_location_check"));
    }
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn concurrent_create_retries_match_original_draft_and_exact_photo_bytes() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let request_id = Uuid::now_v7();
    let original = json!({"title": "  Note  ", "request_id": request_id});
    let (first, retry) = tokio::join!(
        send_entry(app, Method::POST, "/entries", &original, Some(RED_JPEG)),
        send_multipart(
            app,
            Method::POST,
            "/entries",
            entry_body(&original, Some(RED_JPEG), true)
        ),
    );
    assert_eq!(first.status(), StatusCode::CREATED);
    assert_eq!(retry.status(), StatusCode::CREATED);
    let first = json_body::<Entry>(first).await;
    assert_eq!(first.photos.len(), 1);
    assert_ne!(first.id, request_id);
    assert_eq!(first, json_body::<Entry>(retry).await);
    let path = format!("/entries/{}", first.id);
    let photo_path = photo_url(&first, 0);

    let normalized = json!({"title": "Note", "request_id": request_id});
    for photo in [Some(BLUE_JPEG), None] {
        let response = send_entry(app, Method::POST, "/entries", &normalized, photo).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
    assert_photo(app, &photo_path, Some(RED_JPEG)).await;

    let replaced = send_multipart(
        app,
        Method::PUT,
        &path,
        entry_body(&json!({"title": "Note", "keep_photo_ids": []}), Some(BLUE_JPEG), true),
    )
    .await;
    assert_eq!(replaced.status(), StatusCode::OK);
    let replaced = json_body::<Entry>(replaced).await;
    // A retried create answers with the entry as it is now.
    let retry = send_entry(app, Method::POST, "/entries", &normalized, Some(RED_JPEG)).await;
    assert_eq!(retry.status(), StatusCode::CREATED);
    assert_eq!(json_body::<Entry>(retry).await, replaced);
    let changed = send_entry(app, Method::POST, "/entries", &original, Some(BLUE_JPEG)).await;
    assert_eq!(changed.status(), StatusCode::CONFLICT);
    assert_photo(app, &photo_url(&replaced, 0), Some(BLUE_JPEG)).await;
    assert_photo(app, &photo_path, None).await;
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn exact_create_replay_recovers_when_the_first_response_is_discarded() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let body = entry_body(
        &json!({"title": "Lost response", "request_id": Uuid::now_v7()}),
        Some(RED_JPEG),
        true,
    );

    // Simulate losing the response after the server finishes, before the client observes the status or body.
    drop(send_multipart(app, Method::POST, "/entries", body.clone()).await);
    let committed = account.entries().await;
    let retry = send_multipart(app, Method::POST, "/entries", body).await;
    let entries = account.entries().await;

    assert_eq!(retry.status(), StatusCode::CREATED);
    let confirmed = json_body::<Entry>(retry).await;
    assert_eq!(committed, std::slice::from_ref(&confirmed));
    assert_eq!(entries, std::slice::from_ref(&confirmed));
    assert_photo(app, &photo_url(&confirmed, 0), Some(RED_JPEG)).await;
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn acknowledged_edits_do_not_repeat_or_resurrect_deleted_content() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let create = json!({"title":"original", "request_id":Uuid::now_v7()});
    let entry = json_body::<Entry>(send_entry(app, Method::POST, "/entries", &create, None).await).await;
    let path = format!("/entries/{}", entry.id);
    let edit = json!({"title":"edit", "keep_photo_ids":[], "request_id":Uuid::now_v7()});
    let body = entry_body(&edit, Some(RED_JPEG), false);
    let (first, retry) = tokio::join!(
        send_update(app, &path, body.clone(), Some("\"1\"")),
        send_update(app, &path, body.clone(), Some("\"1\""))
    );
    assert_eq!(json_body::<Entry>(first).await.revision, 2);
    assert_eq!(json_body::<Entry>(retry).await.revision, 2);
    for (payload, precondition) in [
        (body.clone(), "*"),
        (entry_body(&edit, Some(BLUE_JPEG), false), "\"1\""),
    ] {
        assert_eq!(
            send_update(app, &path, payload, Some(precondition)).await.status(),
            StatusCode::CONFLICT
        );
    }
    let latest = json_body::<Entry>(
        send_entry(
            app,
            Method::PUT,
            &path,
            &json!({"title":"later", "keep_photo_ids":[]}),
            None,
        )
        .await,
    )
    .await;
    assert_eq!(latest.revision, 3);
    assert_eq!(
        json_body::<Entry>(send_update(app, &path, body.clone(), Some("\"1\"")).await).await,
        latest
    );
    assert_eq!(
        send_empty(app, Method::DELETE, &path).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send_update(app, &path, body, Some("\"1\"")).await.status(),
        StatusCode::GONE
    );
    assert_eq!(
        send_entry(app, Method::POST, "/entries", &create, None).await.status(),
        StatusCode::GONE
    );
    assert_eq!(account.entries().await, []);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn expired_and_invalid_mutations_cannot_start_even_without_existing_receipts() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    for (key, status) in [
        ("00000000-0000-7000-8000-000000000000", StatusCode::GONE),
        ("ffffffff-ffff-7000-8000-000000000000", StatusCode::UNPROCESSABLE_ENTITY),
        ("00000000-0000-4000-8000-000000000000", StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let draft = json!({"title":"not admitted", "request_id":key});
        assert_eq!(
            send_entry(&account.app, Method::POST, "/entries", &draft, None)
                .await
                .status(),
            status
        );
        let path = format!("/entries/{}", Uuid::now_v7());
        assert_eq!(
            send_entry(&account.app, Method::PUT, &path, &draft, None)
                .await
                .status(),
            status
        );
    }
    assert_eq!(account.entries().await, []);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn photo_edits_list_and_cascade_delete() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let missing = format!("/entries/{}", Uuid::now_v7());
    let replacement = json!({"title": "Edited", "keep_photo_ids": []});
    assert_eq!(
        send_entry(app, Method::PUT, &missing, &replacement, Some(RED_JPEG))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_photo(app, &format!("{missing}/photos/{}", Uuid::now_v7()), None).await;
    let created = send_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Note", "request_id": Uuid::now_v7()}),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Value>(created).await;
    assert!(created.get("photos").is_none());
    let id = created.get("id").and_then(Value::as_str).unwrap().to_owned();
    let path = format!("/entries/{id}");
    assert_photo(app, &format!("{path}/photos/{}", Uuid::now_v7()), None).await;

    let replaced = json_body::<Entry>(send_entry(app, Method::PUT, &path, &replacement, Some(RED_JPEG)).await).await;
    let photo = replaced.photos.first().unwrap().id;
    let photo_path = format!("{path}/photos/{photo}");
    let photos = json!([{"id": photo, "byte_size": RED_JPEG.len()}]);
    for edit in [
        &json!({"title": "Kept"}),
        &json!({"title": "Explicit", "keep_photo_ids": [photo]}),
    ] {
        let response = send_entry(app, Method::PUT, &path, edit, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let entry = json_body::<Value>(response).await;
        assert_eq!(entry.get("created_at"), created.get("created_at"));
        assert_eq!(entry.get("observed_at"), created.get("created_at"));
        assert_eq!(entry.get("photos"), Some(&photos));
        assert_photo(app, &format!("{path}/photos/{photo}"), Some(RED_JPEG)).await;
    }
    let page = json_body::<Value>(send_empty(app, Method::GET, "/entries").await).await;
    let expected = json!({
        "id": id, "revision": 4, "title": "Explicit", "note": null,
        "created_at": created.get("created_at"), "observed_at": created.get("observed_at"), "photos": photos,
    });
    assert_eq!(page, json!({"entries": [expected], "next_cursor": null}));
    let single = send_empty(app, Method::GET, &path).await;
    assert_eq!(single.headers()[header::ETAG], "\"4\"");
    assert_eq!(json_body::<Value>(single).await, expected);

    for _ in 0..2 {
        let response = send_entry(
            app,
            Method::PUT,
            &path,
            &json!({"title": "Edited", "keep_photo_ids": []}),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(json_body::<Value>(response).await.get("photos").is_none());
        assert_photo(app, &photo_path, None).await;
    }
    let readded = send_entry(app, Method::PUT, &path, &replacement, Some(RED_JPEG)).await;
    assert_eq!(readded.status(), StatusCode::OK);
    let readded = json_body::<Entry>(readded).await;
    let photo_path = photo_url(&readded, 0);
    assert_photo(app, &photo_path, Some(RED_JPEG)).await;
    assert_eq!(
        send_empty(app, Method::DELETE, &path).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_photo(app, &photo_path, None).await;
    assert_eq!(
        send_empty(app, Method::GET, &path).await.status(),
        StatusCode::NOT_FOUND
    );
    let id = id.parse().unwrap();
    assert!(
        db::get_entry_object_ref(
            &pool,
            account.id,
            id,
            MediaId::Photo(readded.photos.first().unwrap().id)
        )
        .await
        .unwrap()
        .is_none()
    );
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn audio_clips_are_added_kept_replaced_removed_and_served_in_ranges() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_audio_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Song thrush"}),
        TWO_SECOND_CLIP,
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    let clip = created.audio.unwrap();
    assert_eq!(clip.byte_size as usize, TWO_SECOND_CLIP.len());
    assert!((2000..2100).contains(&clip.duration_ms), "{clip:?}");
    let path = format!("/entries/{}", created.id);
    let clip_path = audio_url(&created);
    assert_audio(app, &clip_path, Some(TWO_SECOND_CLIP)).await;

    let mut ranged = Request::builder().uri(&clip_path).body(Body::empty()).unwrap();
    ranged
        .headers_mut()
        .insert(header::RANGE, HeaderValue::from_static("bytes=0-11"));
    let ranged = app.clone().oneshot(ranged).await.unwrap();
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        ranged.headers()[header::CONTENT_RANGE],
        format!("bytes 0-11/{}", TWO_SECOND_CLIP.len()).as_str()
    );
    assert_eq!(
        to_bytes(ranged.into_body(), usize::MAX).await.unwrap(),
        TWO_SECOND_CLIP.get(..12).unwrap()
    );

    for kept in [
        json!({"title": "Kept"}),
        json!({"title": "Kept again", "keep_audio": true}),
    ] {
        let response = send_entry(app, Method::PUT, &path, &kept, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(json_body::<Entry>(response).await.audio, Some(clip));
    }

    let replaced = send_audio_entry(app, Method::PUT, &path, &json!({"title": "Replaced"}), TWO_SECOND_CLIP).await;
    assert_eq!(replaced.status(), StatusCode::OK);
    let replaced = json_body::<Entry>(replaced).await;
    assert_ne!(replaced.audio.unwrap().id, clip.id);
    assert_audio(app, &clip_path, None).await;
    assert_audio(app, &audio_url(&replaced), Some(TWO_SECOND_CLIP)).await;

    let removed = send_entry(
        app,
        Method::PUT,
        &path,
        &json!({"title": "Removed", "keep_audio": false}),
        None,
    )
    .await;
    assert_eq!(removed.status(), StatusCode::OK);
    let removed = json_body::<Value>(removed).await;
    assert!(removed.get("audio").is_none());
    assert_audio(app, &audio_url(&replaced), None).await;

    let readded = send_audio_entry(app, Method::PUT, &path, &json!({"title": "Readded"}), TWO_SECOND_CLIP).await;
    let readded = json_body::<Entry>(readded).await;
    assert_eq!(
        send_empty(app, Method::DELETE, &path).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_audio(app, &audio_url(&readded), None).await;
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn invalid_audio_requests_leave_notes_unchanged() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let metadata = json!({"title": "Wren"});
    let metadata_json = metadata.to_string();
    let metadata_part = ("metadata", Some("application/json"), metadata_json.as_bytes());
    for (body, status) in [
        (
            multipart_body(&[metadata_part, ("audio", Some("audio/mp4"), LONG_CLIP)]),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            multipart_body(&[metadata_part, ("audio", Some("audio/mp4"), RED_JPEG)]),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            multipart_body(&[metadata_part, ("audio", Some("audio/webm"), TWO_SECOND_CLIP)]),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            multipart_body(&[
                metadata_part,
                ("audio", Some("audio/mp4"), TWO_SECOND_CLIP),
                ("audio", Some("audio/mp4"), TWO_SECOND_CLIP),
            ]),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(
            send_multipart(app, Method::POST, "/entries", body).await.status(),
            status
        );
    }
    assert_eq!(account.entries().await, Vec::new());

    // A retry must repeat the exact clip, so a different clip under the same request ID conflicts.
    let request_id = Uuid::now_v7();
    let draft = json!({"title": "Wren", "request_id": request_id});
    let created = send_audio_entry(app, Method::POST, "/entries", &draft, TWO_SECOND_CLIP).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let replayed = send_audio_entry(app, Method::POST, "/entries", &draft, TWO_SECOND_CLIP).await;
    assert_eq!(replayed.status(), StatusCode::CREATED);
    assert_eq!(
        send_entry(app, Method::POST, "/entries", &draft, None).await.status(),
        StatusCode::CONFLICT
    );
    // A photo in place of the clip is a different mutation.
    let as_photo = multipart_body(&[
        ("metadata", Some("application/json"), draft.to_string().as_bytes()),
        ("photo", Some("image/jpeg"), RED_JPEG),
    ]);
    assert_eq!(
        send_multipart(app, Method::POST, "/entries", as_photo).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(account.entries().await.len(), 1);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn export_downloads_the_accounts_notes_in_each_format() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let other = TestAccount::new(&pool).await;
    let app = &account.app;
    let metadata = json!({"title": "Heron", "location": {"latitude": 60.17, "longitude": 24.94}, "tags": ["birds"]});
    assert_eq!(
        send_entry(app, Method::POST, "/entries", &metadata, None)
            .await
            .status(),
        StatusCode::CREATED
    );
    let hidden = json!({"title": "Other account"});
    assert_eq!(
        send_entry(&other.app, Method::POST, "/entries", &hidden, None)
            .await
            .status(),
        StatusCode::CREATED
    );

    let response = send_empty(app, Method::GET, "/entries/export?format=geojson").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/geo+json");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        "attachment; filename=\"fieldlog-notes.geojson\""
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let collection: Value = serde_json::from_slice(&body).unwrap();
    let features = collection["features"].as_array().unwrap();
    assert_eq!(features.len(), 1);
    assert_eq!(
        features.first().unwrap()["geometry"]["coordinates"],
        json!([24.94, 60.17])
    );
    assert_eq!(features.first().unwrap()["properties"]["tags"], json!(["birds"]));

    let gpx = send_empty(app, Method::GET, "/entries/export?format=gpx").await;
    assert_eq!(gpx.headers()[header::CONTENT_TYPE], "application/gpx+xml");
    let csv = send_empty(app, Method::GET, "/entries/export?format=csv").await;
    let csv = String::from_utf8(to_bytes(csv.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert_eq!(csv.lines().count(), 2);
    assert!(!csv.contains("Other account"));
    for path in [
        "/entries/export",
        "/entries/export?format=kml",
        "/entries/export?format=csv&extra=1",
    ] {
        assert_eq!(
            send_empty(app, Method::GET, path).await.status(),
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
    account.delete().await;
    other.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn tags_are_normalized_filtered_and_replaced_on_edit() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Heron", "tags": [" Birds ", "LAKE", "birds"]}),
        None,
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    assert_eq!(created.tags, ["birds", "lake"]);
    let untagged = send_entry(app, Method::POST, "/entries", &json!({"title": "Moss"}), None).await;
    assert_eq!(untagged.status(), StatusCode::CREATED);

    let tagged = json_body::<api_types::EntryPage>(send_empty(app, Method::GET, "/entries?tag=Birds").await).await;
    assert_eq!(tagged.entries, std::slice::from_ref(&created));
    assert_eq!(
        send_empty(app, Method::GET, "/entries?tag=a,b").await.status(),
        StatusCode::BAD_REQUEST
    );

    let path = format!("/entries/{}", created.id);
    for (tags, expected) in [
        (json!(["a,b"]), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!((0..=10).map(|index| format!("tag{index}")).collect::<Vec<_>>()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = send_entry(app, Method::PUT, &path, &json!({"title": "Heron", "tags": tags}), None).await;
        assert_eq!(response.status(), expected);
    }
    let cleared = send_entry(app, Method::PUT, &path, &json!({"title": "Heron"}), None).await;
    assert_eq!(cleared.status(), StatusCode::OK);
    let cleared = json_body::<Value>(cleared).await;
    assert!(cleared.get("tags").is_none());
    assert_eq!(
        json_body::<api_types::EntryPage>(send_empty(app, Method::GET, "/entries?tag=birds").await)
            .await
            .entries,
        []
    );
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn photo_lists_keep_their_order_and_limit() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let request_id = Uuid::now_v7();
    let metadata = json!({"title": "Lichens", "request_id": request_id});
    let metadata_json = metadata.to_string();
    let parts = |jpegs: &[&'static [u8]]| {
        let mut parts = vec![("metadata", Some("application/json"), metadata_json.as_bytes())];
        parts.extend(jpegs.iter().map(|jpeg| ("photo", Some("image/jpeg"), *jpeg)));
        multipart_body(&parts)
    };
    let created = send_multipart(app, Method::POST, "/entries", parts(&[RED_JPEG, BLUE_JPEG, RED_JPEG])).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    let ids: Vec<Uuid> = created.photos.iter().map(|photo| photo.id).collect();
    let [red, blue, second_red] = ids.as_slice() else {
        panic!("expected three photos, got {ids:?}");
    };
    let path = format!("/entries/{}", created.id);
    for (id, jpeg) in [(red, RED_JPEG), (blue, BLUE_JPEG), (second_red, RED_JPEG)] {
        assert_photo(app, &format!("{path}/photos/{id}"), Some(jpeg)).await;
    }
    assert_photo(app, &format!("{path}/photos/{}", Uuid::now_v7()), None).await;
    // The receipt covers the photos in order, so the same photos in another order are a different create.
    let reordered = send_multipart(app, Method::POST, "/entries", parts(&[BLUE_JPEG, RED_JPEG, RED_JPEG])).await;
    assert_eq!(reordered.status(), StatusCode::CONFLICT);

    // Kept photos come first in the listed order, followed by the new parts in theirs.
    let edit = json!({"title": "Lichens", "keep_photo_ids": [second_red, blue]});
    let edit_json = edit.to_string();
    let edited = send_multipart(
        app,
        Method::PUT,
        &path,
        multipart_body(&[
            ("metadata", Some("application/json"), edit_json.as_bytes()),
            ("photo", Some("image/jpeg"), BLUE_JPEG),
            ("photo", Some("image/jpeg"), RED_JPEG),
        ]),
    )
    .await;
    assert_eq!(edited.status(), StatusCode::OK);
    let edited = json_body::<Entry>(edited).await;
    assert_eq!(edited.photos.len(), 4);
    assert_eq!(
        edited
            .photos
            .get(..2)
            .unwrap()
            .iter()
            .map(|photo| photo.id)
            .collect::<Vec<_>>(),
        [*second_red, *blue]
    );
    assert_photo(app, &format!("{path}/photos/{red}"), None).await;
    assert_photo(app, &photo_url(&edited, 0), Some(RED_JPEG)).await;

    for (rejected, jpeg) in [
        (json!({"title": "Fifth"}), Some(RED_JPEG)),
        (json!({"title": "Unknown", "keep_photo_ids": [red]}), None),
    ] {
        let response = send_entry(app, Method::PUT, &path, &rejected, jpeg).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    let unchanged = json_body::<Entry>(send_empty(app, Method::GET, &path).await).await;
    assert_eq!(unchanged, edited);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn invalid_photo_requests_leave_notes_and_photos_unchanged() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Original", "request_id": Uuid::now_v7()}),
        Some(RED_JPEG),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    let path = format!("/entries/{}", created.id);

    let post = json!({"title": "Rejected", "request_id": Uuid::now_v7()});
    let put = json!({"title": "Rejected edit", "keep_photo_ids": []});
    for (label, invalid, expected) in invalid_photos() {
        for (method, path, body) in [(Method::POST, "/entries", &post), (Method::PUT, path.as_str(), &put)] {
            let response = send_entry(app, method, path, body, Some(&invalid)).await;
            assert_eq!(response.status(), expected, "{label}");
            assert_ne!(json_body::<ErrorResponse>(response).await.error, "", "{label}");
        }
    }
    assert_eq!(account.entries().await, std::slice::from_ref(&created));
    assert_photo(app, &photo_url(&created, 0), Some(RED_JPEG)).await;
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn interrupted_uploads_do_not_create_or_modify_entries() {
    let Some(pool) = test_pool().await else { return };
    let config = RouterConfig {
        upload_timeouts: UploadTimeouts {
            total: Duration::from_secs(5),
            idle: Duration::from_millis(100),
        },
        ..test_config()
    };
    let account = TestAccount::with_config(&pool, &config).await;
    let app = &account.app;
    let created = send_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Original", "request_id": Uuid::now_v7()}),
        Some(RED_JPEG),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    let path = format!("/entries/{}", created.id);

    let post = json!({"title": "Rejected create", "request_id": Uuid::now_v7()});
    let put = json!({"title": "Rejected edit", "keep_photo_ids": []});
    let mut failures = Vec::new();
    for (method, path, metadata) in [(Method::POST, "/entries", &post), (Method::PUT, path.as_str(), &put)] {
        // A closing MIME boundary is not the end of the transport. Don't commit before a clean body EOF.
        let prefix = Bytes::from(entry_body(metadata, Some(BLUE_JPEG), true));
        let incomplete = stream::iter([Ok::<_, io::Error>(prefix.clone())]);
        let stalled = Body::from_stream(incomplete.chain(stream::pending()));
        let broken = Body::from_stream(stream::iter([Ok(prefix), Err(io::Error::other("client disconnected"))]));
        for (body, expected) in [
            (stalled, StatusCode::REQUEST_TIMEOUT),
            (broken, StatusCode::BAD_REQUEST),
        ] {
            let response = send_multipart(app, method.clone(), path, body).await;
            failures.push((method.clone(), response, expected));
        }
    }

    for (method, response, expected) in failures {
        assert_eq!(response.status(), expected, "{method}");
        assert_ne!(json_body::<ErrorResponse>(response).await.error, "", "{method}");
    }
    assert_eq!(account.entries().await, std::slice::from_ref(&created));
    assert_photo(app, &photo_url(&created, 0), Some(RED_JPEG)).await;
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn processing_timeout_after_a_complete_upload_returns_503() {
    let Some(pool) = test_pool().await else { return };
    db::ensure_account(&pool, DEV_ACCOUNT_ID).await.unwrap();
    let blocked_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let connection = blocked_pool.acquire().await.unwrap();
    // The development account authenticates without a query, so only the write waits for the pool.
    let auth = AuthConfig {
        oidc: None,
        dev_anonymous: true,
    };
    let config = RouterConfig {
        request_timeout: Duration::from_millis(100),
        ..RouterConfig::default()
    };
    let app = router(&blocked_pool, auth, &config);
    let request_id = Uuid::now_v7();
    let response = send_entry(
        &app,
        Method::POST,
        "/entries",
        &json!({"title": "Timed out", "request_id": request_id}),
        None,
    )
    .await;
    drop(connection);
    let saved = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM mutation_receipts WHERE owner_id = $1 AND request_id = $2"#,
        DEV_ACCOUNT_ID,
        request_id,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(saved, 0);
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_ne!(json_body::<ErrorResponse>(response).await.error, "");
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn concurrent_creates_share_one_quota_slot_and_replay_without_consuming_more() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    sqlx::query!(
        "INSERT INTO entries (id, owner_id, title) SELECT uuidv7(), $1, 'seed' FROM generate_series(2, $2::int)",
        account.id,
        i32::from(api_types::ACCOUNT_ENTRY_LIMIT)
    )
    .execute(&pool)
    .await
    .unwrap();
    let one = json!({"title":"one", "request_id": Uuid::now_v7()});
    let two = json!({"title":"two", "request_id": Uuid::now_v7()});
    let post = |body| send_entry(&account.app, Method::POST, "/entries", body, None);
    let (a, b) = tokio::join!(post(&one), post(&two));
    let (admitted, refused, response, rejected) = if a.status() == StatusCode::CREATED {
        (&one, &two, a, b)
    } else {
        (&two, &one, b, a)
    };
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(rejected.status(), StatusCode::INSUFFICIENT_STORAGE);
    let saved = json_body::<Entry>(response).await;
    assert_eq!(json_body::<Entry>(post(admitted).await).await, saved);
    assert_eq!(
        send_empty(&account.app, Method::DELETE, &format!("/entries/{}", saved.id))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(post(refused).await.status(), StatusCode::CREATED);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn receipt_quota_does_not_block_identical_replay_or_entry_deletion() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let draft = json!({"title":"receipt", "request_id":Uuid::now_v7()});
    let entry = json_body::<Entry>(send_entry(&account.app, Method::POST, "/entries", &draft, None).await).await;
    sqlx::query!("INSERT INTO mutation_receipts (owner_id, request_id, entry_id, digest) SELECT $1, uuidv7(), $2, decode(repeat('00',32),'hex') FROM generate_series(2,$3::bigint)", account.id, entry.id, api_types::ACCOUNT_RECEIPT_LIMIT).execute(&pool).await.unwrap();
    let other = json!({"title":"over quota", "request_id":Uuid::now_v7()});
    assert_eq!(
        send_entry(&account.app, Method::POST, "/entries", &other, None)
            .await
            .status(),
        StatusCode::INSUFFICIENT_STORAGE
    );
    assert_eq!(
        json_body::<Entry>(send_entry(&account.app, Method::POST, "/entries", &draft, None).await).await,
        entry
    );
    assert_eq!(
        db::delete_entry(&pool, account.id, entry.id, None).await.unwrap(),
        db::DeleteOutcome::Deleted
    );
    assert_eq!(
        send_entry(&account.app, Method::POST, "/entries", &draft, None)
            .await
            .status(),
        StatusCode::GONE
    );
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn tied_pages_survive_boundary_deletion_and_reject_other_owners_cursor() {
    let Some(pool) = test_pool().await else { return };
    let owner = TestAccount::new(&pool).await;
    let other = TestAccount::new(&pool).await;
    let mut ids = sqlx::query_scalar!(
        "INSERT INTO entries (id, owner_id, title) SELECT uuidv7(), $1, 'tied' FROM generate_series(1, 4) RETURNING id",
        owner.id
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let first = json_body::<api_types::EntryPage>(send_empty(&owner.app, Method::GET, "/entries?limit=2").await).await;
    assert_eq!(
        first.entries.iter().map(|e| e.id).collect::<Vec<_>>(),
        ids.get(..2).unwrap()
    );
    db::delete_entry(&pool, owner.id, first.entries.last().unwrap().id, None)
        .await
        .unwrap();
    let next = format!("/entries?limit=2&cursor={}", first.next_cursor.unwrap());
    let second = json_body::<api_types::EntryPage>(send_empty(&owner.app, Method::GET, &next).await).await;
    assert_eq!(
        second.entries.iter().map(|e| e.id).collect::<Vec<_>>(),
        ids.get(2..).unwrap()
    );
    assert_eq!(second.next_cursor, None);
    for path in [
        &next,
        "/entries?limit=0",
        "/entries?limit=51",
        "/entries?cursor=invalid",
    ] {
        assert_eq!(
            send_empty(&other.app, Method::GET, path).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    owner.delete().await;
    other.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn deletes_with_if_match_only_remove_that_revision() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_entry(app, Method::POST, "/entries", &json!({"title": "Heron"}), None).await;
    let path = format!("/entries/{}", json_body::<Entry>(created).await.id);
    assert_eq!(
        send_entry(app, Method::PUT, &path, &json!({"title": "Grey heron"}), None)
            .await
            .status(),
        StatusCode::OK
    );
    let delete = |if_match: &'static str| {
        let request = Request::builder()
            .method(Method::DELETE)
            .uri(&path)
            .header(header::IF_MATCH, if_match)
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request)
    };
    let stale = delete("\"1\"").await.unwrap();
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    assert_eq!(stale.headers()[header::ETAG], "\"2\"");
    assert_eq!(delete("one").await.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(delete("\"2\"").await.unwrap().status(), StatusCode::NO_CONTENT);
    assert_eq!(delete("\"2\"").await.unwrap().status(), StatusCode::NOT_FOUND);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn accounts_only_see_and_change_their_own_entries() {
    let Some(pool) = test_pool().await else { return };
    let owner = TestAccount::new(&pool).await;
    let other = TestAccount::new(&pool).await;
    assert_ne!(owner.id, other.id);
    let request_id = Uuid::now_v7();
    let draft = json!({"title": "Private", "request_id": request_id});
    let created = send_entry(&owner.app, Method::POST, "/entries", &draft, Some(RED_JPEG)).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created = json_body::<Entry>(created).await;
    let path = format!("/entries/{}", created.id);

    let listed = json_body::<api_types::EntryPage>(send_empty(&other.app, Method::GET, "/entries").await)
        .await
        .entries;
    assert_eq!(listed, []);
    for (method, path) in [
        (Method::GET, path.clone()),
        (Method::GET, photo_url(&created, 0)),
        (Method::DELETE, path.clone()),
    ] {
        let response = send_empty(&other.app, method.clone(), &path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
    }
    let edit = send_entry(&other.app, Method::PUT, &path, &json!({"title": "Hijacked"}), None).await;
    assert_eq!(edit.status(), StatusCode::NOT_FOUND);

    // Request IDs are scoped to the account, so reusing one creates a separate entry.
    let reused = send_entry(&other.app, Method::POST, "/entries", &draft, None).await;
    assert_eq!(reused.status(), StatusCode::CREATED);
    assert_ne!(json_body::<Entry>(reused).await.id, created.id);

    assert_eq!(owner.entries().await, std::slice::from_ref(&created));
    assert_photo(&owner.app, &photo_url(&created, 0), Some(RED_JPEG)).await;
    owner.delete().await;
    other.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn the_same_identity_always_resolves_to_the_same_account() {
    let Some(pool) = test_pool().await else { return };
    let issuer = TestIssuer::start().await;
    let subject = Uuid::now_v7().to_string();
    let app = router(&pool, issuer.auth_config(), &test_config());
    let requests = (0..8).map(|_| {
        let app = signed_in(app.clone(), &issuer.token(&subject));
        async move {
            json_body::<AccountResponse>(send_empty(&app, Method::GET, "/me").await)
                .await
                .id
        }
    });
    let ids = futures_util::future::join_all(requests).await;
    let first = *ids.first().unwrap();
    assert!(ids.iter().all(|id| *id == first), "{ids:?}");
    let linked = db::account_for_identity(&pool, &issuer.issuer, &subject).await.unwrap();
    assert_eq!(linked, Some(first));
    sqlx::query!("DELETE FROM accounts WHERE id = $1", first)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn deleting_an_account_tombstones_identity_and_preserves_receipt_status() {
    let Some(pool) = test_pool().await else { return };
    let issuer = TestIssuer::start().await;
    let auth = Authenticator::new(issuer.auth_config()).unwrap();
    let photo_dir = tempfile::tempdir().unwrap();
    let photos = Arc::new(PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let state = AppState::new(pool.clone(), Arc::new(auth), photos);
    let app = build_router(state, Arc::new(Telemetry::new().unwrap()), &test_config(), None);
    let subject = Uuid::now_v7().to_string();
    let token = issuer.token(&subject);
    let signed_in_app = signed_in(app.clone(), &token);
    let account = json_body::<AccountResponse>(send_empty(&signed_in_app, Method::GET, "/me").await).await;
    let draft = json!({"title": "Delete me", "request_id": Uuid::now_v7()});
    let created = send_entry(&signed_in_app, Method::POST, "/entries", &draft, Some(RED_JPEG)).await;
    assert_eq!(created.status(), StatusCode::CREATED);

    let anonymous = send_empty(&app, Method::DELETE, "/account").await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let receipt = Uuid::new_v4();
    let now = jsonwebtoken::get_current_timestamp();
    let proof = json!({"iss": issuer.issuer, "sub": subject, "aud": "fieldlog-ios", "azp": "fieldlog-ios", "typ": "ID", "nonce": "test", "exp": now.saturating_add(300), "auth_time": now});
    let remove = |proof: &str| deletion_request(Method::DELETE, receipt, Some(proof));
    let status = || deletion_request(Method::POST, receipt, None);
    let payload = issuer.sign(&proof);
    assert_eq!(
        app.clone().oneshot(status()).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    check_deletion_authorization(&issuer, &subject, &app, &signed_in_app, &proof, receipt).await;
    let committed = signed_in_app.clone().oneshot(remove(&payload)).await.unwrap();
    assert_eq!(committed.status(), StatusCode::OK);
    assert_eq!(json_body::<Value>(committed).await, json!({"provider_pending": false}));
    let polled = app.clone().oneshot(status()).await.unwrap();
    assert_eq!(json_body::<Value>(polled).await, json!({"provider_pending": false}));
    // A device may next check its receipt well after the browser cookie would have expired.
    assert!(
        sqlx::query_scalar!(
            r#"SELECT expires_at IS NULL AS "durable!" FROM web_deletion_receipts WHERE issuer=$1 AND subject=$2"#,
            issuer.issuer,
            subject
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    check_deleted_data(&pool, account.id).await;
    check_stale_link(&pool, &issuer, &subject, signed_in_app, remove(&payload)).await;
    sqlx::query!(
        "UPDATE web_deletion_receipts SET expires_at = now() WHERE issuer = $1 AND subject = $2",
        issuer.issuer,
        subject
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(app.oneshot(status()).await.unwrap().status(), StatusCode::NOT_FOUND);
}

async fn check_deletion_authorization(
    issuer: &TestIssuer,
    subject: &str,
    app: &Router,
    signed_in_app: &Router,
    proof: &Value,
    receipt: Uuid,
) {
    let now = jsonwebtoken::get_current_timestamp();
    let remove = |proof: &str| deletion_request(Method::DELETE, receipt, Some(proof));
    let payload = issuer.sign(proof);
    assert_eq!(
        signed_in_app
            .clone()
            .oneshot(deletion_request(Method::DELETE, receipt, None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    for (field, value) in [
        ("auth_time", json!(now.saturating_sub(301))),
        ("auth_time", json!(now.saturating_add(45))),
        ("auth_time", Value::Null),
        ("exp", json!(now.saturating_sub(60))),
        ("sub", json!("someone else")),
        ("aud", json!("other-client")),
        ("typ", json!("Bearer")),
    ] {
        let mut rejected = proof.clone();
        *rejected.get_mut(field).unwrap() = value;
        assert_eq!(
            signed_in_app
                .clone()
                .oneshot(remove(&issuer.sign(&rejected)))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED,
            "{field}"
        );
    }
    let mut expired = issuer.claims(subject);
    *expired.get_mut("exp").unwrap() = json!(now.saturating_sub(60));
    assert_eq!(
        signed_in(app.clone(), &issuer.sign(&expired))
            .oneshot(remove(&payload))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn reseeding_skips_deleted_seed_identity_and_notes() {
    let Some(pool) = test_pool().await else { return };
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql("CREATE SCHEMA fieldlog_reseed_test; SET LOCAL search_path TO fieldlog_reseed_test")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../schema.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    // Execute the same seed body as psql, binding the actual fixture identity in this transaction.
    sqlx::raw_sql("SET LOCAL fieldlog.seed_issuer = 'https://issuer.example.invalid'; SET LOCAL fieldlog.seed_subject = '1000001'")
        .execute(&mut *tx).await.unwrap();
    let script = include_str!("../../scripts/seed-db.sql");
    let seed = script.get(script.find("DO $seed$").unwrap()..).unwrap();
    sqlx::raw_sql(seed).execute(&mut *tx).await.unwrap();
    assert_eq!(
        sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM entries"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        6
    );
    sqlx::query!("INSERT INTO deleted_identities (issuer, subject) SELECT issuer, subject FROM account_identities")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query!("DELETE FROM accounts WHERE id = $1", DEV_ACCOUNT_ID)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql(seed).execute(&mut *tx).await.unwrap();
    assert_eq!(
        sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM account_identities"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM entries"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap(),
        0
    );
    tx.rollback().await.unwrap();
}

async fn check_deleted_data(pool: &PgPool, account: Uuid) {
    let remaining = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM entries WHERE owner_id = $1"#,
        account
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
    let accounts = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM accounts WHERE id = $1"#, account)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(accounts, 0);
}

async fn check_stale_link(
    pool: &PgPool,
    issuer: &TestIssuer,
    subject: &str,
    signed_in_app: Router,
    remove: Request<Body>,
) {
    // Simulate an incorrect restored link. A's still-valid credentials cannot see or delete B.
    let other = TestAccount::new(pool).await;
    sqlx::query!(
        "INSERT INTO account_identities (issuer, subject, account_id) VALUES ($1, $2, $3)",
        issuer.issuer,
        subject,
        other.id
    )
    .execute(pool)
    .await
    .unwrap();
    for path in ["/me", "/entries"] {
        assert_eq!(
            send_empty(&signed_in_app, Method::GET, path).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        signed_in_app.oneshot(remove).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_empty(&other.app, Method::GET, "/me").await.status(),
        StatusCode::OK
    );
    other.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn updates_require_the_current_revision() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_entry(app, Method::POST, "/entries", &json!({"title": "v1"}), None).await;
    let created = json_body::<Entry>(created).await;
    let path = format!("/entries/{}", created.id);
    let edit = |title: &str| entry_body(&json!({"title": title}), None, false);

    let missing = send_update(app, &path, edit("no precondition"), None).await;
    assert_eq!(missing.status(), StatusCode::PRECONDITION_REQUIRED);
    let malformed = send_update(app, &path, edit("weak"), Some("W/\"1\"")).await;
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);

    let updated = send_update(app, &path, edit("v2"), Some("\"1\"")).await;
    assert_eq!(updated.status(), StatusCode::OK);
    assert_eq!(updated.headers()[header::ETAG], "\"2\"");
    assert_eq!(json_body::<Entry>(updated).await.revision, 2);

    let stale = send_update(app, &path, edit("lost update"), Some("\"1\"")).await;
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    assert_eq!(stale.headers()[header::ETAG], "\"2\"");
    let current = json_body::<api_types::EntryPage>(send_empty(app, Method::GET, "/entries").await)
        .await
        .entries;
    assert_eq!(current.first().map(|entry| entry.title.as_str()), Some("v2"));

    let overwritten = send_update(app, &path, edit("v3"), Some("*")).await;
    assert_eq!(json_body::<Entry>(overwritten).await.revision, 3);
    let missing_entry = format!("/entries/{}", Uuid::now_v7());
    let response = send_update(app, &missing_entry, edit("gone"), Some("\"1\"")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    account.delete().await;
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn unchanged_entries_answer_conditional_reads_with_304() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_entry(app, Method::POST, "/entries", &json!({"title": "v1"}), None).await;
    let path = format!("/entries/{}", json_body::<Entry>(created).await.id);
    let read = |if_none_match: &'static str| {
        let request = Request::builder()
            .uri(path.as_str())
            .header(header::IF_NONE_MATCH, if_none_match)
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request)
    };

    for current in ["\"1\"", "W/\"1\"", "\"7\", \"1\"", "*"] {
        let response = read(current).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{current}");
        assert_eq!(response.headers()[header::ETAG], "\"1\"");
        assert!(to_bytes(response.into_body(), 64).await.unwrap().is_empty());
    }
    let edited = send_update(
        app,
        &path,
        entry_body(&json!({"title": "v2"}), None, false),
        Some("\"1\""),
    )
    .await;
    assert_eq!(edited.status(), StatusCode::OK);
    for stale in ["\"1\"", "unquoted"] {
        let response = read(stale).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{stale}");
        assert_eq!(json_body::<Entry>(response).await.title, "v2");
    }
    let missing = format!("/entries/{}", Uuid::now_v7());
    let request = Request::builder()
        .uri(missing)
        .header(header::IF_NONE_MATCH, "*")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn change_listings_return_each_write_and_deletion_once_it_commits() {
    let Some(pool) = test_pool().await else { return };
    let account = TestAccount::new(&pool).await;
    let other = TestAccount::new(&pool).await;
    let app = &account.app;
    let create = |title: &'static str| async move {
        let created = send_entry(app, Method::POST, "/entries", &json!({"title": title}), None).await;
        json_body::<Entry>(created).await
    };
    let changes = |since: Option<String>| async move {
        let path = since.map_or_else(
            || "/entries/changes".to_owned(),
            |since| format!("/entries/changes?since={since}"),
        );
        let response = send_empty(app, Method::GET, &path).await;
        assert_eq!(response.status(), StatusCode::OK);
        json_body::<EntryChanges>(response).await
    };
    let titles = |changes: &EntryChanges| {
        let mut titles: Vec<_> = changes.entries.iter().map(|entry| entry.title.clone()).collect();
        titles.sort();
        titles
    };

    let edited = create("Before edit").await;
    let removed = create("Removed").await;
    let everything = changes(None).await;
    assert_eq!(titles(&everything), ["Before edit", "Removed"]);
    assert_eq!(everything.deleted_ids, Vec::<Uuid>::new());

    create("Added").await;
    let path = format!("/entries/{}", edited.id);
    let update = send_update(
        app,
        &path,
        entry_body(&json!({"title": "Edited"}), None, false),
        Some("\"1\""),
    )
    .await;
    assert_eq!(update.status(), StatusCode::OK);
    let deleted = send_empty(app, Method::DELETE, &format!("/entries/{}", removed.id)).await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let other_note = send_entry(&other.app, Method::POST, "/entries", &json!({"title": "Other"}), None).await;
    let other_note = json_body::<Entry>(other_note).await;
    send_empty(&other.app, Method::DELETE, &format!("/entries/{}", other_note.id)).await;

    let delta = changes(Some(everything.next_since)).await;
    assert_eq!(titles(&delta), ["Added", "Edited"]);
    assert_eq!(delta.deleted_ids, [removed.id]);
    // A transaction of a concurrent test may hold the token back, so a later listing can repeat earlier changes.
    let quiet = changes(Some(delta.next_since.clone())).await;
    assert!(titles(&quiet).iter().all(|title| title == "Added" || title == "Edited"));

    // A write still uncommitted when a listing is read is returned by the next listing after it commits.
    let mut slow = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO entries (id, owner_id, title) VALUES ($1, $2, 'Slow commit')")
        .bind(Uuid::now_v7())
        .bind(account.id)
        .execute(&mut *slow)
        .await
        .unwrap();
    let during = changes(Some(quiet.next_since)).await;
    assert!(!titles(&during).contains(&"Slow commit".to_owned()));
    slow.commit().await.unwrap();
    assert!(titles(&changes(Some(during.next_since)).await).contains(&"Slow commit".to_owned()));

    for (since, status) in [("not-a-token", StatusCode::BAD_REQUEST), ("1:0", StatusCode::GONE)] {
        let response = send_empty(app, Method::GET, &format!("/entries/changes?since={since}")).await;
        assert_eq!(response.status(), status, "{since}");
    }
}

fn invalid_photos() -> Vec<(&'static str, Vec<u8>, StatusCode)> {
    let mut oversized_dimensions = RED_JPEG.to_vec();
    let frame = RED_JPEG.windows(2).position(|bytes| bytes == [0xff, 0xc0]).unwrap();
    oversized_dimensions
        .get_mut(frame.saturating_add(7)..frame.saturating_add(9))
        .unwrap()
        .copy_from_slice(&PHOTO_MAX_DIMENSION.saturating_add(1).to_be_bytes());
    let (soi, jpeg_body) = RED_JPEG.split_at_checked(2).unwrap();
    let (before_eoi, eoi) = RED_JPEG.split_at_checked(RED_JPEG.len().saturating_sub(2)).unwrap();
    let scan = RED_JPEG
        .windows(4)
        .position(|bytes| bytes == [0xff, 0xda, 0, 12])
        .unwrap();
    let before_entropy = RED_JPEG.get(..scan.saturating_add(14)).unwrap();
    let partial_entropy = RED_JPEG.get(..scan.saturating_add(15)).unwrap();
    let exif = [0xff, 0xe1, 0, 8, b'E', b'x', b'i', b'f', 0, 0];
    let comment = [0xff, 0xfe, 0, 3, b'x'];
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    vec![
        ("not a JPEG", b"text".to_vec(), invalid),
        (
            "too many bytes",
            vec![0; PHOTO_MAX_BYTES.saturating_add(1)],
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        ("too wide", oversized_dimensions, invalid),
        ("truncated JPEG", before_eoi.to_vec(), invalid),
        ("missing image data", [before_entropy, eoi].concat(), invalid),
        ("partial image data", [partial_entropy, eoi].concat(), invalid),
        ("trailing bytes", [RED_JPEG, b"private"].concat(), invalid),
        ("EXIF", [soi, &exif, jpeg_body].concat(), invalid),
        ("comment after a scan", [before_eoi, &comment, eoi].concat(), invalid),
    ]
}

fn server_config(pool: &PgPool) -> Config {
    let photo_dir = env::temp_dir().join(format!("fieldlog-server-test-photos-{}", Uuid::now_v7()));
    Config {
        web: None,
        address: "127.0.0.1:0".parse().unwrap(),
        admin_address: "127.0.0.1:0".parse().unwrap(),
        database_url: pool.connect_options().to_url_lossy().to_string(),
        database_max_connections: 2,
        environment: ServiceEnvironment::Development,
        router: test_config(),
        auth: AuthConfig {
            dev_anonymous: true,
            ..AuthConfig::default()
        },
        photos: PhotoStoreConfig::LocalDir(photo_dir),
    }
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn photo_objects_are_cleaned_up_across_mutations_conflicts_and_maintenance() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let issuer = TestIssuer::start().await;
    let photo_dir = tempfile::tempdir().unwrap();
    let photos = Arc::new(PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let auth = Arc::new(Authenticator::new(issuer.auth_config()).unwrap());
    let app = build_router(
        AppState::new(pool.clone(), auth, Arc::clone(&photos)),
        Arc::new(Telemetry::new().unwrap()),
        &test_config(),
        None,
    );
    let subject = Uuid::now_v7().as_u128().to_string();
    let token = issuer.token(&subject);
    let signed_in_app = signed_in(app, &token);
    let me = send_empty(&signed_in_app, Method::GET, "/me").await;
    assert_eq!(me.status(), StatusCode::OK);
    let account_id = json_body::<AccountResponse>(me).await.id;

    let list_files = || -> usize {
        std::fs::read_dir(photo_dir.path().join("photos"))
            .unwrap()
            .filter_map(Result::ok)
            .count()
    };

    // Create with photo, then replay identically -> still only 1 object on disk.
    let create_req = Uuid::now_v7();
    let draft = json!({"title": "Object photo", "request_id": create_req});
    let created = send_entry(&signed_in_app, Method::POST, "/entries", &draft, Some(RED_JPEG)).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let entry: Entry = json_body(created).await;
    assert_eq!(list_files(), 1);

    let replayed = send_entry(&signed_in_app, Method::POST, "/entries", &draft, Some(RED_JPEG)).await;
    assert_eq!(replayed.status(), StatusCode::CREATED);
    assert_eq!(list_files(), 1);
    assert_photo(&signed_in_app, &photo_url(&entry, 0), Some(RED_JPEG)).await;

    // Stale-revision replace conflict cleans up the rejected replacement immediately.
    let entry_path = format!("/entries/{}", entry.id);
    let stale = send_update(
        &signed_in_app,
        &entry_path,
        entry_body(&json!({"title": "Stale", "keep_photo_ids": []}), Some(BLUE_JPEG), false),
        Some("\"99\""),
    )
    .await;
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    assert_eq!(list_files(), 1);

    // Replace photo -> new object stored, old key queued in photo_deletions and drained by maintenance.
    let updated = send_update(
        &signed_in_app,
        &entry_path,
        entry_body(
            &json!({"title": "Replaced", "keep_photo_ids": []}),
            Some(BLUE_JPEG),
            false,
        ),
        Some("\"1\""),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated = json_body::<Entry>(updated).await;
    assert_photo(&signed_in_app, &photo_url(&updated, 0), Some(BLUE_JPEG)).await;

    let mut maint_cfg = server_config(&pool);
    maint_cfg.photos = PhotoStoreConfig::LocalDir(photo_dir.path().to_path_buf());
    let report = Server::run_maintenance(maint_cfg.clone()).await.unwrap();
    assert!(report.photo_deletions_completed >= 1);
    assert!(!report.photo_deletions_interrupted);
    assert_eq!(list_files(), 1);

    // A deleted entry keeps its photo through the undo window.
    let deleted = send_empty(&signed_in_app, Method::DELETE, &format!("/entries/{}", entry.id)).await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_photo(&signed_in_app, &photo_url(&updated, 0), None).await;
    Server::run_maintenance(maint_cfg.clone()).await.unwrap();
    assert_eq!(list_files(), 1);

    // Maintenance then removes the entry, which cascades entry_photos and enqueues the object for deletion.
    sqlx::query!(
        "UPDATE entries SET deleted_at = now() - make_interval(secs => $2::int) - interval '1 second' WHERE id = $1",
        entry.id,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();
    let report = Server::run_maintenance(maint_cfg).await.unwrap();
    assert!(report.photo_deletions_completed >= 1);
    assert_eq!(list_files(), 0);
    sqlx::query!("DELETE FROM accounts WHERE id = $1", account_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn audio_objects_are_cleaned_up_on_replacement_removal_and_maintenance() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let issuer = TestIssuer::start().await;
    let store_dir = tempfile::tempdir().unwrap();
    let store = Arc::new(PhotoStore::local_dir(store_dir.path().to_path_buf()).unwrap());
    let auth = Arc::new(Authenticator::new(issuer.auth_config()).unwrap());
    let app = build_router(
        AppState::new(pool.clone(), auth, Arc::clone(&store)),
        Arc::new(Telemetry::new().unwrap()),
        &test_config(),
        None,
    );
    let app = signed_in(app, &issuer.token(&Uuid::now_v7().as_u128().to_string()));
    let me = send_empty(&app, Method::GET, "/me").await;
    let account_id = json_body::<AccountResponse>(me).await.id;
    let clip_files = || std::fs::read_dir(store_dir.path().join("audio")).unwrap().count();
    let mut maintenance = server_config(&pool);
    maintenance.photos = PhotoStoreConfig::LocalDir(store_dir.path().to_path_buf());

    let created = send_audio_entry(
        &app,
        Method::POST,
        "/entries",
        &json!({"title": "Clip"}),
        TWO_SECOND_CLIP,
    )
    .await;
    let entry = json_body::<Entry>(created).await;
    let path = format!("/entries/{}", entry.id);
    assert_eq!(clip_files(), 1);

    let replaced = send_audio_entry(&app, Method::PUT, &path, &json!({"title": "Clip"}), TWO_SECOND_CLIP).await;
    assert_eq!(replaced.status(), StatusCode::OK);
    Server::run_maintenance(maintenance.clone()).await.unwrap();
    assert_eq!(clip_files(), 1);

    let removed = send_entry(
        &app,
        Method::PUT,
        &path,
        &json!({"title": "Clip", "keep_audio": false}),
        None,
    )
    .await;
    assert_eq!(removed.status(), StatusCode::OK);
    Server::run_maintenance(maintenance.clone()).await.unwrap();
    assert_eq!(clip_files(), 0);

    let readded = send_audio_entry(&app, Method::PUT, &path, &json!({"title": "Clip"}), TWO_SECOND_CLIP).await;
    assert_eq!(readded.status(), StatusCode::OK);
    assert_eq!(
        send_empty(&app, Method::DELETE, &path).await.status(),
        StatusCode::NO_CONTENT
    );
    Server::run_maintenance(maintenance.clone()).await.unwrap();
    assert_eq!(
        clip_files(),
        1,
        "a deleted entry keeps its clip through the undo window"
    );
    sqlx::query!(
        "UPDATE entries SET deleted_at = now() - make_interval(secs => $2::int) - interval '1 second' WHERE id = $1",
        entry.id,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();
    Server::run_maintenance(maintenance).await.unwrap();
    assert_eq!(clip_files(), 0);
    sqlx::query!("DELETE FROM accounts WHERE id = $1", account_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn photo_uploaded_before_a_processing_timeout_is_not_orphaned() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let issuer = TestIssuer::start().await;
    let photo_dir = tempfile::tempdir().unwrap();
    let photos = Arc::new(PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let auth = Arc::new(Authenticator::new(issuer.auth_config()).unwrap());
    let config = RouterConfig {
        request_timeout: Duration::from_secs(1),
        ..RouterConfig::default()
    };
    let app = build_router(
        AppState::new(pool.clone(), auth, Arc::clone(&photos)),
        Arc::new(Telemetry::new().unwrap()),
        &config,
        None,
    );
    let app = signed_in(app, &issuer.token(&Uuid::now_v7().to_string()));
    let me = send_empty(&app, Method::GET, "/me").await;
    let account_id = json_body::<AccountResponse>(me).await.id;
    let list_files = || -> usize {
        std::fs::read_dir(photo_dir.path().join("photos"))
            .unwrap()
            .filter_map(Result::ok)
            .count()
    };

    // Hold the account's quota lock so the write blocks after the photo PUT, until the processing deadline fires.
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query!("SELECT id FROM accounts WHERE id = $1 FOR NO KEY UPDATE", account_id)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let draft = json!({"title": "Timed out photo"});
    let response = send_entry(&app, Method::POST, "/entries", &draft, Some(RED_JPEG)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    blocker.rollback().await.unwrap();

    // The cleanup runs in a spawned task that a loaded machine may start late, so allow it a generous deadline.
    let cleaned = timeout(Duration::from_secs(30), async {
        while list_files() > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert!(
        cleaned.is_ok(),
        "the uploaded photo of a cancelled write must be cleaned up"
    );
    sqlx::query!("DELETE FROM accounts WHERE id = $1", account_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn replayed_photo_writes_answer_without_uploading_again() {
    use std::os::unix::fs::PermissionsExt as _;

    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let issuer = TestIssuer::start().await;
    let photo_dir = tempfile::tempdir().unwrap();
    let photos = Arc::new(PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap());
    let auth = Arc::new(Authenticator::new(issuer.auth_config()).unwrap());
    let app = build_router(
        AppState::new(pool.clone(), auth, photos),
        Arc::new(Telemetry::new().unwrap()),
        &test_config(),
        None,
    );
    let app = signed_in(app, &issuer.token(&Uuid::now_v7().to_string()));
    let me = send_empty(&app, Method::GET, "/me").await;
    let account_id = json_body::<AccountResponse>(me).await.id;

    let create = json!({"title": "Replay without storage", "request_id": Uuid::now_v7()});
    let created = send_entry(&app, Method::POST, "/entries", &create, Some(RED_JPEG)).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let entry: Entry = json_body(created).await;
    let entry_path = format!("/entries/{}", entry.id);
    let replace = json!({"title": "Replaced", "keep_photo_ids": [], "request_id": Uuid::now_v7()});
    let replaced = send_update(
        &app,
        &entry_path,
        entry_body(&replace, Some(BLUE_JPEG), false),
        Some("\"1\""),
    )
    .await;
    assert_eq!(replaced.status(), StatusCode::OK);

    // Object storage is unavailable, so only an answer from the stored receipt can succeed.
    let photo_files = photo_dir.path().join("photos");
    std::fs::set_permissions(&photo_files, std::fs::Permissions::from_mode(0o500)).unwrap();
    let replayed_create = send_entry(&app, Method::POST, "/entries", &create, Some(RED_JPEG)).await;
    let replayed_replace = send_update(
        &app,
        &entry_path,
        entry_body(&replace, Some(BLUE_JPEG), false),
        Some("\"1\""),
    )
    .await;
    std::fs::set_permissions(&photo_files, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(replayed_create.status(), StatusCode::CREATED);
    assert_eq!(json_body::<Entry>(replayed_create).await.id, entry.id);
    assert_eq!(replayed_replace.status(), StatusCode::OK);
    assert_eq!(json_body::<Entry>(replayed_replace).await.revision, 2);
    sqlx::query!("DELETE FROM accounts WHERE id = $1", account_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn lock_timeouts_render_503_with_retry_after() {
    let Some(pool) = test_pool().await else { return };
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .options([("lock_timeout", "200")]);
    let impatient = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap();
    let account = TestAccount::new(&impatient).await;
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query!("SELECT id FROM accounts WHERE id = $1 FOR NO KEY UPDATE", account.id)
        .fetch_one(&mut *blocker)
        .await
        .unwrap();
    let response = send_entry(
        &account.app,
        Method::POST,
        "/entries",
        &json!({"title": "Blocked"}),
        None,
    )
    .await;
    blocker.rollback().await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    sqlx::query!("DELETE FROM accounts WHERE id = $1", account.id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn deleted_entries_can_be_restored_within_the_undo_window() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let account = TestAccount::new(&pool).await;
    let other = TestAccount::new(&pool).await;
    let app = &account.app;
    let created = send_entry(
        app,
        Method::POST,
        "/entries",
        &json!({"title": "Heron"}),
        Some(RED_JPEG),
    )
    .await;
    let entry = json_body::<Entry>(created).await;
    let path = format!("/entries/{}", entry.id);
    let restore_path = format!("{path}/restore");
    let token = json_body::<EntryChanges>(send_empty(app, Method::GET, "/entries/changes").await)
        .await
        .next_since;

    assert_eq!(
        send_empty(app, Method::DELETE, &path).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send_empty(app, Method::GET, &path).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_empty(app, Method::GET, &photo_url(&entry, 0)).await.status(),
        StatusCode::NOT_FOUND
    );
    let edit = send_entry(app, Method::PUT, &path, &json!({"title": "Edited"}), None).await;
    assert_eq!(edit.status(), StatusCode::NOT_FOUND);
    assert_eq!(account.entries().await, Vec::<Entry>::new());
    let changes =
        json_body::<EntryChanges>(send_empty(app, Method::GET, &format!("/entries/changes?since={token}")).await).await;
    assert_eq!(changes.deleted_ids, [entry.id]);
    // Deleting twice and restoring another account's note find nothing.
    assert_eq!(
        send_empty(app, Method::DELETE, &path).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_empty(&other.app, Method::POST, &restore_path).await.status(),
        StatusCode::NOT_FOUND
    );

    let restored = send_empty(app, Method::POST, &restore_path).await;
    assert_eq!(restored.status(), StatusCode::OK);
    let restored = json_body::<Entry>(restored).await;
    assert_eq!(restored.revision, entry.revision.saturating_add(1));
    assert_eq!(restored.photos.len(), 1);
    assert_eq!(account.entries().await, std::slice::from_ref(&restored));
    let changes =
        json_body::<EntryChanges>(send_empty(app, Method::GET, &format!("/entries/changes?since={token}")).await).await;
    assert_eq!(changes.entries, [restored]);
    assert_eq!(changes.deleted_ids, Vec::<Uuid>::new());
    // A live note has nothing to restore.
    assert_eq!(
        send_empty(app, Method::POST, &restore_path).await.status(),
        StatusCode::NOT_FOUND
    );

    // After the undo window, the note can't come back and maintenance removes it with its photo.
    assert_eq!(
        send_empty(app, Method::DELETE, &path).await.status(),
        StatusCode::NO_CONTENT
    );
    sqlx::query!(
        "UPDATE entries SET deleted_at = now() - make_interval(secs => $2::int) - interval '1 second' WHERE id = $1",
        entry.id,
        i32::try_from(api_types::DELETION_UNDO_SECONDS).unwrap(),
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        send_empty(app, Method::POST, &restore_path).await.status(),
        StatusCode::NOT_FOUND
    );
    let photo_key = sqlx::query_scalar!("SELECT object_key FROM entry_photos WHERE entry_id = $1", entry.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    Server::run_maintenance(server_config(&pool)).await.unwrap();
    let left = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM entries WHERE id = $1"#, entry.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    // The photo row goes with the entry, which queues its object for the deletion pass of the same run.
    let photos = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM entry_photos WHERE object_key = $1"#,
        photo_key
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(photos, 0);
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn maintenance_forgets_deletions_older_than_the_retention() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let account = TestAccount::new(&pool).await;
    let (old, recent) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query!(
        "INSERT INTO entry_tombstones (entry_id, owner_id, deleted_at)
         VALUES ($1, $3, now() - make_interval(days => $4::int) - interval '1 minute'), ($2, $3, now())",
        old,
        recent,
        account.id,
        i32::from(api_types::DELETION_RETENTION_DAYS),
    )
    .execute(&pool)
    .await
    .unwrap();

    Server::run_maintenance(server_config(&pool)).await.unwrap();
    let kept = sqlx::query_scalar!("SELECT entry_id FROM entry_tombstones WHERE owner_id = $1", account.id)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(kept, [recent]);
}

#[tokio::test]
#[ignore = "needs direct Postgres access, see module docs"]
async fn maintenance_deletes_photos_of_expired_upload_reservations() {
    let Some(pool) = test_pool().await else { return };
    let _photo_lock = PHOTO_DELETION_LOCK.write().await;
    let mut maint_cfg = server_config(&pool);
    let photo_dir = tempfile::tempdir().unwrap();
    maint_cfg.photos = PhotoStoreConfig::LocalDir(photo_dir.path().to_path_buf());
    let photos = PhotoStore::local_dir(photo_dir.path().to_path_buf()).unwrap();
    let expired = PhotoStore::new_object_key(ObjectKind::Photo);
    let fresh = PhotoStore::new_object_key(ObjectKind::Photo);
    for key in [&expired, &fresh] {
        photos.put(key, RED_JPEG).await.unwrap();
    }
    sqlx::query!(
        "INSERT INTO pending_uploads (object_key, expires_at) VALUES ($1, now() - interval '1 second'), ($2, now() + interval '1 hour')",
        expired,
        fresh,
    )
    .execute(&pool)
    .await
    .unwrap();

    let report = Server::run_maintenance(maint_cfg).await.unwrap();
    assert!(report.photo_deletions_completed >= 1);
    assert!(!photo_dir.path().join(&expired).exists());
    assert!(photo_dir.path().join(&fresh).exists());
    let pending: Vec<String> = sqlx::query_scalar!(
        "SELECT object_key FROM pending_uploads WHERE object_key IN ($1, $2)",
        expired,
        fresh
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(pending, std::slice::from_ref(&fresh));
    photos.delete(&fresh).await.unwrap();
    sqlx::query!("DELETE FROM pending_uploads WHERE object_key = $1", fresh)
        .execute(&pool)
        .await
        .unwrap();
}

fn test_config() -> RouterConfig {
    RouterConfig {
        request_timeout: Duration::from_secs(5),
        ..RouterConfig::default()
    }
}

/// The API path of one of an entry's photos.
fn photo_url(entry: &Entry, index: usize) -> String {
    format!("/entries/{}/photos/{}", entry.id, entry.photos.get(index).unwrap().id)
}

/// The API path of an entry's audio clip.
fn audio_url(entry: &Entry) -> String {
    format!("/entries/{}/audio/{}", entry.id, entry.audio.unwrap().id)
}

async fn assert_audio(app: &Router, path: &str, clip: Option<&[u8]>) {
    let response = send_empty(app, Method::GET, path).await;
    assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    if let Some(clip) = clip {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "audio/mp4");
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(to_bytes(response.into_body(), usize::MAX).await.unwrap(), clip);
    } else {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

/// Send an entry write with a JSON `metadata` part and an `audio` clip part.
async fn send_audio_entry(app: &Router, method: Method, path: &str, metadata: &Value, clip: &[u8]) -> Response {
    let metadata = metadata.to_string();
    let body = multipart_body(&[
        ("metadata", Some("application/json"), metadata.as_bytes()),
        ("audio", Some("audio/mp4"), clip),
    ]);
    send_multipart(app, method, path, body).await
}

async fn assert_photo(app: &Router, path: &str, jpeg: Option<&[u8]>) {
    let response = send_empty(app, Method::GET, path).await;
    assert_eq!(response.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    if let Some(jpeg) = jpeg {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get(header::CONTENT_TYPE).unwrap(), "image/jpeg");
        assert_eq!(to_bytes(response.into_body(), PHOTO_MAX_BYTES).await.unwrap(), jpeg);
    } else {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(json_body::<ErrorResponse>(response).await.error, "not found");
    }
}

async fn send_empty(app: &Router, method: Method, path: &str) -> Response {
    let request = Request::builder().method(method).uri(path).body(Body::empty()).unwrap();
    app.clone().oneshot(request).await.unwrap()
}

async fn test_pool() -> Option<PgPool> {
    let database_url = env::var("DATABASE_URL");
    if matches!(database_url, Err(env::VarError::NotPresent)) && env::var_os("FIELDLOG_TEST_BASE_URL").is_some() {
        eprintln!("Skipping direct Postgres check: Compose service mode did not supply DATABASE_URL");
        return None;
    }
    let database_url = database_url.expect("DATABASE_URL must be set for direct Postgres checks");
    Some(PgPoolOptions::new().connect(&database_url).await.unwrap())
}

fn deletion_request(method: Method, receipt: Uuid, proof: Option<&str>) -> Request<Body> {
    let path = if method == Method::DELETE {
        "/account"
    } else {
        "/account/deletion-status"
    };
    let mut request = write_request(
        method,
        path,
        Some("application/json"),
        Body::from(json!({"receipt":receipt}).to_string()),
    );
    if let Some(proof) = proof {
        request
            .headers_mut()
            .insert(api_types::DELETION_REAUTH_HEADER, HeaderValue::from_str(proof).unwrap());
    }
    request
}

async fn send_entry(app: &Router, method: Method, path: &str, metadata: &Value, jpeg: Option<&[u8]>) -> Response {
    send_multipart(app, method, path, entry_body(metadata, jpeg, false)).await
}

/// Send a multipart write. Updates overwrite any revision unless sent with [`send_update`].
async fn send_multipart(app: &Router, method: Method, path: &str, body: impl Into<Body>) -> Response {
    let if_match = (method == Method::PUT).then_some("*");
    send_write(app, method, path, body.into(), if_match).await
}

async fn send_update(app: &Router, path: &str, body: Vec<u8>, if_match: Option<&str>) -> Response {
    send_write(app, Method::PUT, path, body.into(), if_match).await
}

async fn send_write(app: &Router, method: Method, path: &str, body: Body, if_match: Option<&str>) -> Response {
    let mut request = write_request(method, path, Some(MULTIPART_TYPE), body);
    if let Some(if_match) = if_match {
        request
            .headers_mut()
            .insert(header::IF_MATCH, HeaderValue::from_str(if_match).unwrap());
    }
    app.clone().oneshot(request).await.unwrap()
}
