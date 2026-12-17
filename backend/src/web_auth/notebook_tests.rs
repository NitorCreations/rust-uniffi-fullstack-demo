//! The signed-in notebook's note forms, list filters, export, and failure pages,
//! end to end against [`TestProvider`] and Postgres.
#![cfg(feature = "local-dev")]

use std::io;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode, header};
use futures_util::stream;
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, Executor as _, PgPool};
use uuid::Uuid;

use super::test_provider::{
    ORIGIN, SignInApp, TestProvider, csrf_of, get, location, pool, post_form, send, signed_in, text,
};
use crate::UploadTimeouts;
use crate::db::{self, AddedMedia, AddedPhoto, StoredObject};
use crate::upload::UploadPolicy;
use api_types::{EntryLocation, NewEntry};

const PHOTO_TOO_LARGE: &str = "Photo exceeds the 3 MB limit.";
const QUOTA_REACHED: &str = "Your account has reached its storage limit.";
const UPLOAD_UNAVAILABLE: &str = "Could not finish uploading the note right now. Please try again.";

/// A signed-in person and the notebook router they use.
struct Person {
    app: Router,
    session: String,
    csrf: String,
    account: Uuid,
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn new_notes_that_cannot_be_saved_explain_why() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let person = sign_in(&provider, provider.app(&pool, &photos).await, &pool).await;

    let oversized = vec![0xff; 3_000_001];
    let response = send(&person.app, person.new_note("Too big", Some(&oversized))).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(text(response).await.contains(PHOTO_TOO_LARGE));

