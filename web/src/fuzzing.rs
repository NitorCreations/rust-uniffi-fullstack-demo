//! Entry points for the fuzz targets in `fuzz/`, compiled only with the `fuzzing` feature.
//!
//! Each function wraps one text helper that is otherwise private to the web crate.

use crate::routes;

/// The local path a language switch returns to, or the notebook for a path that could leave the site.
#[must_use]
pub fn safe_return_path(raw: &str) -> &str {
    routes::safe_return_path(raw)
}

/// A marketing page with its account markers resolved for a site with or without sign-in.
#[must_use]
pub fn resolve_account_links(html: &str, enabled: bool) -> String {
    routes::resolve_account_links(html, enabled)
}
