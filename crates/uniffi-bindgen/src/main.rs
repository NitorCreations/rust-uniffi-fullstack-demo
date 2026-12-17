//! `cargo run -p uniffi-bindgen -- generate ...`.

mod swift_cancellation;

use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};

/// Wrapper around the upstream `uniffi-bindgen` CLI with Fieldlog's own version string and subcommand.
///
/// Upstream handles every other argument, including the top-level help.
#[derive(Debug, Parser)]
#[command(
    name = env!("CARGO_BIN_NAME"),
    version = env!("VERSION_STRING"),
    disable_help_flag = true,
    disable_help_subcommand = true,
    subcommand_precedence_over_arg = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Arguments that upstream reads from the process environment.
    #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
    upstream_args: Vec<OsString>,
}

/// Arguments of `patch-swift-cancellation`.
#[derive(Debug, Args)]
struct PatchSwiftCancellation {
    /// Generated Swift file to patch in place.
    swift_file: PathBuf,
    /// Print help.
    // Disabling the top-level help flag also disables the automatic one here.
    #[arg(short, long, action = ArgAction::Help)]
    help: Option<bool>,
}

/// Subcommands that this wrapper adds to the upstream CLI.
#[derive(Debug, Subcommand)]
enum Command {
    /// Make generated Swift bindings forward task cancellation to Rust.
    #[command(version = env!("VERSION_STRING"))]
    PatchSwiftCancellation(PatchSwiftCancellation),
}

fn main() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        Some(Command::PatchSwiftCancellation(PatchSwiftCancellation { swift_file, .. })) => {
            let source = fs::read_to_string(&swift_file)?;
            let patched = swift_cancellation::patch(&source)?;
            fs::write(&swift_file, patched)?;
        }
        None => uniffi::uniffi_bindgen_main(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser as _;
    use clap::error::ErrorKind;

    use super::{Cli, Command};

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["uniffi-bindgen"], args].concat())
    }

    #[test]
    fn patches_one_swift_file() {
        let Some(Command::PatchSwiftCancellation(options)) =
            parse(&["patch-swift-cancellation", "Core.swift"]).unwrap().command
        else {
            panic!("expected the patch subcommand");
        };
        assert_eq!(options.swift_file, Path::new("Core.swift"));

        for (args, kind) in [
            (&["patch-swift-cancellation"][..], ErrorKind::MissingRequiredArgument),
            (
                &["patch-swift-cancellation", "A.swift", "B.swift"],
                ErrorKind::UnknownArgument,
            ),
            (
                &["patch-swift-cancellation", "--unknown", "A.swift"],
                ErrorKind::UnknownArgument,
            ),
            (&["patch-swift-cancellation", "-h"], ErrorKind::DisplayHelp),
            (&["patch-swift-cancellation", "--help"], ErrorKind::DisplayHelp),
        ] {
            assert_eq!(parse(args).unwrap_err().kind(), kind, "{args:?}");
        }
    }

    #[test]
    fn passes_every_other_argument_to_upstream() {
        for args in [
            &[][..],
            &["-h"],
            &["--help"],
            &["help"],
            &["--unknown"],
            &["generate", "--help"],
            &["generate", "--library", "core.dylib", "--language", "swift"],
        ] {
            let cli = parse(args).unwrap();
            assert!(cli.command.is_none(), "{args:?}");
            assert_eq!(cli.upstream_args, args);
        }
    }

    #[test]
    fn prints_the_build_version() {
        for args in [
            &["-V"][..],
            &["--version"],
            &["patch-swift-cancellation", "-V"],
            &["patch-swift-cancellation", "--version"],
        ] {
            let version = parse(args).unwrap_err();
            assert_eq!(version.kind(), ErrorKind::DisplayVersion, "{args:?}");
            assert!(version.to_string().contains(env!("VERSION_STRING")));
        }
    }
}
