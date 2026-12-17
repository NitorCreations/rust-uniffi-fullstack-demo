//! Askama page templates and HTML rendering helpers for `fieldlog-web`.

use std::borrow::Cow;

use api_types::{Entry, EntryLocation, ValidationError};
use askama::Template;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

use jiff::tz::TimeZone;
use uuid::Uuid;

use crate::i18n::{Copy as WebCopy, Language, WebLanguage};

use super::pages::UndoDeletion;

pub(super) const VARY_LANGUAGE: &str = "Accept-Language, Cookie";
/// The most characters of a note's text a list row carries.
/// The row shows two lines, which hold fewer characters than this at the notebook's widest layout.
pub(super) const EXCERPT_MAX_CHARS: usize = 280;

pub(super) struct NoteView<'a> {
    entry: &'a Entry,
    date: String,
    iso_date: String,
    coordinates: Option<String>,
}

/// A run of list notes under one heading, or without a heading in title order.
pub(super) struct NoteSection<'a> {
    pub(super) id: String,
    pub(super) heading: Option<String>,
    pub(super) notes: Vec<NoteView<'a>>,
}

/// A saved photo on the edit form, with whether the form keeps it.
pub(super) struct PhotoChoice {
    pub(super) id: Uuid,
    pub(super) kept: bool,
}

/// The saved audio clip on the edit form, with whether the form removes it.
pub(super) struct AudioChoice {
    pub(super) id: Uuid,
    pub(super) removed: bool,
}

#[derive(Clone, Copy)]
pub(super) struct MessageSpec {
    pub(super) status: StatusCode,
    pub(super) title: &'static str,
    pub(super) body: &'static str,
    pub(super) action_href: &'static str,
    pub(super) action_label: &'static str,
    pub(super) preview: bool,
}

#[derive(Template)]
#[template(path = "map.html")]
pub(super) struct MapPage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: &'static str,
    pub(super) notes: Vec<NoteView<'a>>,
    pub(super) tile_url: &'static str,
    pub(super) preview: bool,
}

#[derive(Template)]
#[template(path = "notes.html")]
pub(super) struct NotesPage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: &'static str,
    pub(super) query: &'a str,
    pub(super) filter: &'static str,
    pub(super) tag: &'a str,
    pub(super) tags: Vec<String>,
    pub(super) sort: &'static str,
    pub(super) results: &'a str,
    pub(super) undo: Option<&'a UndoDeletion<'a>>,
    pub(super) signed_in: bool,
    pub(super) preview: bool,
}

#[derive(Template)]
#[template(path = "results.html")]
pub(super) struct Results<'a> {
    pub(super) copy: &'static WebCopy,
    pub(super) result_count: String,
    pub(super) sections: &'a [NoteSection<'a>],
    pub(super) query: &'a str,
    pub(super) filter: &'static str,
    pub(super) tag: &'a str,
    pub(super) sort: &'static str,
    pub(super) since: &'a str,
    pub(super) next: Option<usize>,
    pub(super) more_label: &'static str,
    pub(super) paginated: bool,
}

#[derive(Template)]
#[template(path = "note.html")]
pub(super) struct NotePage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: String,
    pub(super) note: NoteView<'a>,
    pub(super) signed_in: bool,
    pub(super) preview: bool,
}

#[derive(Template)]
#[template(path = "new.html")]
pub(super) struct NewNotePage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: &'static str,
    pub(super) preview: bool,
    pub(super) csrf: &'a str,
    pub(super) draft_scope: &'a str,
    pub(super) fresh: bool,
    pub(super) request_id: Uuid,
    pub(super) title: &'a str,
    pub(super) note: &'a str,
    pub(super) tags: &'a str,
    pub(super) title_chars: usize,
    pub(super) note_chars: usize,
    pub(super) title_max_chars: usize,
    pub(super) note_max_chars: usize,
    pub(super) photo_max_bytes: usize,
    pub(super) photo_max_dimension: u16,
    pub(super) photo_label: &'static str,
    pub(super) max_new_photos: usize,
    pub(super) latitude: Option<String>,
    pub(super) longitude: Option<String>,
    pub(super) coordinates: Option<String>,
    pub(super) issue: Option<&'static str>,
    pub(super) issue_target: EditIssueTarget,
}

#[derive(Template)]
#[template(path = "edit.html")]
pub(super) struct EditPage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: String,
    pub(super) preview: bool,
    pub(super) entry: &'a Entry,
    pub(super) csrf: &'a str,
    pub(super) draft_scope: &'a str,
    pub(super) fresh: bool,
    pub(super) title: &'a str,
    pub(super) note: &'a str,
    pub(super) tags: &'a str,
    pub(super) observed_at: &'a str,
    pub(super) observed_original: &'a str,
    pub(super) title_chars: usize,
    pub(super) note_chars: usize,
    pub(super) revision: u64,
    pub(super) title_max_chars: usize,
    pub(super) note_max_chars: usize,
    pub(super) photo_max_bytes: usize,
    pub(super) photo_max_dimension: u16,
    pub(super) photos: Vec<PhotoChoice>,
    pub(super) audio: Option<AudioChoice>,
    pub(super) photo_label: &'static str,
    pub(super) max_new_photos: usize,
    pub(super) latitude: Option<String>,
    pub(super) longitude: Option<String>,
    pub(super) coordinates: Option<String>,
    pub(super) issue: Option<&'static str>,
    pub(super) issue_target: EditIssueTarget,
    pub(super) conflict: bool,
}

#[derive(Template)]
#[template(path = "delete_note.html")]
pub(super) struct DeleteNotePage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: String,
    pub(super) preview: bool,
    pub(super) entry: &'a Entry,
    pub(super) csrf: &'a str,
}

