//! Compile-time build metadata for the running backend.

use api_types::VersionResponse;

/// Human-readable package version, Git branch, short commit SHA, and UTC build time.
pub const VERSION_STRING: &str = env!("VERSION_STRING");

/// Full build identity exposed by the version endpoint.
#[must_use]
pub fn build_info() -> VersionResponse {
    VersionResponse {
        package: env!("CARGO_PKG_NAME").to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        version_string: VERSION_STRING.to_owned(),
        build_time: env!("BUILD_TIME").to_owned(),
        git_branch: env!("GIT_BRANCH").to_owned(),
        git_commit: env!("GIT_COMMIT").to_owned(),
        rust_version: env!("RUST_VERSION").to_owned(),
        deploy_tag: env!("DEPLOY_TAG").to_owned(),
    }
}
