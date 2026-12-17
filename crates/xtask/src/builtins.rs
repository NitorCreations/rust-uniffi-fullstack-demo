//! Fieldlog builtins for the task runner: web dependency setup and the Rust workspace tests.
//!
//! The Rust tests use `cargo nextest` when available, `cargo llvm-cov` with `--coverage`,
//! and a disposable Postgres container with `--e2e`.

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use cli_tools_xtask::{CommandSpec, TaskActionResult, TaskContext, command_exists, require_command, run_capture};

use crate::disposable_postgres::DisposablePostgres;

/// The tool that runs the Rust workspace tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RustTestRunner {
    /// `cargo llvm-cov`, which also writes the coverage reports.
    LlvmCov,
    /// `cargo nextest`, followed by `cargo test --doc` for the doc tests that nextest does not run.
    Nextest,
    /// Plain `cargo test`.
    CargoTest,
}

impl RustTestRunner {
    /// Use nextest unless `no_nextest` asks not to or `nextest_installed` says it is missing.
    ///
    /// `nextest_installed` runs only when nextest is allowed.
    fn select(no_nextest: bool, nextest_installed: impl FnOnce() -> bool) -> Self {
        if !no_nextest && nextest_installed() {
            Self::Nextest
        } else {
            Self::CargoTest
        }
    }
}

/// Run the Rust workspace tests, live against a disposable Postgres container with `--e2e`.
///
/// # Errors
///
/// Returns an error if a required tool is missing, the container cannot start, or the tests fail.
pub fn rust_tests(context: &TaskContext, log_path: &Path) -> Result<TaskActionResult> {
    if context.dry_run {
        return Ok(TaskActionResult::DryRun);
    }
    let with_coverage = context.flag("coverage");
    let no_nextest = context.flag("no-nextest");
    if context.flag("e2e") {
        run_live_rust_tests(context, log_path, with_coverage, no_nextest, context.fail_fast)
    } else {
        run_rust_tests_inner(context, log_path, with_coverage, no_nextest, context.fail_fast, None)
    }
}

/// Install the web JS/TS dependencies with `bun install` when the tools the checks need are missing.
///
/// # Errors
///
/// Returns an error if Bun is missing or the install fails.
pub fn ensure_web_dependencies(context: &TaskContext, log_path: &Path) -> Result<TaskActionResult> {
    if context.dry_run {
        return Ok(TaskActionResult::DryRun);
    }
    require_command(
        "bun",
        Some("Install Bun to run web checks and Playwright tests: https://bun.sh"),
    )?;
    if web_dependencies_ready(&context.repo_root.join("web/node_modules")) {
        return Ok(TaskActionResult::Passed);
    }
    let command = CommandSpec::new("bun", &context.repo_root).args(["install", "--cwd", "web", "--frozen-lockfile"]);
    context.run_logged(&command, log_path)?;
    Ok(TaskActionResult::Passed)
}

/// Whether `node_modules` has the formatter, linter, Bun types, and Playwright that the web checks run.
fn web_dependencies_ready(node_modules: &Path) -> bool {
    node_modules.join(".bin/oxfmt").is_file()
        && node_modules.join(".bin/oxlint").is_file()
        && node_modules.join("@types/bun").is_dir()
        && node_modules.join("playwright-core").is_dir()
}

