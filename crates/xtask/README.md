# Fieldlog `xtask`

Parallel local test and verification runner for the Fieldlog repository.
The runner itself is the [`cli-tools-xtask`](https://github.com/Esgrove/cli-tools/tree/main/crates/xtask) library.
This crate only adds the Fieldlog builtins that are awkward to express as commands:

- `ensure-web-deps` installs the web JS/TS dependencies with Bun when the check tools are missing.
- `prepare-android-emulator` selects, creates, or boots the dedicated `Fieldlog_UI_Tests` emulator
  and exports its serial as `${ANDROID_SERIAL}`.
- `prepare-ios-simulator` selects, creates, and boots the dedicated `Fieldlog Tests` simulator
  and exports its UDID as `${IOS_SIMULATOR_ID}`.
- `rust-tests` runs the workspace tests with `cargo nextest` when installed,
  `cargo llvm-cov` with `--coverage`, and a disposable Postgres container with `--e2e`,
  which is removed afterwards and on Ctrl-C.

The `oxfmt` and `oxlint` tasks run the `format:check` and `lint` scripts of `web/package.json`,
which holds the one list of JS/TS paths they check.

The task graph, flags, and conditions live in [`xtask.toml`](../../xtask.toml) at the repository root.
Edit it to add or adjust tasks, priorities, dependencies, or resource locks without rebuilding Rust code.

## Usage

Run through the root wrapper script, the Cargo alias,
the installed `fieldlog-xtask` binary (`cargo install --locked --path crates/xtask`),
or the generic `xtask` binary from cli-tools, which hands the run over to this crate:

```shell
./test.sh --help
cargo xtask --help
fieldlog-xtask --help
xtask --help
```

`./test.sh` uses the installed binary only when it was built from the current runner sources and `Cargo.lock`.
Otherwise it runs `cargo xtask` and prints the command that updates the installed copy.
`fieldlog-xtask source-digest` prints the digest that this check compares.
Editing `xtask.toml` needs no reinstall.

Common invocations:

```shell
# Default offline checks (shell tests + Rust workspace tests)
./test.sh

# Full local verification with parallel Android, iOS, web, and static checks
./test.sh --all

# Preview the resolved task graph without running commands
./test.sh --dryrun --all --e2e --coverage

# Fuzz every target in fuzz/ for 60 seconds each (needs cargo-fuzz and a nightly toolchain)
./test.sh --fuzz

# Mutation-test the Rust workspace in disposable Postgres (needs cargo-mutants and Docker, takes hours)
./test.sh --mutants

# Run a focused scope or specific tasks with their prerequisites
./test.sh --all --scope mobile
./test.sh --all cargo-fmt cargo-clippy rust-tests

# List every task, and what each depends on
./test.sh list --verbose
```

The Android unit tests and the iOS tests have a separate `-coverage` variant that replaces them with `--coverage`.

Output adapts to the terminal with an interactive progress view, a CI log stream, or plain lines,
and `--output`, `--color`, and `--tail-lines` override the detection.
Full unmodified output for every task is written to `target/test-logs/<run-id>/<task-id>.log`.
Each task's result is printed when it finishes,
and the run ends with a recap of the failed tasks, including log tails and a re-run command,
followed by the totals, the log directory, and the coverage report paths.

## Testing the Runner

```shell
cargo test -p xtask
cargo clippy -p xtask --all-targets -- -Dwarnings
```
