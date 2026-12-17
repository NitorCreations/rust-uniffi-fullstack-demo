//! Embed build identity for every Fieldlog binary and the mobile Rust core.

use std::env;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

#[allow(
    dead_code,
    reason = "unused when another build script includes this file as a module"
)]
fn main() {
    emit_build_identity();
}

/// Set `VERSION_STRING` and the other Git and build metadata variables for the crate being built.
pub fn emit_build_identity() {
    println!("cargo::rerun-if-env-changed=DEPLOY_TAG");
    println!("cargo::rerun-if-env-changed=GIT_COMMIT");
    println!("cargo::rerun-if-env-changed=GIT_BRANCH");
    if env::var("CARGO_PKG_NAME").as_deref() == Ok("fieldlog-core") {
        println!("cargo::rustc-check-cfg=cfg(fieldlog_release_artifact)");
        println!("cargo::rerun-if-env-changed=FIELDLOG_REQUIRE_RELEASE_CORE");
        if env::var("FIELDLOG_REQUIRE_RELEASE_CORE").as_deref() == Ok("1") {
            println!("cargo::rustc-cfg=fieldlog_release_artifact");
        }
    }

    watch_git_path("HEAD", false);
    watch_git_path("packed-refs", false);
    let branch = git(&["symbolic-ref", "--quiet", "HEAD"]);
    if let Some(reference) = &branch {
        watch_git_path(reference, true);
    }

    let git_commit = env::var("GIT_COMMIT")
        .ok()
        .and_then(|value| one_line(&value))
        .or_else(|| git(&["rev-parse", "HEAD"]))
        .unwrap_or_else(|| "unknown".into());
    let git_branch = env::var("GIT_BRANCH")
        .ok()
        .and_then(|value| one_line(&value))
        .or_else(|| {
            git(&["rev-parse", "--abbrev-ref", "HEAD"])
                .map(|branch| if branch == "HEAD" { "detached".into() } else { branch })
        })
        .unwrap_or_else(|| "unknown".into());
    let build_time = command_output("date", &["-u", "+%Y-%m-%dT%H:%M:%SZ"]).unwrap_or_else(|| "unknown".into());
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let rust_version = command_output(rustc, &["--version"]).unwrap_or_else(|| "unknown".into());
    let deploy_tag = env::var("DEPLOY_TAG")
        .ok()
        .and_then(|value| one_line(&value))
        .unwrap_or_else(|| "local".into());
    let short_commit: String = git_commit.chars().take(12).collect();
    let version = env!("CARGO_PKG_VERSION");
    let version_string = format!("{version} · {git_branch} · {short_commit} · {build_time}");

    for (name, value) in [
        ("BUILD_TIME", build_time),
        ("GIT_BRANCH", git_branch),
        ("GIT_COMMIT", git_commit),
        ("RUST_VERSION", rust_version),
        ("DEPLOY_TAG", deploy_tag),
        ("VERSION_STRING", version_string),
    ] {
        println!("cargo::rustc-env={name}={value}");
    }
}

fn watch_git_path(name: &str, watch_parent_if_missing: bool) {
    if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", name]) {
        let path = Path::new(&path);
        if path.exists() {
            println!("cargo::rerun-if-changed={}", path.display());
        } else if watch_parent_if_missing && let Some(parent) = path.ancestors().skip(1).find(|path| path.is_dir()) {
            println!("cargo::rerun-if-changed={}", parent.display());
        }
    }
}

fn git(args: &[&str]) -> Option<String> {
    command_output("git", args)
}

fn command_output(program: impl AsRef<OsStr>, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if output.status.success() {
        one_line(&String::from_utf8_lossy(&output.stdout))
    } else {
        None
    }
}

fn one_line(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && !value.contains(['\n', '\r'])).then(|| value.to_owned())
}
