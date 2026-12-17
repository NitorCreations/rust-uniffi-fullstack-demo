//! Local development preview notebook router and shared list rendering.

#[cfg(feature = "local-dev")]
use std::future::Future;

#[cfg(feature = "local-dev")]
use api_types::{AUDIO_CONTENT_TYPE, ExportQuery};
use api_types::{DateSection, Entry, EntrySort};
use askama::Template;
#[cfg(feature = "local-dev")]
use axum::extract::{Path, Request, State};
#[cfg(feature = "local-dev")]
use axum::extract::{Query, rejection::QueryRejection};
use axum::http::{HeaderMap, StatusCode};
#[cfg(feature = "local-dev")]
use axum::http::{HeaderValue, header};
#[cfg(feature = "local-dev")]
use axum::middleware::{self, Next};
#[cfg(feature = "local-dev")]
use axum::response::Redirect;
use axum::response::{Html, IntoResponse, Response};
#[cfg(feature = "local-dev")]
use axum::routing::{get, post};
#[cfg(feature = "local-dev")]
use axum::{Form, Router};
#[cfg(feature = "local-dev")]
use fieldlog_web_common::download::private_media;
use fieldlog_web_common::is_htmx_request;
#[cfg(feature = "local-dev")]
use uuid::Uuid;

use jiff::Timestamp;

use crate::i18n::{Language, WebLanguage, viewer_time_zone};

#[cfg(feature = "local-dev")]
use super::assets::{notebook_assets, security_headers};
use super::listing::{ListQuery, arrange};
#[cfg(feature = "local-dev")]
use super::marketing::is_loopback_host;
use super::pages::UndoDeletion;
#[cfg(feature = "local-dev")]
use super::pages::{LanguageForm, language_switch};
#[cfg(feature = "local-dev")]
use super::pages::{export_notes, notes_map};
#[cfg(feature = "local-dev")]
use super::templates::{MessageSpec, NotePage, render_message};
use super::templates::{NoteSection, NoteView, NotesPage, Results, render_html};

pub(super) const VARY_NOTES: &str = "HX-Request, Accept-Language, Cookie";

/// The backend's read interface for the notebook.
/// Implementations should apply the backend's access rules
/// and read from the same source as the native app API.
#[cfg(feature = "local-dev")]
pub trait Notebook: Clone + Send + Sync + 'static {
    /// List notes in display order.
    ///
    /// # Errors
    /// Returns [`NotebookUnavailable`] when the notebook cannot be read.
    fn entries(&self) -> impl Future<Output = Result<Vec<Entry>, NotebookUnavailable>> + Send;

    /// Look up an entry, returning `None` when it does not exist.
    ///
    /// # Errors
    /// Returns [`NotebookUnavailable`] when the notebook cannot be read.
    fn entry(&self, id: Uuid) -> impl Future<Output = Result<Option<Entry>, NotebookUnavailable>> + Send;

    /// Read one of an entry's JPEGs, returning `None` if the entry or photo does not exist.
    ///
    /// # Errors
    /// Returns [`NotebookUnavailable`] when the photo cannot be read.
    fn photo(&self, id: Uuid, photo: Uuid)
    -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send;

    /// Read an entry's audio clip by its ID, returning `None` if the entry or clip does not exist.
    ///
    /// # Errors
    /// Returns [`NotebookUnavailable`] when the clip cannot be read.
    fn audio(&self, id: Uuid, audio: Uuid)
    -> impl Future<Output = Result<Option<Vec<u8>>, NotebookUnavailable>> + Send;
}

/// The backend could not read the notebook. No storage or infrastructure details are sent to the browser.
#[cfg(feature = "local-dev")]
#[derive(Debug)]
pub struct NotebookUnavailable;

/// Serve the private development notebook on the same origin as the backend.
/// The backend must keep this router off public interfaces.
/// A loopback Host header is not authentication.
#[cfg(feature = "local-dev")]
pub fn notebook_router<N: Notebook>(notebook: N) -> Router {
    Router::new()
        .route("/notes", get(list_notes::<N>).post(search_notes::<N>))
        .route("/notes/map", get(notes_map_page::<N>))
        .route("/notes/export", get(export_page::<N>))
        .route("/notes/{id}", get(note_detail::<N>))
        .route("/notes/{id}/photos/{photo_id}", get(photo::<N>))
        .route("/notes/{id}/audio/{audio_id}", get(audio::<N>))
        .route("/language", post(local_language_switch))
        .route_layer(middleware::from_fn(local_browser))
        .with_state(notebook)
        .merge(notebook_assets())
        .layer(middleware::from_fn(security_headers))
}

