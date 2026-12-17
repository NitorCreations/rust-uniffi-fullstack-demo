#[cfg(feature = "local-dev")]
use std::future::{Future, ready};

use api_types::{Entry, EntryLocation, ValidationError};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use fieldlog_web_common::Language;
use jiff::tz::TimeZone;
use tower::ServiceExt as _;
use uuid::Uuid;

use super::*;

const ID: Uuid = Uuid::from_u128(1);
const PHOTO_ID: Uuid = Uuid::from_u128(7);
const AUDIO_ID: Uuid = Uuid::from_u128(8);

#[cfg(feature = "local-dev")]
#[derive(Clone, Copy)]
struct TestNotebook;

#[cfg(feature = "local-dev")]
#[derive(Clone, Copy)]
struct UnavailableNotebook;

#[cfg(feature = "local-dev")]
impl Notebook for TestNotebook {
    fn entries(&self) -> impl Future<Output = Result<Vec<Entry>, NotebookUnavailable>> + Send {
        ready(Ok(vec![test_entry()]))
    }

    fn entry(&self, id: Uuid) -> impl Future<Output = Result<Option<Entry>, NotebookUnavailable>> + Send {
        ready(Ok((id == ID).then(test_entry)))
    }

    fn photo(
        &self,
        id: Uuid,
        photo: Uuid,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send {
        ready(Ok((id == ID && photo == PHOTO_ID).then(|| b"test photo".to_vec())))
    }

    fn audio(
        &self,
        id: Uuid,
        audio: Uuid,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send {
        ready(Ok((id == ID && audio == AUDIO_ID).then(|| b"test audio clip".to_vec())))
    }
}

#[cfg(feature = "local-dev")]
impl Notebook for UnavailableNotebook {
    fn entries(&self) -> impl Future<Output = Result<Vec<Entry>, NotebookUnavailable>> + Send {
        ready(Err(NotebookUnavailable))
    }

    fn entry(&self, _id: Uuid) -> impl Future<Output = Result<Option<Entry>, NotebookUnavailable>> + Send {
        ready(Err(NotebookUnavailable))
    }

    fn photo(
        &self,
        _id: Uuid,
        _photo: Uuid,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send {
        ready(Err(NotebookUnavailable))
    }

    fn audio(
        &self,
        _id: Uuid,
        _audio: Uuid,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send {
        ready(Err(NotebookUnavailable))
    }
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn marketing_only_links_to_the_notebook_for_local_development_in_both_languages() {
    let local = send(&marketing_router(true), "/", "localhost:8080", false, None, None).await;
    assert!(local.2.contains("href=\"/notes\""));
    assert!(local.2.contains("href=\"/fi/\""));

    let local_fi = send(&marketing_router(true), "/fi/", "localhost:8080", false, None, None).await;
    assert_eq!(local_fi.0, StatusCode::OK);
    assert!(local_fi.2.contains("<html lang=\"fi\">"));
    assert!(local_fi.2.contains("Paikallinen kehitystila"));
    assert!(local_fi.2.contains("href=\"/notes\""));
    assert!(local_fi.2.contains("href=\"/\""));

    for redirect in ["/fi", "/fi/privacy", "/fi/terms", "/fi/support"] {
        let (status, headers, _) = send(&marketing_router(false), redirect, "example.com", false, None, None).await;
        assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
        assert_eq!(headers[header::LOCATION], format!("{redirect}/"));
    }

    for (app, host, path) in [
        (marketing_router(false), "localhost", "/"),
        (marketing_router(true), "example.com", "/"),
        (marketing_router(false), "localhost", "/fi/"),
        (marketing_router(true), "example.com", "/fi/"),
    ] {
        let (status, _, body) = send(&app, path, host, false, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("/assets/fieldlog-icon.svg"));
        assert!(!body.contains("href=\"/notes\""));
    }
}

#[cfg(not(feature = "local-dev"))]
#[tokio::test]
async fn marketing_never_links_to_local_notebook_without_local_dev_feature() {
    for path in ["/", "/fi/"] {
        let (status, _, body) = send(&marketing_router(true), path, "localhost:8080", false, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(!body.contains("href=\"/notes\""), "{path}");
        assert!(!body.contains("Local development"), "{path}");
        assert!(!body.contains("Paikallinen kehitystila"), "{path}");
    }
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn notebook_exports_downloads_in_each_format() {
    let app = notebook_router(TestNotebook);
    let (status, headers, csv) = send(&app, "/notes/export?format=csv", "localhost", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/csv; charset=utf-8");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        "attachment; filename=\"fieldlog-notes.csv\""
    );
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(csv.starts_with("id,observed_at,created_at,title,note,"));
    assert!(csv.contains("Moss after the rain"));
    let (_, headers, geojson) = send(&app, "/notes/export?format=geojson", "localhost", false, None, None).await;
    assert_eq!(headers[header::CONTENT_TYPE], "application/geo+json");
    assert!(geojson.contains(r#""type":"FeatureCollection""#));
    let (_, headers, _) = send(&app, "/notes/export?format=gpx", "localhost", false, None, None).await;
    assert_eq!(headers[header::CONTENT_TYPE], "application/gpx+xml");
    for path in ["/notes/export", "/notes/export?format=kml"] {
        let (status, _, _) = send(&app, path, "localhost", false, None, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    let (_, _, page) = send(&app, "/notes", "localhost", false, None, None).await;
    assert!(page.contains(r#"href="/notes/export?format=gpx" download"#));
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn notebook_serves_the_preview_map_of_located_notes() {
    let (status, headers, page) = send(
        &notebook_router(TestNotebook),
        "/notes/map",
        "localhost",
        false,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("img-src 'self' blob: https://tile.openstreetmap.org;")
    );
    assert!(page.contains(&format!(r#"<li id="map-note-{ID}" data-map-note"#)));
    assert!(page.contains(r#"<p class="preview-label">"#));
    let (status, _, _) = send(
        &notebook_router(UnavailableNotebook),
        "/notes/map",
        "localhost",
        false,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn notebook_search_renders_a_page_or_the_same_results_fragment() {
    let app = notebook_router(TestNotebook);
    let (status, headers, _) = send(&app, "/notes?q=RAIN", "localhost:8080", false, None, None).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/notes");
    let (status, headers, page) = search(&app, "q=RAIN", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::VARY], VARY_NOTES);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(page.contains("<!doctype html>"));
    assert!(page.contains("<html lang=\"en\""));
    assert!(page.contains("hx-history=\"false\""));
    assert!(page.contains("notebook:poll"));
    assert!(page.contains("/static/notes.js"));
    assert!(page.contains("Moss after the rain"));
    assert!(!page.contains("<script>"));
    assert!(
        page.contains(r#"<span class="tag">&#60;rain&#62;</span>"#)
            || page.contains(r#"<span class="tag">&lt;rain&gt;</span>"#)
    );
    assert!(page.contains(r#"<option value="moss">moss</option>"#));

    // The tag filter keeps the notes with the tag and accepts it in any case.
    let (_, _, tagged) = search(&app, "tag=MOSS", true, None, None).await;
    assert!(tagged.contains("Moss after the rain"));
    let (_, _, untagged) = search(&app, "tag=lichen", true, None, None).await;
    assert!(!untagged.contains("Moss after the rain"));

    assert!(page.contains("method=\"post\" action=\"/notes\""));
    assert!(page.contains("hx-post=\"/notes\""));
    assert!(page.contains("class=\"clear-search\""));
    let (status, _, empty) = search(&app, "q=absent", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(empty.contains("No notes match"));
    let (status, headers, fragment) = search(&app, "q=RAIN", true, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::VARY], VARY_NOTES);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(!fragment.contains("<!doctype html>"));
    assert!(fragment.contains(&format!("id=\"note-{ID}\"")));
    assert!(page.contains(&fragment));
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn notebook_localizes_via_accept_language_and_cookie_and_validates_language_switch() {
    let app = notebook_router(TestNotebook);
    let (status, headers, fi_page) = send(&app, "/notes", "localhost", false, Some("fi-FI,fi;q=0.9"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::VARY], VARY_NOTES);
    assert!(fi_page.contains("<html lang=\"fi\""));
    assert!(fi_page.contains("Merkintäsi"));
    assert!(fi_page.contains("1 merkintä"));
    assert!(fi_page.contains("4.10.2026"));
    assert!(fi_page.contains("href=\"/fi/privacy/\""));
    assert!(fi_page.contains("Moss after the rain"));

    let (status, _, fi_detail) = send(&app, &format!("/notes/{ID}"), "localhost", false, Some("fi"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(fi_detail.contains("60,12500°, 24,93750°"));
    assert!(fi_detail.contains("Tallennetut koordinaatit"));

    let (status, _, cookie_override) = send(
        &app,
        "/notes",
        "localhost",
        false,
        Some("fi-FI"),
        Some("fieldlog-lang=en"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(cookie_override.contains("<html lang=\"en\""));
    assert!(cookie_override.contains("Your notes"));

    let (status, _, fallback) = send(&app, "/notes", "localhost", false, Some("de-DE,sv;q=0.8"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(fallback.contains("<html lang=\"en\""));

    for (origin, case) in [(None, "missing"), (Some("http://evil.example"), "foreign")] {
        let mut request = Request::post("/language").header(header::HOST, "localhost");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let request = request
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("lang=fi&return_to=%2Fnotes"))
            .unwrap();
        let (status, headers, _) = response_parts(&app, request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{case} origin");
        assert!(headers.get(header::SET_COOKIE).is_none(), "{case} origin");
    }

    let switch_ok = Request::post("/language")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("lang=fi&return_to=%2Fnotes%2F{ID}")))
        .unwrap();
    let (status, headers, _) = response_parts(&app, switch_ok).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], format!("/notes/{ID}"));
    assert!(
        headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .starts_with("fieldlog-lang=fi; Path=/;")
    );

    for malicious in [
        "https%3A%2F%2Fevil.example",
        "%2F%2Fevil.example",
        "%2Fnotes%3Fq%3Dleak",
        "%2Fnotes%2F..%2Fadmin",
    ] {
        let request = Request::post("/language")
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("lang=fi&return_to={malicious}")))
            .unwrap();
        let (status, headers, _) = response_parts(&app, request).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], "/notes");
    }
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn notebook_refuses_non_loopback_hosts_on_every_data_route() {
    let app = notebook_router(TestNotebook);
    let note = format!("/notes/{ID}");
    let photo = format!("{note}/photos/{PHOTO_ID}");
    for path in ["/notes", &note, &photo] {
        let (status, headers, body) = send(&app, path, "remote.example.com:8080", false, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body, "");
    }
    let (status, _, body) = send(&app, &note, "localhost", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("60.12500°"));
    assert!(body.contains("4 Oct 2026"));
    assert!(!body.contains("6 Oct 2026"));
    assert!(body.contains(&photo));
    let (status, headers, body) = send(&app, &photo, "localhost", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body, "test photo");
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn notes_play_their_audio_clip_in_byte_ranges() {
    let app = notebook_router(TestNotebook);
    let note = format!("/notes/{ID}");
    let audio = format!("{note}/audio/{AUDIO_ID}");
    let (_, _, body) = send(&app, &note, "localhost", false, None, None).await;
    assert!(body.contains(&format!(r#"<audio controls preload="metadata" src="{audio}">"#)));
    assert!(body.contains("0:07"));
    let (status, headers, body) = send(&app, &audio, "localhost", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mp4");
    assert_eq!(headers[header::ACCEPT_RANGES], "bytes");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body, "test audio clip");
    let request = Request::get(&audio)
        .header(header::HOST, "localhost")
        .header(header::RANGE, "bytes=5-9")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = response_parts(&app, request).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(headers[header::CONTENT_RANGE], "bytes 5-9/15");
    assert_eq!(body, "audio");
    let (status, _, _) = send(
        &app,
        &format!("{note}/audio/{PHOTO_ID}"),
        "localhost",
        false,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(&app, &audio, "remote.example.com:8080", false, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn missing_notes_and_photos_return_404() {
    let app = notebook_router(TestNotebook);
    let missing = format!("/notes/{}", Uuid::from_u128(2));
    let (status, headers, body) = send(&app, &missing, "localhost", false, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(body.contains("Note not found"));

    let (status, _, fi_body) = send(&app, &missing, "localhost", false, Some("fi"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(fi_body.contains("Merkintää ei löytynyt"));

    let (status, _, body) = send(
        &app,
        &format!("{missing}/photos/{PHOTO_ID}"),
        "localhost",
        false,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "");
}

#[cfg(feature = "local-dev")]
#[tokio::test]
async fn unreadable_notebook_returns_503_on_every_data_route() {
    let app = notebook_router(UnavailableNotebook);
    let note = format!("/notes/{ID}");
    for (path, fragment) in [("/notes", false), ("/notes", true), (note.as_str(), false)] {
        let (status, headers, body) = send(&app, path, "localhost", fragment, None, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(body.contains("Notebook unavailable"), "{path}");
    }
    let (status, headers, body) = send(
        &app,
        &format!("{note}/photos/{PHOTO_ID}"),
        "localhost",
        false,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.get(header::CONTENT_TYPE).is_none());
    assert_eq!(body, "");
}

#[test]
fn observed_time_fields_keep_the_stored_time_unless_changed() {
    let helsinki = TimeZone::get("Europe/Helsinki").unwrap();
    assert_eq!(
        parse_observed_time("2026-10-04T12:15", "2026-10-04T12:15", &helsinki),
        Ok(None)
    );
    assert_eq!(parse_observed_time("  ", "2026-10-04T12:15", &helsinki), Ok(None));
    assert_eq!(
        parse_observed_time("2026-10-04T13:30", "2026-10-04T12:15", &helsinki),
        Ok(Some("2026-10-04T10:30:00Z".parse().unwrap()))
    );
    assert_eq!(
        parse_observed_time("yesterday", "2026-10-04T12:15", &helsinki),
        Err(ValidationError::InvalidObservedAt)
    );
}

#[tokio::test]
async fn stale_edit_forms_keep_the_submitted_text() {
    let stale = edit_note(
        &test_entry(),
        FormSession {
            csrf: "fresh-token",
            draft_scope: "scope",
        },
        Some(EditNoteDraft {
            title: "Unsaved title",
            note: "Unsaved note",
            tags: "birds, <lake>",
            observed_at: "2026-10-04T12:15",
            observed_original: "2026-10-04T09:15",
            revision: test_entry().revision,
            location: None,
            keep_photo_ids: None,
            remove_audio: true,
        }),
        Some(EditNoteIssue::StaleForm),
        Language::Fi,
        &TimeZone::UTC,
    );
    assert_eq!(stale.status(), StatusCode::FORBIDDEN);
    let html = String::from_utf8(to_bytes(stale.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(html.contains("Lomake vanheni. Tarkista teksti ja lähetä se uudelleen."));
    assert!(html.contains("value=\"Unsaved title\""));
    assert!(html.contains(">Unsaved note</textarea>"));
    assert!(html.contains(r#"name="observed_at" type="datetime-local" value="2026-10-04T12:15""#));
    assert!(html.contains(r#"name="observed_original" value="2026-10-04T09:15""#));
    assert!(html.contains("value=\"fresh-token\""));
    assert!(html.contains(r#"name="remove_audio" value="true" checked"#));
    assert!(!html.contains("conflict-panel"));
    // The text the server sent back wins over any copy the browser kept.
    assert!(html.contains("data-draft-scope=\"scope\""));
    assert!(!html.contains("data-draft-restore"));

    let fresh = edit_note(
        &test_entry(),
        FormSession {
            csrf: "fresh-token",
            draft_scope: "scope",
        },
        None,
        None,
        Language::En,
        &TimeZone::UTC,
    );
    let html = String::from_utf8(to_bytes(fresh.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(html.contains("data-draft-scope=\"scope\" data-draft-restore"));
    assert!(html.contains("Restored unsaved changes from this browser."));
}

#[tokio::test]
async fn deletion_edit_and_feedback_pages_localize_and_enforce_limits() {
    for response in [
        deletion_entry(Language::En),
        deletion_status(true, Language::En),
        deletion_status(false, Language::En),
    ] {
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!html.contains("Local development"));
        assert!(html.contains("href=\"/account\""));
        assert!(html.contains(">Account</a>"));
    }
    let edit_en = edit_note(
        &test_entry(),
        FormSession {
            csrf: "csrf-token",
            draft_scope: "scope",
        },
        None,
        Some(EditNoteIssue::Validation(&ValidationError::EmptyTitle)),
        Language::En,
        &TimeZone::UTC,
    );
    assert_eq!(edit_en.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = to_bytes(edit_en.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(!html.contains("Local development"));
    assert!(html.contains("Title is required."));
    assert!(html.contains("maxlength=\"2000\""));
    assert!(html.contains("class=\"form-error\""));
    assert!(html.contains("aria-describedby=\"edit-error title-count\""));
    assert!(html.contains("aria-invalid=\"true\""));
    assert!(html.contains("aria-describedby=\"note-count\""));
    assert!(html.contains("19 / 120 characters"));

    let edit_note_long = edit_note(
        &test_entry(),
        FormSession {
            csrf: "csrf-token",
            draft_scope: "scope",
        },
        None,
        Some(EditNoteIssue::Validation(&ValidationError::NoteTooLong)),
        Language::En,
        &TimeZone::UTC,
    );
    assert_eq!(edit_note_long.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = to_bytes(edit_note_long.into_body(), usize::MAX).await.unwrap();
    let note_long_html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(note_long_html.contains("aria-describedby=\"title-count\""));
    assert!(note_long_html.contains("aria-describedby=\"edit-error note-count\""));
    assert!(!note_long_html.contains("id=\"title\" name=\"title\" required maxlength=\"120\" value=\"Moss after the rain\"\n             aria-describedby=\"edit-error"));

    let edit_fi = edit_note(
        &test_entry(),
        FormSession {
            csrf: "csrf-token",
            draft_scope: "scope",
        },
        None,
        Some(EditNoteIssue::Validation(&ValidationError::EmptyTitle)),
        Language::Fi,
        &TimeZone::UTC,
    );
    assert_eq!(edit_fi.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = to_bytes(edit_fi.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("<html lang=\"fi\""));
    assert!(html.contains("Anna otsikko."));
    assert!(html.contains("19 / 120 merkkiä"));

    for (response, expected_status, expected_text) in [
        (
            status_page(StatusPage::OwnedNotFound, Language::Fi),
            StatusCode::NOT_FOUND,
            "Merkintää ei löytynyt",
        ),
        (
            status_page(StatusPage::QuotaReached, Language::Fi),
            StatusCode::INSUFFICIENT_STORAGE,
            "Tallennustila on täynnä",
        ),
        (
            status_page(StatusPage::SignedOut, Language::Fi),
            StatusCode::OK,
            "Kirjauduttu ulos Fieldlogista",
        ),
        (
            status_page(StatusPage::DeletionStatusMissing, Language::Fi),
            StatusCode::NOT_FOUND,
            "Poiston tilaa ei löytynyt",
        ),
    ] {
        assert_eq!(response.status(), expected_status);
        assert_eq!(response.headers()[header::VARY], VARY_LANGUAGE);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains("<html lang=\"fi\""));
        assert!(html.contains(expected_text));
    }

    let (status, headers, _) = send(&notebook_assets(), "/static/app.css", "localhost", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "public, no-cache");
}

#[tokio::test]
async fn pages_link_assets_by_content_hash_and_those_urls_are_kept_for_good() {
    let page = status_page(StatusPage::OwnedNotFound, Language::En);
    let bytes = to_bytes(page.into_body(), usize::MAX).await.unwrap();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    for path in ["/static/app.css", "/assets/theme.css", "/assets/theme.js"] {
        let url = assets::asset_url(path);
        assert!(url.starts_with(&format!("{path}?v=")), "{url}");
        assert!(
            html.contains(&format!("\"{url}\"")),
            "{path} is linked without its hash"
        );
        let app = notebook_assets().merge(marketing_router(false));
        let (status, headers, _) = send(&app, &url, "localhost", false, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
        let (_, headers, _) = send(&app, &format!("{path}?v=2"), "localhost", false, None, None).await;
        assert_eq!(headers[header::CACHE_CONTROL], "public, no-cache");
    }
    assert_eq!(assets::asset_url("/static/unknown.css"), "/static/unknown.css");
}

#[test]
fn a_list_row_carries_only_the_start_of_a_long_note() {
    let mut entry = test_entry();
    let short = templates::NoteView::new(&entry, Language::En, &TimeZone::UTC);
    assert_eq!(short.excerpt().as_deref(), entry.note.as_deref());

    let exact = "ä".repeat(templates::EXCERPT_MAX_CHARS);
    entry.note = Some(exact.clone());
    let whole = templates::NoteView::new(&entry, Language::En, &TimeZone::UTC);
    assert_eq!(whole.excerpt().as_deref(), Some(exact.as_str()));

    entry.note = Some(format!("{}  tail", "ä".repeat(templates::EXCERPT_MAX_CHARS - 1)));
    let cut = templates::NoteView::new(&entry, Language::En, &TimeZone::UTC);
    let expected = format!("{}…", "ä".repeat(templates::EXCERPT_MAX_CHARS - 1));
    assert_eq!(cut.excerpt().as_deref(), Some(expected.as_str()));

    entry.note = None;
    assert_eq!(
        templates::NoteView::new(&entry, Language::En, &TimeZone::UTC).excerpt(),
        None
    );
}

#[test]
fn a_located_note_shares_its_coordinates_and_links_to_the_map() {
    let mut entry = test_entry();
    let located = templates::NoteView::new(&entry, Language::En, &TimeZone::UTC);
    assert_eq!(located.plain_coordinates().as_deref(), Some("60.12500, 24.93750"));
    assert_eq!(
        located.map_url().as_deref(),
        Some("https://www.openstreetmap.org/?mlat=60.12500&mlon=24.93750#map=14/60.12500/24.93750")
    );
    let shared = located.share_text();
    let parts: Vec<_> = shared.split("\n\n").collect();
    assert_eq!(parts.len(), 4, "{shared}");
    assert_eq!(parts[0], "Moss after the rain");
    assert!(parts[1].contains("2026"), "{shared}");
    assert_eq!(parts[2..], ["<script>", "60.12500, 24.93750"]);

    entry.location = None;
    let unlocated = templates::NoteView::new(&entry, Language::En, &TimeZone::UTC);
    assert_eq!(unlocated.plain_coordinates(), None);
    assert_eq!(unlocated.map_url(), None);
}

#[tokio::test]
async fn notebook_manifest_offers_a_new_note_shortcut() {
    let (status, headers, body) = send(
        &notebook_assets(),
        "/static/manifest.webmanifest",
        "localhost",
        false,
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/manifest+json");
    assert!(body.contains(r#""start_url": "/notes""#));
    assert!(body.contains(r#""url": "/notes/new""#));
}

#[tokio::test]
async fn marketing_links_account_only_with_web_sign_in_and_notes_only_when_signed_in() {
    let pages = [
        ("/", ">Notes</a>", ">Account</a>"),
        ("/support/", ">Notes</a>", ">Account</a>"),
        ("/terms/", ">Notes</a>", ">Account</a>"),
        ("/privacy/", ">Notes</a>", ">Account</a>"),
        ("/fi/", ">Merkinnät</a>", ">Tili</a>"),
        ("/fi/support/", ">Merkinnät</a>", ">Tili</a>"),
        ("/fi/terms/", ">Merkinnät</a>", ">Tili</a>"),
        ("/fi/privacy/", ">Merkinnät</a>", ">Tili</a>"),
    ];
    let signed_in_app = marketing_router(false).layer(axum::Extension(SignedIn(true)));
    for (path, notes_label, account_label) in pages {
        let (status, headers, body) = send(&signed_in_app, path, "app.example.test", false, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{path}");
        assert_eq!(headers[header::VARY], VARY_COOKIE, "{path}");
        assert!(body.contains(&format!("href=\"/notes\"{notes_label}")), "{path}");
        assert!(body.contains(&format!("href=\"/account\"{account_label}")), "{path}");
        assert!(!body.contains(SIGNED_IN_NAV_PLACEHOLDER), "{path}");
    }

    let signed_out_app = marketing_router(false).layer(axum::Extension(SignedIn(false)));
    for (path, _, account_label) in pages {
        let (status, headers, body) = send(&signed_out_app, path, "app.example.test", false, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{path}");
        assert_eq!(headers[header::VARY], VARY_COOKIE, "{path}");
        assert!(!body.contains("href=\"/notes\""), "{path}");
        assert!(body.contains(&format!("href=\"/account\"{account_label}")), "{path}");
        assert!(!body.contains(SIGNED_IN_NAV_PLACEHOLDER), "{path}");
    }

    assert!(
        send(&signed_out_app, "/privacy/", "app.example.test", false, None, None)
            .await
            .2
            .contains("<a href=\"/account/delete\">web deletion page</a>")
    );

    // Without web sign-in the backend serves no /account route, so the static pages link nowhere.
    let static_app = marketing_router(false);
    for (path, _, account_label) in pages {
        let (status, _, body) = send(&static_app, path, "example.com", false, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(!body.contains("href=\"/notes\""), "{path}");
        assert!(!body.contains("/account"), "{path}");
        assert!(!body.contains(account_label), "{path}");
        assert!(!body.contains("fieldlog:"), "{path}");
    }
    let (_, _, privacy) = send(&static_app, "/privacy/", "example.com", false, None, None).await;
    assert!(privacy.contains("use the\n          web deletion page or account settings"));
}

#[tokio::test]
async fn notes_page_renders_localized_refresh_button() {
    #[cfg(feature = "local-dev")]
    {
        let app = notebook_router(TestNotebook);
        let (status, _, en_page) = send(&app, "/notes", "localhost", false, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(en_page.contains(">Refresh</button>"));

        let (status, _, fi_page) = send(&app, "/notes", "localhost", false, Some("fi"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(fi_page.contains(">Päivitä</button>"));
    }

    let mut headers = HeaderMap::new();
    let owned_en = owned_notes(&[test_entry()], &ListQuery::default(), "1:1", &headers, None);
    let en_html = String::from_utf8(to_bytes(owned_en.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(en_html.contains(">Refresh</button>"));

    headers.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fi"));
    let owned_fi = owned_notes(&[test_entry()], &ListQuery::default(), "1:1", &headers, None);
    let fi_html = String::from_utf8(to_bytes(owned_fi.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(fi_html.contains(">Päivitä</button>"));
}

#[tokio::test]
async fn note_deletion_is_offered_only_for_signed_in_notes_and_localizes() {
    #[cfg(feature = "local-dev")]
    {
        let app = notebook_router(TestNotebook);
        let (status, _, preview_detail) = send(&app, &format!("/notes/{ID}"), "localhost", false, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!preview_detail.contains(&format!("/notes/{ID}/delete")));
    }

    let owned_detail = owned_note(&test_entry(), &HeaderMap::new());
    assert_eq!(owned_detail.status(), StatusCode::OK);
    let owned_html = String::from_utf8(to_bytes(owned_detail.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(owned_html.contains(&format!("href=\"/notes/{ID}/delete\"")));
    assert!(owned_html.contains(">Delete note</a>"));

    let delete_en = delete_note(&test_entry(), "csrf-token", Language::En);
    assert_eq!(delete_en.status(), StatusCode::OK);
    assert_eq!(delete_en.headers()[header::VARY], VARY_LANGUAGE);
    let en_html = String::from_utf8(to_bytes(delete_en.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(!en_html.contains("Local development"));
    assert!(en_html.contains("<title>Delete note · Fieldlog</title>"));
    assert!(en_html.contains("Moss after the rain"));
    assert!(en_html.contains(&format!("action=\"/notes/{ID}/delete\"")));
    assert!(en_html.contains("name=\"csrf\" value=\"csrf-token\""));
    assert!(en_html.contains("You can undo it for 10 minutes."));

    let delete_fi = delete_note(&test_entry(), "csrf-token", Language::Fi);
    assert_eq!(delete_fi.status(), StatusCode::OK);
    let fi_html = response_html(delete_fi).await;
    assert!(fi_html.contains("<html lang=\"fi\""));
    assert!(fi_html.contains("<title>Poista merkintä · Fieldlog</title>"));
    assert!(fi_html.contains("Voit perua poiston 10 minuutin ajan."));
    assert!(fi_html.contains("Peruuta"));
}

#[tokio::test]
async fn static_assets_return_etag_304_and_referrer_policy() {
    let app = marketing_router(false);
    let (status, headers, body) = send(&app, "/assets/theme.js", "example.com", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
    assert_eq!(headers[header::CACHE_CONTROL], "public, no-cache");
    assert!(body.contains("fieldlog-theme"));

    let (status, headers, body) = send(&app, "/assets/theme.css", "example.com", false, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(body, "");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    let etag = headers[header::ETAG].to_str().unwrap().to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"'));

    let conditional = Request::get("/assets/theme.css")
        .header(header::HOST, "example.com")
        .header(header::IF_NONE_MATCH, &etag)
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = response_parts(&app, conditional).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(body, "");
    assert_eq!(headers[header::ETAG], etag.as_str());

    let weak = Request::get("/assets/theme.css")
        .header(header::HOST, "example.com")
        .header(header::IF_NONE_MATCH, format!("W/{etag}"))
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = response_parts(&app, weak).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn account_page_omits_profile_link_when_not_configured() {
    let without_profile = account_page("csrf-token", None, Language::En);
    let body = response_html(without_profile).await;
    assert!(body.contains("<h2>Session</h2>"));
    assert!(!body.contains("Manage your sign-in profile"));

    let with_profile = account_page("csrf-token", Some("https://id.example.test/account"), Language::En);
    let body = response_html(with_profile).await;
    assert!(body.contains("<h2>Sign-in profile and session</h2>"));
    assert!(body.contains("https://id.example.test/account"));
}

fn test_entry() -> Entry {
    Entry {
        id: ID,
        revision: 1,
        title: "Moss after the rain".into(),
        note: Some("<script>".into()),
        observed_at: "2026-10-04T00:00:00Z".parse().unwrap(),
        created_at: "2026-10-06T00:00:00Z".parse().unwrap(),
        location: Some(EntryLocation {
            latitude: 60.125,
            longitude: 24.9375,
        }),
        photos: vec![api_types::EntryPhoto {
            id: PHOTO_ID,
            byte_size: 12,
        }],
        audio: Some(api_types::EntryAudio {
            id: AUDIO_ID,
            byte_size: 15,
            duration_ms: 6_500,
        }),
        tags: vec!["moss".into(), "<rain>".into()],
    }
}

async fn send(
    app: &Router,
    path: &str,
    host: &str,
    fragment: bool,
    accept_language: Option<&str>,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::get(path)
        .header(header::HOST, host)
        .header("HX-Request", if fragment { "true" } else { "false" });
    if let Some(lang) = accept_language {
        builder = builder.header(header::ACCEPT_LANGUAGE, lang);
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    response_parts(app, builder.body(Body::empty()).unwrap()).await
}

#[cfg(feature = "local-dev")]
async fn search(
    app: &Router,
    body: &'static str,
    fragment: bool,
    accept_language: Option<&str>,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::post("/notes")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("HX-Request", if fragment { "true" } else { "false" });
    if let Some(lang) = accept_language {
        builder = builder.header(header::ACCEPT_LANGUAGE, lang);
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    response_parts(app, builder.body(Body::from(body)).unwrap()).await
}

async fn response_html(response: axum::response::Response) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn response_parts(app: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    (parts.status, parts.headers, String::from_utf8(bytes.to_vec()).unwrap())
}
