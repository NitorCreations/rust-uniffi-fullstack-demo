# Development guide

How to build, check, and test Fieldlog across Rust, iOS, Android, and the web.
Set up the toolchains first with the [prerequisites](../README.md#prerequisites).

## Build the workspace and apps

```shell
./build.sh
```

`./build.sh` installs the `fieldlog-xtask` runner, builds the Rust workspace (offline using `.sqlx/`),
regenerates the Kotlin bindings and Android debug APK, and on macOS regenerates the Swift bindings
and builds unsigned iOS debug apps for device and simulator and the Mac debug app.
Use `./build.sh --android` or `./build.sh --ios` to build a single platform,
add `--open` to open the built projects in Xcode and Android Studio,
or use `./build.sh --release-core` to build the debug apps with the size-optimized `release-mobile` Rust core.

## Pre-commit checks

```shell
bun install --cwd web --frozen-lockfile
prek install
prek run --all-files
```

Hooks format and lint Rust (`cargo fmt`, `cargo clippy`, `cargo test`), Swift (`swiftformat`),
Kotlin (`ktlint`), shell scripts (`shfmt`, `shellcheck`), Python (`ruff`, `ty`),
JS/TS (`oxfmt`, `oxlint`, `bun check`), and SQLx metadata (`./scripts/build-backend.sh --check`).
The SQLx hook needs Docker running.

## Tests

```shell
# Fast Rust checks
cargo fmt --check
cargo clippy --workspace --all-targets -- -Dwarnings
cargo test --workspace

# Parallel full suite (static checks, Rust, Playwright web, Android, and iOS on macOS)
./test.sh --all

# Live Postgres, TLS, seed idempotence, and client E2E tests (disposable containers)
./test.sh --e2e

# Docker-free Playwright browser tests only
./test.sh --web web-playwright

# Collect Rust, Android, and iOS coverage reports
./test.sh --all --coverage
```

`./test.sh` delegates to the Rust [`xtask`](../crates/xtask/README.md) runner configured by [`xtask.toml`](../xtask.toml).
It runs independent tasks in parallel, writes per-task logs under `target/test-logs/`,
and uses dedicated isolated test targets (`Fieldlog_UI_Tests` Android emulator and `Fieldlog Tests` iOS simulator).
Override them with `FIELDLOG_ANDROID_TEST_SERIAL` or `FIELDLOG_IOS_SIMULATOR_ID` if needed.

### Live database tests

`./test.sh --e2e` starts disposable Postgres containers on its own.
To run the live Rust tests against the local Compose database instead,
export `DATABASE_URL` with the password from the local `.env` file:

```shell
./infra/compose.sh up --wait db
. ./.env
export DATABASE_URL="postgres://fieldlog:${FIELDLOG_POSTGRES_PASSWORD}@127.0.0.1:5432/fieldlog"
cargo test -p backend --test client_e2e -- --include-ignored
```

The [backend README](../backend/README.md#run-and-test) lists the other live test targets.

### Coverage

| Platform | Tool | Report |
| --- | --- | --- |
| Rust | `cargo-llvm-cov` | `target/llvm-cov/html/index.html` |
| Android unit tests | JaCoCo (`-Pfieldlog.coverage=true`) | `android/app/build/reports/coverage/test/debug/index.html` |
| iOS unit and UI tests | Xcode code coverage | `target/ios-coverage.xcresult` |

## Property tests

[proptest](https://docs.rs/proptest) checks rules that must hold for every input against random ones,
and reduces a failure to the smallest input that still fails.
The property tests run with the unit tests in `cargo test --workspace`:

- Note sorting, date sections, and text normalization in `crates/api-types`.
- Page cursors in [`backend/src/db/tests.rs`](../backend/src/db/tests.rs).
- The offline queue in [`offline_queue_tests.rs`](../crates/core/src/offline_queue_tests.rs).
  It runs random edits, deletes, sync results, and app restarts against a real store and a simple model of it.

A failing test writes its input to a `proptest-regressions/` folder in the crate and tries it first on every later run.
Commit that file together with the fix.
Set `PROPTEST_CASES` to try more inputs than usual:

```shell
PROPTEST_CASES=10000 cargo test -p api-types
```

Fuzzing covers the parsers of untrusted bytes, which need far more inputs than a test run has time for.

## Fuzzing

[`fuzz/`](../fuzz/README.md) holds libFuzzer targets for parsers, validators, and merge logic.
They cover the shared crates, the backend, the mobile core, and the web routes.
They need `cargo-fuzz` (`cargo install cargo-fuzz --locked`) and a nightly toolchain,
so they are opt-in and not part of `./test.sh` or `./test.sh --all`.

```shell
# Fuzz every target for 60 seconds each
./test.sh --fuzz

# Fuzz selected targets for longer
./scripts/fuzz.sh --seconds 600 --target m4a_inspect --target backend_upload
```

Crashing inputs are written to `fuzz/artifacts/<target>/` and each target's output to `target/fuzz-logs/`.

## Mutation testing

[cargo-mutants](https://mutants.rs/) changes the Rust code one small piece at a time
and checks that some test fails for each change.
A mutant that no test catches points at behavior the tests do not pin down.
[`scripts/mutants.sh`](../scripts/mutants.sh) splits the mutants over parallel shards.
Each shard tests its own copy of the source tree against its own database in one disposable Postgres container,
so the tests that need Postgres run too.
It needs `cargo-mutants` (`cargo install cargo-mutants --locked`), `cargo-nextest`, `jq`, and Docker.
A whole-workspace run takes hours, so it is opt-in and not part of `./test.sh` or `./test.sh --all`.

```shell
# Mutate the whole workspace
./test.sh --mutants

# Mutate one package, one file, or only the code changed since a revision
./scripts/mutants.sh --package api-types
./scripts/mutants.sh --file 'backend/src/admission.rs'
./scripts/mutants.sh --in-diff main

# Re-test one function's mutants in a file
./scripts/mutants.sh --file 'backend/src/admission.rs' --re 'Admission::admit'
```

The run prints the totals as JSON and lists the missed mutants in `target/mutants/missed.txt`.
[`.cargo/mutants.toml`](../.cargo/mutants.toml) holds the exclusions, each with its reason.

## Working with coding agents

The repository is set up for agent-assisted development.
[`AGENTS.md`](../AGENTS.md) holds the project rules for any coding agent, and `CLAUDE.md` links to it.
[`.agents/commands/`](../.agents/commands/) holds reusable commands
such as `/all-checks`, `/code-review`, `/plan-workflow`, and `/commit`,
and [`.agents/rules/`](../.agents/rules/) holds scoped rules for code organization, comments, and commit messages.
Claude Code, Cursor, and opencode load them through links, so the canonical files live only in `.agents/`.