pub(super) fn render_list(
    entries: &[Entry],
    query: &ListQuery,
    since: Option<&str>,
    headers: &HeaderMap,
    undo: Option<&UndoDeletion<'_>>,
    signed_in: bool,
) -> Response {
    let lang = Language::from_headers(headers);
    let copy = lang.copy();
    let time_zone = viewer_time_zone(headers);
    let page = arrange(entries, query, Timestamp::now(), &time_zone);
    let htmx = is_htmx_request(headers);
    // With JavaScript a later page is appended below the rows the browser already shows.
    let appending = htmx && query.paginated();
    let sections: Vec<_> = page
        .sections
        .iter()
        .enumerate()
        .map(|(index, listed)| NoteSection {
            id: section_id(listed.section),
            heading: listed
                .section
                .filter(|_| !(appending && index == 0 && page.continues_section))
                .map(|section| lang.format_section(section)),
            notes: listed
                .entries
                .iter()
                .map(|entry| NoteView::new(entry, lang, &time_zone))
                .collect(),
        })
        .collect();
    let has_more = page.next_offset.is_some();
    let result_count = if appending {
        let shown = query.offset.unwrap_or(0).saturating_add(page.count);
        lang.format_page_count(shown, has_more, false)
    } else {
        lang.format_page_count(page.count, has_more, query.paginated())
    };
    let search = query.search();
    let tag = query.tag().unwrap_or_default();
    let rendered = Results {
        copy,
        result_count,
        sections: &sections,
        query: &search,
        filter: query.filter_value(),
        tag: &tag,
        sort: query.sort_value(),
        since: since.unwrap_or_default(),
        next: page.next_offset,
        more_label: if query.sort == EntrySort::Newest {
            copy.older_notes
        } else {
            copy.more_notes
        },
        paginated: query.paginated() && !appending,
    }
    .render();
    let results = match rendered {
        Ok(results) => results,
        Err(error) => {
            tracing::error!(%error, "could not render the note list");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    if htmx {
        Html(results).into_response()
    } else {
        render_html(
            StatusCode::OK,
            NotesPage {
                lang,
                copy,
                current_path: "/notes",
                query: &search,
                filter: query.filter_value(),
                tag: &tag,
                tags: tag_options(entries, &tag),
                sort: query.sort_value(),
                results: &results,
                undo,
                signed_in,
                preview: !signed_in,
            },
        )
    }
}

/// Switch the preview language, accepting only forms posted from the same loopback origin.
#[cfg(feature = "local-dev")]
async fn local_language_switch(headers: HeaderMap, Form(form): Form<LanguageForm>) -> Response {
    let same_origin = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| fieldlog_web_common::matches_origin_header(&headers, &format!("http://{host}")));
    if !same_origin {
        return StatusCode::FORBIDDEN.into_response();
    }
    language_switch(&form, false)
}

/// Serve the preview only to a loopback Host, keep it out of caches,
/// and keep the `Origin` header on its form posts, which `no-referrer` would turn into `null`.
#[cfg(feature = "local-dev")]
async fn local_browser(request: Request, next: Next) -> Response {
    let mut response = if is_loopback_host(request.headers()) {
        next.run(request).await
    } else {
        StatusCode::NOT_FOUND.into_response()
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    response
        .headers_mut()
        .insert(header::REFERRER_POLICY, HeaderValue::from_static("strict-origin"));
    response
}

#[cfg(feature = "local-dev")]
async fn list_notes<N: Notebook>(State(notebook): State<N>, uri: axum::http::Uri, headers: HeaderMap) -> Response {
    if uri.query().is_some() {
        return Redirect::to("/notes").into_response();
    }
    browse(&notebook, &ListQuery::default(), &headers).await
}

#[cfg(feature = "local-dev")]
async fn search_notes<N: Notebook>(
    State(notebook): State<N>,
    headers: HeaderMap,
    Form(query): Form<ListQuery>,
) -> Response {
    browse(&notebook, &query, &headers).await
}

#[cfg(feature = "local-dev")]
async fn browse<N: Notebook>(notebook: &N, query: &ListQuery, headers: &HeaderMap) -> Response {
    let lang = Language::from_headers(headers);
    let mut response = match notebook.entries().await {
        Ok(entries) => render_list(&entries, query, None, headers, None, false),
        Err(NotebookUnavailable) => preview_unavailable(lang),
    };
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static(VARY_NOTES));
    response
}

#[cfg(feature = "local-dev")]
async fn notes_map_page<N: Notebook>(State(notebook): State<N>, headers: HeaderMap) -> Response {
    match notebook.entries().await {
        Ok(entries) => notes_map(&entries, &headers, false),
        Err(NotebookUnavailable) => preview_unavailable(Language::from_headers(&headers)),
    }
}

#[cfg(feature = "local-dev")]
async fn export_page<N: Notebook>(
    State(notebook): State<N>,
    query: Result<Query<ExportQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Response {
    match notebook.entries().await {
        Ok(entries) => export_notes(&entries, query),
        Err(NotebookUnavailable) => preview_unavailable(Language::from_headers(&headers)),
    }
}

#[cfg(feature = "local-dev")]
async fn note_detail<N: Notebook>(State(notebook): State<N>, Path(id): Path<Uuid>, headers: HeaderMap) -> Response {
    let lang = Language::from_headers(&headers);
    match notebook.entry(id).await {
        Ok(Some(entry)) => render_html(
            StatusCode::OK,
            NotePage {
                lang,
                copy: lang.copy(),
                current_path: format!("/notes/{id}"),
                note: NoteView::new(&entry, lang, &viewer_time_zone(&headers)),
                signed_in: false,
                preview: true,
            },
        ),
        Ok(None) => preview_not_found(lang),
        Err(NotebookUnavailable) => preview_unavailable(lang),
    }
}

#[cfg(feature = "local-dev")]
async fn photo<N: Notebook>(State(notebook): State<N>, Path((id, photo_id)): Path<(Uuid, Uuid)>) -> Response {
    match notebook.photo(id, photo_id).await {
        Ok(Some(jpeg)) => ([(header::CONTENT_TYPE, "image/jpeg")], jpeg).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(NotebookUnavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

#[cfg(feature = "local-dev")]
async fn audio<N: Notebook>(
    State(notebook): State<N>,
    Path((id, audio_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Response {
    match notebook.audio(id, audio_id).await {
        Ok(Some(clip)) => private_media(clip, AUDIO_CONTENT_TYPE, &headers),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(NotebookUnavailable) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

/// The tags the list filter offers: those of the listed notes, most used first, and the selected one.
fn tag_options(entries: &[Entry], selected: &str) -> Vec<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for tag in entries.iter().flat_map(|entry| &entry.tags) {
        match counts.iter_mut().find(|(known, _)| known == tag) {
            Some((_, count)) => *count = count.saturating_add(1),
            None => counts.push((tag, 1)),
        }
    }
    counts.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    let mut options: Vec<String> = counts.into_iter().map(|(tag, _)| tag.to_owned()).collect();
    if !selected.is_empty() && !options.iter().any(|tag| tag == selected) {
        options.insert(0, selected.to_owned());
    }
    options
}

/// The element ID of a list section heading.
fn section_id(section: Option<DateSection>) -> String {
    match section {
        None => "section-all".to_owned(),
        Some(DateSection::Today) => "section-today".to_owned(),
        Some(DateSection::Yesterday) => "section-yesterday".to_owned(),
        Some(DateSection::ThisWeek) => "section-week".to_owned(),
        Some(DateSection::Month { year, month }) => format!("section-{year}-{month:02}"),
    }
}

#[cfg(feature = "local-dev")]
fn preview_not_found(lang: Language) -> Response {
    let copy = lang.copy();
    render_message(
        lang,
        MessageSpec {
            status: StatusCode::NOT_FOUND,
            title: copy.note_not_found_title,
            body: copy.note_not_found_body,
            action_href: "/notes",
            action_label: copy.open_notebook,
            preview: true,
        },
    )
}

#[cfg(feature = "local-dev")]
fn preview_unavailable(lang: Language) -> Response {
    let copy = lang.copy();
    render_message(
        lang,
        MessageSpec {
            status: StatusCode::SERVICE_UNAVAILABLE,
            title: copy.notebook_unavailable_title,
            body: copy.notebook_unavailable_preview_body,
            action_href: "/notes",
            action_label: copy.open_notebook,
            preview: true,
        },
    )
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::HeaderValue;
    use uuid::Uuid;

    use super::*;

    /// A note observed at the given time, long enough ago to fall in a month section.
    fn entry(id: u128, observed_at: &str, tags: &[&str]) -> Entry {
        Entry {
            id: Uuid::from_u128(id),
            revision: 1,
            title: format!("Note {id}"),
            note: None,
            observed_at: observed_at.parse().unwrap(),
            created_at: observed_at.parse().unwrap(),
            location: None,
            photos: Vec::new(),
            audio: None,
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
        }
    }

    /// Sixty notes, the newest `december` of them in December 2020 and the rest in November 2020.
    fn two_months(december: u128) -> Vec<Entry> {
        (0..60)
            .map(|id| {
                let observed_at = if id < december {
                    "2020-12-01T12:00:00Z"
                } else {
                    "2020-11-01T12:00:00Z"
                };
                entry(id, observed_at, &[])
            })
            .collect()
    }

    fn headers(htmx: bool) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if htmx {
            headers.insert("HX-Request", HeaderValue::from_static("true"));
        }
        headers
    }

    fn page_two() -> ListQuery {
        ListQuery {
            offset: Some(50),
            ..ListQuery::default()
        }
    }

    async fn list_html(entries: &[Entry], query: &ListQuery, htmx: bool, signed_in: bool) -> String {
        let response = render_list(entries, query, None, &headers(htmx), None, signed_in);
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn an_appended_page_omits_only_the_heading_of_the_section_it_continues() {
        let html = list_html(&two_months(55), &page_two(), true, false).await;
        assert!(!html.contains(r#"id="section-2020-12""#), "{html}");
        assert!(html.contains(r#"<li id="section-2020-11" class="note-section"><h2>November 2020</h2></li>"#));
        assert!(html.contains(r#"<p class="result-count">60 notes</p>"#));
        assert!(!html.contains("Back to newest"));
    }

    #[tokio::test]
    async fn an_appended_page_keeps_the_heading_of_a_new_section() {
        let html = list_html(&two_months(50), &page_two(), true, false).await;
        assert!(html.contains(r#"<li id="section-2020-11" class="note-section"><h2>November 2020</h2></li>"#));
        assert!(!html.contains(r#"id="section-2020-12""#));
    }

    #[tokio::test]
    async fn a_later_page_loaded_without_javascript_shows_every_heading_and_a_way_back() {
        let html = list_html(&two_months(55), &page_two(), false, false).await;
        assert!(html.contains(r#"<li id="section-2020-12" class="note-section"><h2>December 2020</h2></li>"#));
        assert!(html.contains(r#"<li id="section-2020-11" class="note-section"><h2>November 2020</h2></li>"#));
        assert!(html.contains(r#"<p class="result-count">Showing 10 older notes</p>"#));
        assert!(html.contains(r#"<a class="button secondary" href="/notes">Back to newest</a>"#));
    }

    #[tokio::test]
    async fn the_first_page_offers_older_or_more_notes_by_sort_without_a_way_back() {
        let entries = two_months(55);
        let newest = list_html(&entries, &ListQuery::default(), false, false).await;
        assert!(newest.contains(r#"<li id="section-2020-12" class="note-section"><h2>December 2020</h2></li>"#));
        assert!(newest.contains(r#"<p class="result-count">Showing 50 notes (more available)</p>"#));
        assert!(newest.contains(r#"type="submit">Older notes</button>"#));
        assert!(!newest.contains("Back to newest"));
        let oldest = ListQuery {
            sort: EntrySort::Oldest,
            ..ListQuery::default()
        };
        let oldest = list_html(&entries, &oldest, false, false).await;
        assert!(oldest.contains(r#"type="submit">More notes</button>"#));
        assert!(!oldest.contains("Older notes"));
    }

    #[tokio::test]
    async fn only_the_preview_list_polls_often_and_carries_the_preview_label() {
        let entries = two_months(55);
        let preview = list_html(&entries, &ListQuery::default(), false, false).await;
        assert!(preview.contains(r#"data-poll-seconds="10""#));
        assert!(preview.contains(r#"<p class="preview-label">"#));
        let owned = list_html(&entries, &ListQuery::default(), false, true).await;
        assert!(owned.contains(r#"data-poll-seconds="30""#));
        assert!(!owned.contains(r#"<p class="preview-label">"#));
    }

    #[test]
    fn tag_options_list_the_most_used_tags_first_and_add_an_unlisted_selection() {
        let entries = [
            entry(1, "2020-12-01T12:00:00Z", &["moss", "lake"]),
            entry(2, "2020-12-01T12:00:00Z", &["lake"]),
            entry(3, "2020-12-01T12:00:00Z", &["birch", "lake"]),
        ];
        assert_eq!(tag_options(&entries, ""), ["lake", "birch", "moss"]);
        assert_eq!(tag_options(&entries, "moss"), ["lake", "birch", "moss"]);
        assert_eq!(tag_options(&entries, "heron"), ["heron", "lake", "birch", "moss"]);
    }

    #[test]
    fn section_ids_name_each_section() {
        assert_eq!(
            [
                None,
                Some(DateSection::Today),
                Some(DateSection::Yesterday),
                Some(DateSection::ThisWeek),
                Some(DateSection::Month { year: 2026, month: 3 }),
            ]
            .map(section_id),
            [
                "section-all",
                "section-today",
                "section-yesterday",
                "section-week",
                "section-2026-03",
            ]
        );
    }
}
