//! Fieldlog's parallel local test runner (`./test.sh`, `cargo xtask`, or the installed `fieldlog-xtask` binary).
//!
//! Runs the task graph in `xtask.toml` with the `cli-tools-xtask` library
//! and registers the Fieldlog builtins for web dependencies, mobile devices, and the Rust tests.

mod builtins;
mod disposable_postgres;
mod mobile;

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

use clap::{ArgAction, Parser, Subcommand};
use cli_tools_xtask::{Runner, TaskContext};

/// Wrapper around the `cli-tools-xtask` CLI with Fieldlog's own version string and subcommand.
///
/// The library handles every other argument, including the top-level help.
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
    /// Task IDs and flags that the library reads from the process environment.
    #[arg(allow_hyphen_values = true, trailing_var_arg = true)]
    runner_args: Vec<OsString>,
}

/// Subcommands that this wrapper adds to the library's CLI.
#[derive(Debug, Subcommand)]
enum Command {
    /// Print the digest of the sources this binary was built from, which `test.sh` compares with the checkout.
    #[command(version = env!("VERSION_STRING"))]
    SourceDigest {
        /// Print help.
        // Disabling the top-level help flag also disables the automatic one here.
        #[arg(short, long, action = ArgAction::Help)]
        help: Option<bool>,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Some(Command::SourceDigest { .. }) => {
            println!("{}", env!("XTASK_SOURCE_DIGEST"));
            ExitCode::SUCCESS
        }
        None => runner().run(),
    }
}

/// Task runner with the Fieldlog builtins registered.
fn runner() -> Runner {
    Runner::new()
        .builtin("ensure-web-deps", builtins::ensure_web_dependencies)
        .builtin("prepare-android-emulator", mobile::prepare_android_emulator)
        .builtin("prepare-ios-simulator", |context: &TaskContext, log_path: &Path| {
            mobile::prepare_ios_simulator(context, context.flag("show-ui"), log_path)
        })
        .builtin("rust-tests", builtins::rust_tests)
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use clap::error::ErrorKind;

    use super::{Cli, Command};

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["fieldlog-xtask"], args].concat())
    }

    #[test]
    fn prints_the_build_version() {
        for flag in ["-V", "--version"] {
            let version = parse(&[flag]).unwrap_err();
            assert_eq!(version.kind(), ErrorKind::DisplayVersion);
            assert!(version.to_string().contains(env!("VERSION_STRING")));
        }
    }

    #[test]
    fn recognizes_the_source_digest_subcommand() {
        assert!(matches!(
            parse(&["source-digest"]).unwrap().command,
            Some(Command::SourceDigest { .. })
        ));
        for (argument, kind) in [
            ("-h", ErrorKind::DisplayHelp),
            ("--help", ErrorKind::DisplayHelp),
            ("--unknown", ErrorKind::UnknownArgument),
            ("cargo-fmt", ErrorKind::UnknownArgument),
        ] {
            assert_eq!(
                parse(&["source-digest", argument]).unwrap_err().kind(),
                kind,
                "{argument}"
            );
        }
    }

    #[test]
    fn passes_task_ids_and_flags_to_the_library() {
        for args in [
            &[][..],
            &["-h"],
            &["--help"],
            &["help"],
            &["--unknown"],
            &["-ace", "--dryrun"],
            &["--all", "cargo-fmt", "cargo-clippy", "--jobs", "2"],
            &["list", "--verbose"],
        ] {
            let cli = parse(args).unwrap();
            assert!(cli.command.is_none(), "{args:?}");
            assert_eq!(cli.runner_args, args);
        }
    }
}
