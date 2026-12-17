//! Embed the build identity and a digest of the runner's sources.

use std::env;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

#[path = "../../build.rs"]
mod build_identity;

fn main() -> Result<(), Box<dyn Error>> {
    build_identity::emit_build_identity();

    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let repo_root = crate_dir
        .ancestors()
        .nth(2)
        .ok_or("crates/xtask has no repository root")?;
    println!("cargo::rustc-env=XTASK_SOURCE_DIGEST={}", source_digest(repo_root)?);
    Ok(())
}

/// SHA-256 digest of the lockfile, the crate manifest, the build scripts, and every Rust source file of the crate.
///
/// `xtask_source_digest` in `common.sh` computes the same value from a checkout,
/// as the digest of `shasum` output for the sorted repository-relative paths.
fn source_digest(repo_root: &Path) -> Result<String, Box<dyn Error>> {
    let mut paths: Vec<String> = [
        "Cargo.lock",
        "build.rs",
        "crates/xtask/Cargo.toml",
        "crates/xtask/build.rs",
    ]
    .map(str::to_owned)
    .into();
    collect_rust_sources(repo_root, "crates/xtask/src", &mut paths)?;
    paths.sort();

    let mut listing = String::new();
    for path in &paths {
        println!("cargo::rerun-if-changed={}", repo_root.join(path).display());
        writeln!(listing, "{}  {path}", hex_digest(&fs::read(repo_root.join(path))?))?;
    }
    Ok(hex_digest(listing.as_bytes()))
}

/// Add the repository-relative path of every `.rs` file below `dir`, with forward slashes on every platform.
fn collect_rust_sources(repo_root: &Path, dir: &str, paths: &mut Vec<String>) -> Result<(), Box<dyn Error>> {
    // Watching the directory also notices added files.
    println!("cargo::rerun-if-changed={}", repo_root.join(dir).display());
    for entry in fs::read_dir(repo_root.join(dir))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "source file name is not UTF-8")?;
        let path = format!("{dir}/{name}");
        if entry.file_type()?.is_dir() {
            collect_rust_sources(repo_root, &path, paths)?;
        } else if Path::new(&name).extension().is_some_and(|extension| extension == "rs") {
            paths.push(path);
        }
    }
    Ok(())
}

fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}