    person.seed_500_notes(&pool).await;
    let fields = [("title", "Over quota"), ("note", "Kept text")];
    let response = send(&person.app, person.form("/notes/new", &fields)).await;
    assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    let html = text(response).await;
    assert!(html.contains(QUOTA_REACHED));
    assert!(html.contains(r#"value="Over quota""#));
    assert!(html.contains(">Kept text</textarea>"));
    person.delete(&pool).await;
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn an_edit_over_the_quota_keeps_the_submitted_text() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let person = sign_in(&provider, provider.app(&pool, &photos).await, &pool).await;
    let id = person.insert_note(&pool, "Original title").await;
    person.seed_500_notes(&pool).await;
    let path = format!("/notes/{id}/edit");
    let fields = [("revision", "1"), ("title", "Edited"), ("note", "Kept text")];
    let response = send(&person.app, person.form(&path, &fields)).await;
    assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    let html = text(response).await;
    assert!(html.contains(QUOTA_REACHED));
    assert!(html.contains(r#"value="Edited""#));
    assert!(html.contains(">Kept text</textarea>"));
    person.delete(&pool).await;
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn browser_line_breaks_count_as_one_character_and_are_stored_as_one() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let person = sign_in(&provider, provider.app(&pool, &photos).await, &pool).await;
    let saved_note = async |path: &str| {
        let id = Uuid::parse_str(path.strip_prefix("/notes/").unwrap()).unwrap();
        db::get_entry(&pool, person.account, id).await.unwrap().unwrap().note
    };

    let longest = format!("{}bc", "a\n".repeat(999));
    assert_eq!(longest.chars().count(), api_types::NOTE_MAX_CHARS);
    let submitted = longest.replace('\n', "\r\n");
    let created = send(
        &person.app,
        person.form("/notes/new", &[("title", "Long"), ("note", &submitted)]),
    )
    .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    let path = location(&created).strip_suffix("#saved").unwrap();
    assert_eq!(saved_note(path).await.as_deref(), Some(longest.as_str()));

    let edited = longest.replace("bc", "de");
    let fields = [
        ("revision", "1"),
        ("title", "Long"),
        ("note", &edited.replace('\n', "\r\n")),
    ];
    let response = send(&person.app, person.form(&format!("{path}/edit"), &fields)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(saved_note(path).await.as_deref(), Some(edited.as_str()));
    person.delete(&pool).await;
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn a_new_note_that_misses_the_processing_deadline_asks_to_try_again() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let uploads = UploadPolicy::new(UploadTimeouts::default(), Duration::ZERO);
    let person = sign_in(
        &provider,
        provider.app_with_uploads(&pool, &photos, uploads).await,
        &pool,
    )
    .await;
    let response = send(&person.app, person.new_note("Slow", None)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(text(response).await.contains(UPLOAD_UNAVAILABLE));
    person.delete(&pool).await;
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn edits_need_a_positive_revision_and_explain_refused_uploads() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let uploads = UploadPolicy::new(
        UploadTimeouts {
            total: Duration::from_secs(5),
            idle: Duration::from_millis(100),
        },
        Duration::from_secs(10),
    );
    let person = sign_in(
        &provider,
        provider.app_with_uploads(&pool, &photos, uploads).await,
        &pool,
    )
    .await;
    let id = person.insert_note(&pool, "Original title").await;
    let path = format!("/notes/{id}/edit");

    let form = send(&person.app, get(&path, &[&person.session])).await;
    assert_eq!(form.status(), StatusCode::OK);
    assert!(text(form).await.contains("Original title"));

    let unrevised = send(&person.app, person.edit(&path, "0", "Edited")).await;
    assert_eq!(unrevised.status(), StatusCode::BAD_REQUEST);

    let mut oversized = person.edit(&path, "1", "Edited");
    oversized
        .headers_mut()
        .insert(header::CONTENT_LENGTH, 12_672_769.into());
    let response = send(&person.app, oversized).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(text(response).await.contains(PHOTO_TOO_LARGE));

    let stalled = person.request(&path, Body::from_stream(stream::pending::<Result<Bytes, io::Error>>()));
    let response = send(&person.app, stalled).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(text(response).await.contains(UPLOAD_UNAVAILABLE));

    let saved = send(&person.app, person.edit(&path, "1", "Edited")).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&saved), format!("/notes/{id}#saved"));
    person.delete(&pool).await;
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn the_notebook_exports_at_most_500_notes_and_shows_an_unavailable_page_on_query_failure() {
    let schema = format!("broken_{}", Uuid::now_v7().simple());
    let setup = pool().await;
    // A table that shadows the `entry_rows` view without its columns makes every note listing fail.
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"CREATE SCHEMA "{schema}"; CREATE TABLE "{schema}".entry_rows (id int);"#
    )))
    .execute(&setup)
    .await
    .unwrap();
    let search_path = format!(r#"SET search_path = "{schema}", public"#);
    let broken = PgPoolOptions::new()
        .after_connect(move |connection, _| {
            let search_path = search_path.clone();
            Box::pin(async move {
                connection.execute(AssertSqlSafe(search_path)).await?;
                Ok(())
            })
        })
        .connect(&std::env::var("DATABASE_URL").unwrap())
        .await
        .unwrap();
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let healthy = sign_in(&provider, provider.app(&setup, &photos).await, &setup).await;
    db::insert_entry(
        &setup,
        healthy.account,
        &NewEntry::new("Exported note".into(), None),
        &AddedMedia::default(),
    )
    .await
    .unwrap();
    let export = send(&healthy.app, get("/notes/export?format=csv", &[&healthy.session])).await;
    assert_eq!(export.status(), StatusCode::OK);
    assert!(text(export).await.contains("Exported note"));
    // With 501 notes in the table, one more than a write allows, the export carries the newest 500.
    healthy.seed_500_notes(&setup).await;
    let capped = text(send(&healthy.app, get("/notes/export?format=csv", &[&healthy.session])).await).await;
    assert_eq!(capped.matches("seed").count(), 500);
    assert!(!capped.contains("Exported note"));

    let failing = provider.app(&broken, &photos).await.router;
    let response = send(&failing, get("/notes", &[&healthy.session])).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(text(response).await.contains("Notebook unavailable"));

    healthy.delete(&setup).await;
    sqlx::raw_sql(AssertSqlSafe(format!(r#"DROP SCHEMA "{schema}" CASCADE"#)))
        .execute(&setup)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable Postgres initialized from backend/schema.sql"]
async fn the_tag_menu_offers_only_the_tags_of_notes_that_match_the_search_and_filter() {
    let pool = pool().await;
    let provider = TestProvider::start().await;
    let photos = tempfile::tempdir().unwrap();
    let person = sign_in(&provider, provider.app(&pool, &photos).await, &pool).await;
    let photo = StoredObject {
        object_key: format!("photos/{}.jpg", Uuid::now_v7()),
        byte_size: 1,
        sha256: [0; 32],
    };
    let with_photo = AddedMedia {
        photos: vec![AddedPhoto { stored: &photo }],
        audio: None,
    };
    let located = Some(EntryLocation {
        latitude: 60.17,
        longitude: 24.94,
    });
    for (title, tag, location, media) in [
        ("Heron at dawn", "wading", None, AddedMedia::default()),
        ("Moss bank", "damp", located, AddedMedia::default()),
        ("Birch stand", "bark", None, with_photo),
    ] {
        let mut note = NewEntry::new(title.into(), None);
        note.tags = vec![tag.into()];
        note.location = location;
        db::insert_entry(&pool, person.account, &note, &media).await.unwrap();
    }

    for (form, offered) in [
        ("", vec!["bark", "damp", "wading"]),
        ("q=heron", vec!["wading"]),
        ("filter=location", vec!["damp"]),
        ("filter=photo", vec!["bark"]),
        ("q=heron&filter=photo", vec![]),
    ] {
        let response = send(&person.app, post_form("/notes", &[&person.session], form)).await;
        assert_eq!(response.status(), StatusCode::OK, "{form}");
        assert_eq!(offered_tags(&text(response).await), offered, "{form}");
    }
    person.delete(&pool).await;
}

impl Person {
    /// A new note form with `title` and an optional photo, as the browser submits it.
    fn new_note(&self, title: &str, photo: Option<&[u8]>) -> Request<Body> {
        let request_id = Uuid::now_v7().to_string();
        let mut body = form_fields(&[("csrf", &self.csrf), ("request_id", &request_id), ("title", title)]);
        if let Some(photo) = photo {
            body.extend_from_slice(
                b"--test\r\nContent-Disposition: form-data; name=\"photo\"; filename=\"photo.jpg\"\r\n\
                  Content-Type: image/jpeg\r\n\r\n",
            );
            body.extend_from_slice(photo);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--test--\r\n");
        self.request("/notes/new", Body::from(body))
    }

    /// An edit form for `path` that saves `title` at `revision`.
    fn edit(&self, path: &str, revision: &str, title: &str) -> Request<Body> {
        self.form(path, &[("revision", revision), ("title", title)])
    }

    /// A note form with `fields` and the session's CSRF token.
    fn form(&self, path: &str, fields: &[(&str, &str)]) -> Request<Body> {
        let mut body = form_fields(&[("csrf", &self.csrf)]);
        body.extend_from_slice(&form_fields(fields));
        body.extend_from_slice(b"--test--\r\n");
        self.request(path, Body::from(body))
    }

    /// A same-origin multipart POST of `body` to `path` with the session cookie.
    fn request(&self, path: &str, body: Body) -> Request<Body> {
        Request::post(path)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
            .header(header::COOKIE, &self.session)
            .body(body)
            .unwrap()
    }

    /// Insert a note with `title` and return its ID.
    async fn insert_note(&self, pool: &PgPool, title: &str) -> Uuid {
        let entry = NewEntry::new(title.into(), None);
        db::insert_entry(pool, self.account, &entry, &AddedMedia::default())
            .await
            .unwrap()
            .entry
            .id
    }

    /// Insert 500 notes titled "seed" straight into the table, without the checks of a write.
    async fn seed_500_notes(&self, pool: &PgPool) {
        // Rows 2 through 501.
        sqlx::query!(
            "INSERT INTO entries (id, owner_id, title) SELECT uuidv7(), $1, 'seed' FROM generate_series(2, $2::int)",
            self.account,
            501
        )
        .execute(pool)
        .await
        .unwrap();
    }

    async fn delete(&self, pool: &PgPool) {
        sqlx::query!("DELETE FROM accounts WHERE id = $1", self.account)
            .execute(pool)
            .await
            .unwrap();
    }
}

/// Sign a new person in to `app` and look up their account.
async fn sign_in(provider: &TestProvider, app: SignInApp, pool: &PgPool) -> Person {
    let subject = Uuid::now_v7().to_string();
    let session = signed_in(&app.router, provider, &subject).await;
    let account = sqlx::query_scalar("SELECT account_id FROM web_sessions WHERE subject = $1")
        .bind(&subject)
        .fetch_one(pool)
        .await
        .unwrap();
    Person {
        app: app.router,
        session,
        csrf: csrf_of(pool, &subject).await,
        account,
    }
}

/// Multipart text fields with the boundary `test`.
fn form_fields(fields: &[(&str, &str)]) -> Vec<u8> {
    fields
        .iter()
        .flat_map(|(name, value)| {
            format!("--test\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").into_bytes()
        })
        .collect()
}

/// The tags the list page's tag menu offers, in the order it shows them.
fn offered_tags(page: &str) -> Vec<&str> {
    let menu = page
        .split_once(r#"<select name="tag">"#)
        .and_then(|(_, rest)| rest.split_once("</select>"))
        .map_or("", |(menu, _)| menu);
    menu.split(r#"<option value=""#)
        .skip(1)
        .filter_map(|option| option.split_once('"'))
        .map(|(tag, _)| tag)
        .filter(|tag| !tag.is_empty())
        .collect()
}
