//! Validate the public native configuration before packaging mobile artifacts.

use clap::Parser;
use fieldlog_core::{release_configuration, validate_native_client};

/// Validate the sign-in and API settings that a mobile core build embeds.
#[derive(Debug, Parser)]
#[command(version = env!("VERSION_STRING"))]
struct Cli {
    /// Check only the sign-in settings of a debug build, which needs no release URLs.
    #[arg(long)]
    debug: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if Cli::parse().debug {
        validate_native_client(option_env!("FIELDLOG_OIDC_ISSUER").unwrap_or_default(), false)?;
    } else {
        validate_native_client(&release_configuration()?.oidc_issuer, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use clap::error::ErrorKind;

    use super::Cli;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["check_release_configuration"], args].concat())
    }

    #[test]
    fn checks_a_release_build_unless_debug_is_given() {
        assert!(!parse(&[]).unwrap().debug);
        assert!(parse(&["--debug"]).unwrap().debug);
    }

    #[test]
    fn rejects_unknown_arguments_and_prints_help_and_version() {
        for (args, kind) in [
            (["--release"], ErrorKind::UnknownArgument),
            (["debug"], ErrorKind::UnknownArgument),
            (["-h"], ErrorKind::DisplayHelp),
            (["--help"], ErrorKind::DisplayHelp),
            (["-V"], ErrorKind::DisplayVersion),
            (["--version"], ErrorKind::DisplayVersion),
        ] {
            assert_eq!(parse(&args).unwrap_err().kind(), kind, "{args:?}");
        }
    }
}