fn run_live_rust_tests(
    ctx: &TaskContext,
    log_path: &Path,
    with_coverage: bool,
    no_nextest: bool,
    fail_fast: bool,
) -> Result<TaskActionResult> {
    require_command("docker", Some("Start Docker before running --e2e live Rust tests."))?;
    let password = random_hex_24()?;
    let container = DisposablePostgres::reserve(&random_hex_24()?)?;

    let run_out = run_capture(
        &CommandSpec::new("docker", &ctx.repo_root)
            .env("POSTGRES_PASSWORD", &password)
            .args([
                "run",
                "--detach",
                "--rm",
                "--name",
                container.name(),
                "--publish",
                "127.0.0.1::5432",
                "--env",
                "POSTGRES_USER=fieldlog",
                "--env",
                "POSTGRES_DB=fieldlog",
                "--env",
                "POSTGRES_PASSWORD",
                "postgres:18-alpine",
            ]),
    )?;
    if !run_out.success {
        bail!(
            "Failed to start disposable Postgres container: {}",
            run_out.stderr.trim()
        );
    }
    let container_id = run_out.stdout.trim().to_owned();
    ctx.log_note(
        log_path,
        &format!("Started disposable Postgres container {container_id}; waiting for readiness..."),
    )?;

    let mut ready = false;
    for _ in 0..60_u32 {
        let check = run_capture(&CommandSpec::new("docker", &ctx.repo_root).args([
            "exec",
            &container_id,
            "pg_isready",
            "-qh",
            "127.0.0.1",
            "-U",
            "fieldlog",
        ]))?;
        if check.success {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    if !ready {
        bail!("Disposable Postgres container did not become ready within 60 seconds.");
    }

    ctx.log_note(log_path, "Loading backend/schema.sql into disposable Postgres...")?;
    let schema_file =
        File::open(ctx.repo_root.join("backend/schema.sql")).context("Failed to open backend/schema.sql")?;
    let psql_stderr = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("Failed to open log file {}", log_path.display()))?;
    let psql_status = Command::new("docker")
        .args([
            "exec",
            "-i",
            &container_id,
            "psql",
            "-Xq",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "fieldlog",
        ])
        .current_dir(&ctx.repo_root)
        .stdin(Stdio::from(schema_file))
        .stdout(Stdio::null())
        .stderr(Stdio::from(psql_stderr))
        .status()
        .context("Failed to load backend/schema.sql into disposable Postgres")?;
    if !psql_status.success() {
        bail!("Loading backend/schema.sql into disposable Postgres failed.");
    }

    let port_out = run_capture(&CommandSpec::new("docker", &ctx.repo_root).args(["port", &container_id, "5432/tcp"]))?;
    let database_url = loopback_database_url(&password, &port_out.stdout)?;
    run_rust_tests_inner(ctx, log_path, with_coverage, no_nextest, fail_fast, Some(&database_url))
}

/// The `postgres://` URL of the disposable database at the address that `docker port` printed.
///
/// The address must be on the loopback interface, so the tests never reach a database on another host.
fn loopback_database_url(password: &str, docker_port_stdout: &str) -> Result<String> {
    let address = docker_port_stdout.trim();
    if !address.starts_with("127.0.0.1:") {
        bail!("Expected isolated loopback Postgres address, got '{address}'.");
    }
    Ok(format!("postgres://fieldlog:{password}@{address}/fieldlog"))
}

fn run_rust_tests_inner(
    ctx: &TaskContext,
    log_path: &Path,
    with_coverage: bool,
    no_nextest: bool,
    fail_fast: bool,
    database_url: Option<&str>,
) -> Result<TaskActionResult> {
    let runner = if with_coverage {
        require_command(
            "cargo-llvm-cov",
            Some("cargo-llvm-cov not found. Install it with: cargo install cargo-llvm-cov --locked"),
        )?;
        RustTestRunner::LlvmCov
    } else {
        RustTestRunner::select(no_nextest, || command_exists("cargo-nextest"))
    };
    for command in rust_test_commands(&ctx.repo_root, runner, fail_fast, database_url) {
        ctx.run_logged(&command, log_path)?;
    }
    if with_coverage {
        ctx.add_note("Rust coverage: target/llvm-cov/html/index.html");
    }
    Ok(TaskActionResult::Passed)
}

/// The commands that run the Rust workspace tests with `runner`, in order.
///
/// With a `database_url`, the commands also run the ignored tests that need Postgres,
/// except the one that needs a production TLS setup.
fn rust_test_commands(
    repo_root: &Path,
    runner: RustTestRunner,
    fail_fast: bool,
    database_url: Option<&str>,
) -> Vec<CommandSpec> {
    let apply_env = |mut spec: CommandSpec| -> CommandSpec {
        spec = isolated_rust_env(spec);
        if let Some(url) = database_url {
            spec = spec.env("DATABASE_URL", url);
        }
        spec
    };
    let cargo = |args: &[&str]| CommandSpec::new("cargo", repo_root).args(args.iter().copied());

    match runner {
        RustTestRunner::LlvmCov => {
            let mut cov = apply_env(cargo(&["llvm-cov", "--workspace", "--no-report"]));
            if database_url.is_some() {
                cov = cov.args([
                    "--",
                    "--include-ignored",
                    "--skip",
                    "server::database::tests::isolated_production_tls",
                ]);
            }
            vec![
                cov,
                isolated_rust_env(cargo(&["llvm-cov", "report", "--html"])),
                isolated_rust_env(cargo(&["llvm-cov", "report", "--summary-only"])),
            ]
        }
        RustTestRunner::Nextest => {
            let mut nextest = apply_env(cargo(&["nextest", "run", "--workspace"]));
            if !fail_fast {
                nextest = nextest.arg("--no-fail-fast");
            }
            if database_url.is_some() {
                nextest = nextest.args([
                    "--run-ignored",
                    "all",
                    "-E",
                    "not test(=server::database::tests::isolated_production_tls)",
                ]);
            }
            vec![nextest, apply_env(cargo(&["test", "--workspace", "--doc"]))]
        }
        RustTestRunner::CargoTest => {
            let mut cmd = apply_env(cargo(&["test", "--workspace"]));
            if database_url.is_some() {
                cmd = cmd.args([
                    "--",
                    "--include-ignored",
                    "--skip",
                    "server::database::tests::isolated_production_tls",
                ]);
            }
            vec![cmd]
        }
    }
}

fn isolated_rust_env(spec: CommandSpec) -> CommandSpec {
    spec.env("SQLX_OFFLINE", "true")
        .env_remove("FIELDLOG_TEST_BASE_URL")
        .env_remove("DATABASE_URL")
}

fn random_hex_24() -> Result<String> {
    let mut bytes = [0_u8; 24];
    getrandom::fill(&mut bytes).map_err(|err| anyhow::anyhow!("Failed to generate random bytes: {err}"))?;
    let mut out = String::with_capacity(48);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::*;

    fn resolve(flags: &[&str]) -> Vec<String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let mut argv: Vec<OsString> = vec!["xtask".into(), "--config".into(), root.join("xtask.toml").into()];
        argv.extend(flags.iter().map(OsString::from));
        crate::runner().resolve_task_ids(&argv).unwrap()
    }

    #[test]
    fn default_and_full_task_selections_from_xtask_toml_are_valid() {
        let default_ids = resolve(&[]);
        assert!(default_ids.contains(&"rust-tests".to_owned()));
        assert!(default_ids.contains(&"test-setup-local-env".to_owned()));
        assert!(!default_ids.contains(&"ios-tests".to_owned()));
        assert!(!default_ids.contains(&"web-playwright".to_owned()));

        let full_ids = resolve(&["-ace"]);
        for id in ["android-ui-tests", "live-rust-tests", "web-playwright"] {
            assert!(full_ids.contains(&id.to_owned()), "{id} should run with -ace");
        }
        assert!(!full_ids.contains(&"rust-tests".to_owned()));
        assert_eq!(
            full_ids.contains(&"ios-tests-coverage".to_owned()),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn coverage_replaces_the_plain_android_and_ios_tests() {
        for (plain, coverage) in [
            ("android-lint-unit", "android-lint-unit-coverage"),
            ("ios-tests", "ios-tests-coverage"),
        ] {
            let runs_here = !plain.starts_with("ios") || cfg!(target_os = "macos");
            for (flags, enabled, disabled) in [("-a", plain, coverage), ("-ac", coverage, plain)] {
                let ids = resolve(&[flags]);
                assert_eq!(ids.contains(&enabled.to_owned()), runs_here, "{enabled} with {flags}");
                assert!(!ids.contains(&disabled.to_owned()), "{disabled} with {flags}");
            }
        }
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fieldlog-xtask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn args(command: &CommandSpec) -> Vec<&str> {
        command.args.iter().map(String::as_str).collect()
    }

    #[test]
    fn random_hex_24_returns_48_lowercase_hex_digits_that_differ_per_call() {
        let first = random_hex_24().unwrap();
        let second = random_hex_24().unwrap();
        assert_eq!(first.len(), 48);
        assert!(
            first.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
            "{first}"
        );
        assert_eq!(second.len(), 48);
        assert_ne!(first, second);
    }

    #[test]
    fn web_dependencies_are_ready_only_with_every_tool_installed() {
        let node_modules = scratch_dir("web-deps").join("node_modules");
        let required = [".bin/oxfmt", ".bin/oxlint", "@types/bun", "playwright-core"];
        assert!(!web_dependencies_ready(&node_modules));

        for missing in required {
            let _ = std::fs::remove_dir_all(&node_modules);
            std::fs::create_dir_all(node_modules.join(".bin")).unwrap();
            for path in required.iter().filter(|path| **path != missing) {
                if path.starts_with(".bin/") {
                    std::fs::write(node_modules.join(path), "#!/bin/sh\n").unwrap();
                } else {
                    std::fs::create_dir_all(node_modules.join(path)).unwrap();
                }
            }
            assert!(!web_dependencies_ready(&node_modules), "{missing} is missing");
        }

        std::fs::create_dir_all(node_modules.join("playwright-core")).unwrap();
        assert!(web_dependencies_ready(&node_modules));

        std::fs::remove_file(node_modules.join(".bin/oxfmt")).unwrap();
        std::fs::create_dir(node_modules.join(".bin/oxfmt")).unwrap();
        assert!(
            !web_dependencies_ready(&node_modules),
            "a directory is not the oxfmt binary"
        );

        std::fs::remove_dir_all(node_modules.parent().unwrap()).unwrap();
    }

    #[test]
    fn loopback_database_url_accepts_only_loopback_addresses() {
        assert_eq!(
            loopback_database_url("0123abcd", "127.0.0.1:55012\n").unwrap(),
            "postgres://fieldlog:0123abcd@127.0.0.1:55012/fieldlog"
        );
        assert_eq!(
            format!(
                "{:#}",
                loopback_database_url("0123abcd", "0.0.0.0:55012\n").unwrap_err()
            ),
            "Expected isolated loopback Postgres address, got '0.0.0.0:55012'."
        );
    }

    #[test]
    fn rust_test_runner_uses_nextest_only_when_allowed_and_installed() {
        assert_eq!(RustTestRunner::select(false, || true), RustTestRunner::Nextest);
        assert_eq!(RustTestRunner::select(false, || false), RustTestRunner::CargoTest);
        assert_eq!(
            RustTestRunner::select(true, || panic!("nextest is not looked up when it is turned off")),
            RustTestRunner::CargoTest
        );
    }

    #[test]
    fn nextest_commands_follow_fail_fast_and_the_database() {
        let root = Path::new("/repo");
        let commands = rust_test_commands(root, RustTestRunner::Nextest, true, None);
        assert_eq!(commands.len(), 2);
        assert_eq!(args(&commands[0]), ["nextest", "run", "--workspace"]);
        assert_eq!(args(&commands[1]), ["test", "--workspace", "--doc"]);
        for command in &commands {
            assert_eq!(command.program, "cargo");
            assert_eq!(command.cwd, PathBuf::from("/repo"));
            assert_eq!(command.env_set.get("SQLX_OFFLINE").map(String::as_str), Some("true"));
            assert_eq!(command.env_set.get("DATABASE_URL"), None);
            assert_eq!(command.env_remove, ["FIELDLOG_TEST_BASE_URL", "DATABASE_URL"]);
        }

        let url = "postgres://fieldlog:secret@127.0.0.1:55012/fieldlog";
        let live = rust_test_commands(root, RustTestRunner::Nextest, false, Some(url));
        assert_eq!(
            args(&live[0]),
            [
                "nextest",
                "run",
                "--workspace",
                "--no-fail-fast",
                "--run-ignored",
                "all",
                "-E",
                "not test(=server::database::tests::isolated_production_tls)"
            ]
        );
        assert_eq!(args(&live[1]), ["test", "--workspace", "--doc"]);
        for command in &live {
            assert_eq!(command.env_set.get("DATABASE_URL").map(String::as_str), Some(url));
        }
    }

    #[test]
    fn cargo_test_commands_run_ignored_tests_only_with_a_database() {
        let root = Path::new("/repo");
        let commands = rust_test_commands(root, RustTestRunner::CargoTest, false, None);
        assert_eq!(commands.len(), 1);
        assert_eq!(args(&commands[0]), ["test", "--workspace"]);

        let url = "postgres://fieldlog:secret@127.0.0.1:55012/fieldlog";
        let live = rust_test_commands(root, RustTestRunner::CargoTest, true, Some(url));
        assert_eq!(live.len(), 1);
        assert_eq!(
            args(&live[0]),
            [
                "test",
                "--workspace",
                "--",
                "--include-ignored",
                "--skip",
                "server::database::tests::isolated_production_tls"
            ]
        );
        assert_eq!(live[0].env_set.get("DATABASE_URL").map(String::as_str), Some(url));
    }

    #[test]
    fn coverage_commands_write_the_html_and_summary_reports() {
        let root = Path::new("/repo");
        let url = "postgres://fieldlog:secret@127.0.0.1:55012/fieldlog";
        let live = rust_test_commands(root, RustTestRunner::LlvmCov, true, Some(url));
        assert_eq!(live.len(), 3);
        assert_eq!(
            args(&live[0]),
            [
                "llvm-cov",
                "--workspace",
                "--no-report",
                "--",
                "--include-ignored",
                "--skip",
                "server::database::tests::isolated_production_tls"
            ]
        );
        assert_eq!(live[0].env_set.get("DATABASE_URL").map(String::as_str), Some(url));
        assert_eq!(args(&live[1]), ["llvm-cov", "report", "--html"]);
        assert_eq!(args(&live[2]), ["llvm-cov", "report", "--summary-only"]);
        for report in &live[1..] {
            assert_eq!(report.env_set.get("DATABASE_URL"), None);
            assert_eq!(report.env_set.get("SQLX_OFFLINE").map(String::as_str), Some("true"));
        }

        let local = rust_test_commands(root, RustTestRunner::LlvmCov, true, None);
        assert_eq!(args(&local[0]), ["llvm-cov", "--workspace", "--no-report"]);
    }

    #[test]
    fn selected_tasks_include_their_prerequisites() {
        let ids = resolve(&["--all", "android-ui-tests"]);
        assert_eq!(
            ids,
            ["prepare-android-emulator", "build-android-core", "android-ui-tests"]
        );
    }
}
