//! Marketing pages and the browser interface mounted by the Fieldlog backend.

#[cfg(feature = "fuzzing")]
pub mod fuzzing;
mod i18n;
mod routes;

pub use fieldlog_web_common::{LANGUAGE_COOKIE, Language};
pub use i18n::viewer_time_zone;
pub use routes::{
    EditNoteDraft, EditNoteIssue, FormSession, LanguageForm, ListFilter, ListQuery, MAP_CONTENT_SECURITY_POLICY,
    NewNoteDraft, NewNoteIssue, SignedIn, StatusPage, UndoDeletion, account_page, confirm_deletion, delete_note,
    deletion_entry, deletion_status, edit_note, export_notes, language_switch, marketing_router, new_note,
    notebook_assets, notes_map, owned_note, owned_notes, parse_observed_time, parse_tag_text, provider_handoff,
    saved_note, status_page,
};
#[cfg(feature = "local-dev")]
pub use routes::{Notebook, NotebookUnavailable, notebook_router};
