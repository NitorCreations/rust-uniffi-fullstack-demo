//! Binary entrypoint: configuration, logging, maintenance mode, and operating-system shutdown signals.

use anyhow::{Context, Result};
use clap::Parser;
use fieldlog_service_runtime::{LogFormat, init_tracing, shutdown_signal};

use backend::{Config, Server};

/// Fieldlog REST API and web notebook server.
///
/// Configuration comes from environment variables, listed in `backend/README.md`.
#[derive(Debug, Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version = env!("VERSION_STRING"))]
struct Cli {
    /// Run one bounded maintenance pass without serving requests, then exit.
    #[arg(long)]
    run_maintenance: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = Config::from_env().map_err(anyhow::Error::new)?;
    let log_format = LogFormat::from_env().context("failed to load log configuration")?;
    // Dependency debug logs can contain URLs, SQL or protocol frames. Production uses first-party events only.
    init_tracing(config.environment, log_format, "off,backend=info,fieldlog_backend=info");

    if cli.run_maintenance {
        Server::run_maintenance(config).await.map_err(anyhow::Error::new)?;
    } else {
        let server = Server::bind(config).await.map_err(anyhow::Error::new)?;
        server.run(shutdown_signal()).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use clap::error::ErrorKind;

    use super::Cli;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["fieldlog-backend"], args].concat())
    }

    #[test]
    fn serves_unless_maintenance_is_requested() {
        assert!(!parse(&[]).unwrap().run_maintenance);
        assert!(parse(&["--run-maintenance"]).unwrap().run_maintenance);
    }

    #[test]
    fn rejects_repeated_and_unknown_arguments() {
        for (args, kind) in [
            (
                &["--run-maintenance", "--run-maintenance"][..],
                ErrorKind::ArgumentConflict,
            ),
            (&["--unknown"], ErrorKind::UnknownArgument),
            (&["serve"], ErrorKind::UnknownArgument),
        ] {
            assert_eq!(parse(args).unwrap_err().kind(), kind, "{args:?}");
        }
    }

    #[test]
    fn prints_help_and_the_build_version() {
        for flag in ["-h", "--help"] {
            let help = parse(&[flag]).unwrap_err();
            assert_eq!(help.kind(), ErrorKind::DisplayHelp);
            assert!(help.to_string().contains("--run-maintenance"));
        }
        for flag in ["-V", "--version"] {
            let version = parse(&[flag]).unwrap_err();
            assert_eq!(version.kind(), ErrorKind::DisplayVersion);
            assert!(version.to_string().contains(env!("VERSION_STRING")));
        }
    }
}
