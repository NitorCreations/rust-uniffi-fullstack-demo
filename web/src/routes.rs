//! Marketing, preview notebook, and authenticated browser route modules.

mod assets;
mod listing;
mod marketing;
mod notebook;
mod pages;
mod templates;

pub use assets::notebook_assets;
pub use listing::{ListFilter, ListQuery};
pub use marketing::marketing_router;
#[cfg(feature = "fuzzing")]
pub use marketing::resolve_account_links;
#[cfg(feature = "local-dev")]
pub use notebook::{Notebook, NotebookUnavailable, notebook_router};
#[cfg(feature = "fuzzing")]
pub use pages::safe_return_path;
pub use pages::{
    EditNoteDraft, EditNoteIssue, FormSession, LanguageForm, MAP_CONTENT_SECURITY_POLICY, NewNoteDraft, NewNoteIssue,
    SignedIn, StatusPage, UndoDeletion, account_page, confirm_deletion, delete_note, deletion_entry, deletion_status,
    edit_note, export_notes, language_switch, new_note, notes_map, owned_note, owned_notes, parse_observed_time,
    parse_tag_text, provider_handoff, saved_note, status_page,
};

#[cfg(test)]
use marketing::{SIGNED_IN_NAV_PLACEHOLDER, VARY_COOKIE};
#[cfg(all(test, feature = "local-dev"))]
use notebook::VARY_NOTES;
#[cfg(test)]
use templates::VARY_LANGUAGE;

#[cfg(test)]
mod tests;