#[derive(Template)]
#[template(path = "account.html")]
pub(super) struct AccountPage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: &'static str,
    pub(super) preview: bool,
    pub(super) csrf: &'a str,
    pub(super) profile_url: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "provider.html")]
pub(super) struct ProviderPage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: &'static str,
    pub(super) preview: bool,
    pub(super) destination: &'a str,
}

#[derive(Template)]
#[template(path = "deletion.html")]
pub(super) struct DeletionPage<'a> {
    pub(super) lang: Language,
    pub(super) copy: &'static WebCopy,
    pub(super) current_path: &'static str,
    pub(super) preview: bool,
    pub(super) csrf: Option<&'a str>,
    pub(super) pending: Option<bool>,
}

#[derive(Template)]
#[template(path = "message.html")]
struct MessagePage {
    lang: Language,
    copy: &'static WebCopy,
    current_path: &'static str,
    title: &'static str,
    message: &'static str,
    action_href: &'static str,
    action_label: &'static str,
    preview: bool,
}

#[derive(Clone, Copy)]
pub(super) enum EditIssueTarget {
    None,
    Title,
    Note,
    Both,
    ObservedAt,
}

impl<'a> NoteView<'a> {
    pub(super) fn new(entry: &'a Entry, lang: Language, time_zone: &TimeZone) -> Self {
        let date = lang.format_date(entry.observed_at, time_zone);
        let iso_date = entry
            .observed_at
            .to_zoned_datetime(time_zone.clone())
            .strftime("%Y-%m-%d")
            .to_string();
        let coordinates = entry
            .location
            .map(|location: EntryLocation| lang.format_coordinates(location));
        Self {
            entry,
            date,
            iso_date,
            coordinates,
        }
    }

    /// The start of the note's text for a list row, ending in an ellipsis when the text goes on.
    pub(super) fn excerpt(&self) -> Option<Cow<'a, str>> {
        let text = self.entry.note.as_deref()?;
        Some(match text.char_indices().nth(EXCERPT_MAX_CHARS) {
            Some((end, _)) => Cow::Owned(format!("{}…", text.get(..end).unwrap_or(text).trim_end())),
            None => Cow::Borrowed(text),
        })
    }

    /// Locale-independent coordinates for the clipboard, so maps read them in every language.
    pub(super) fn plain_coordinates(&self) -> Option<String> {
        self.entry.location.map(api_types::format_coordinates)
    }

    /// The text the note page shares: the title, date, note, and coordinates.
    pub(super) fn share_text(&self) -> String {
        api_types::share_text(
            &self.entry.title,
            &self.date,
            self.entry.note.as_deref(),
            self.entry.location,
        )
    }

    /// A link that opens the note's location on OpenStreetMap.
    pub(super) fn map_url(&self) -> Option<String> {
        self.entry.location.map(|location| {
            format!(
                "https://www.openstreetmap.org/?mlat={lat:.5}&mlon={lon:.5}#map=14/{lat:.5}/{lon:.5}",
                lat = location.latitude,
                lon = location.longitude,
            )
        })
    }

    /// The audio clip's playing time to the nearest second, as minutes and seconds such as "0:07".
    pub(super) fn audio_duration(&self) -> Option<String> {
        let seconds = self.entry.audio?.duration_ms.saturating_add(500) / 1000;
        Some(format!("{}:{:02}", seconds / 60, seconds % 60))
    }
}

impl MessageSpec {
    pub(super) const fn owned(
        status: StatusCode,
        title: &'static str,
        body: &'static str,
        copy: &'static WebCopy,
    ) -> Self {
        Self {
            status,
            title,
            body,
            action_href: "/notes",
            action_label: copy.open_notebook,
            preview: false,
        }
    }

    pub(super) const fn with_action(mut self, action_href: &'static str, action_label: &'static str) -> Self {
        self.action_href = action_href;
        self.action_label = action_label;
        self
    }
}

impl EditIssueTarget {
    pub(super) fn for_validation(issue: Option<&ValidationError>, title: &str, note: &str) -> Self {
        match issue {
            Some(ValidationError::EmptyTitle | ValidationError::TitleTooLong) => Self::Title,
            Some(ValidationError::NoteTooLong) => Self::Note,
            Some(ValidationError::InvalidObservedAt) => Self::ObservedAt,
            Some(ValidationError::InvalidCharacters) => match (title.contains('\0'), note.contains('\0')) {
                (true, false) => Self::Title,
                (false, true) => Self::Note,
                (true, true) | (false, false) => Self::Both,
            },
            _ => Self::None,
        }
    }

    const fn title_invalid(self) -> bool {
        matches!(self, Self::Title | Self::Both)
    }

    const fn note_invalid(self) -> bool {
        matches!(self, Self::Note | Self::Both)
    }

    const fn observed_at_invalid(self) -> bool {
        matches!(self, Self::ObservedAt)
    }
}

pub(super) fn render_message(lang: Language, spec: MessageSpec) -> Response {
    render_html(
        spec.status,
        MessagePage {
            lang,
            copy: lang.copy(),
            current_path: spec.action_href,
            title: spec.title,
            message: spec.body,
            action_href: spec.action_href,
            action_label: spec.action_label,
            preview: spec.preview,
        },
    )
}

pub(super) fn render_html(status: StatusCode, template: impl Template) -> Response {
    match template.render() {
        Ok(html) => {
            let mut response = (status, Html(html)).into_response();
            response
                .headers_mut()
                .insert(header::VARY, HeaderValue::from_static(VARY_LANGUAGE));
            response
        }
        Err(error) => {
            tracing::error!(%error, "could not render a Fieldlog template");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
