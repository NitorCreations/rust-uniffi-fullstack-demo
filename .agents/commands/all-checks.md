---
name: all-checks
description: Run the complete applicable Fieldlog verification suite, fix issues, and report remaining coverage gaps.
argument-hint: "[all|rust|backend|core|web|ios|android|mobile|infra] [check-only] [e2e] [coverage] [additional instructions]"
---

# Run all checks

Run the project's checks, not just a plan or a list of commands.
Arguments: $ARGUMENTS
Treat arguments or instructions appended to this command as the requested scope, mode, and constraints.
If the arguments line still shows a literal `$ARGUMENTS` placeholder, use the text the user wrote after the command.
Default to the whole repository, fixing issues found by the checks and rerunning affected validation.
`check-only` runs non-autofixing checks and reports issues
without editing tracked source, configuration, lockfiles, test expectations, or `.sqlx/` metadata.
Do not use autofixing commands in check-only mode.
State the selected scope, opt-in tiers, and mode before starting.

## Scope and preparation

Accept these scope selectors, case-insensitively:

- `all`, or no scope:
  the whole repository, including the Rust workspace, iOS, Android, web, infrastructure, and scripts.
- `rust`: the Rust workspace (`backend/`, `web/src/`, and every crate under `crates/`),
  `.sqlx/`, `backend/schema.sql`, `Cargo.toml`, `xtask.toml`, and `deny.toml`.
  Changes to a shared crate such as `crates/api-types/`, `crates/web-common/`, or `crates/service-runtime/`
  also check its dependents.
- `backend`: `backend/`, `crates/api-types/`, `crates/service-runtime/`, `crates/web-common/`,
  `.sqlx/`, `backend/schema.sql`, `infra/`,
  and backend scripts such as `scripts/build-backend.sh`, `run-backend.sh`, `scripts/seed-db.sh`,
  `tests/test-seed-db.sh`, and `scripts/smoke-multipart.sh`.
- `core`: `crates/core/`, `crates/api-types/`, and `crates/uniffi-bindgen/`.
- `web`: `web/` (Axum/Askama routes, templates, static assets, demo site, and Bun scripts),
  `crates/web-common/`, and `backend/src/web*.rs`.
- `ios`: `ios/`, `scripts/build-ios.sh`, `scripts/verify-ios-release-core.sh`,
  and the UniFFI boundary where it affects iOS.
- `android`: `android/`, `scripts/build-android.sh`, and the UniFFI boundary where it affects Android.
- `mobile`: both `ios` and `android`, plus `crates/core/` and `crates/uniffi-bindgen/`.
- `infra`: `infra/`, `scripts/`, `tests/`, `crates/xtask/`, `xtask.toml`,
  and root shell scripts (`common.sh`, `build.sh`, `test.sh`, `run-backend.sh`).

Optional tier flags:

- `e2e`: include disposable Postgres, seed-idempotence, startup, and loopback client round-trip checks.
- `coverage`: collect Rust `cargo-llvm-cov`, Android JaCoCo, and/or iOS Xcode coverage reports for selected scopes.

Read root `AGENTS.md`, `README.md`, relevant subproject READMEs, `test.sh`, `xtask.toml`, `build.sh`,
and `.pre-commit-config.yaml` before running commands.
The current scripts are authoritative if this checklist becomes stale.

1. Record `git status --short`, the host OS and architecture, and available toolchain versions.
   Check Rust/Cargo, `cargo-nextest`, `cargo-deny`, `cargo-sqlx`, `cargo-llvm-cov`, `cargo-ndk`, Docker,
   Xcode, XcodeGen, `xcbeautify`, and SwiftFormat on macOS, Android SDK, `adb`, JDK, and ktlint,
   `shfmt`, `shellcheck`, `slb`, `prek`, `uv`, `bun`, `jq`, and `openssl`.
   Preserve existing work.
   Do not stage, commit, clean build directories unnecessarily, or run destructive Git commands.
   Do not silently install global tools, modify `.env` or local configuration, or alter toolchain defaults.
2. Check prerequisites before expensive builds, such as `web/node_modules/` for the JS/TS checks,
   a running Docker daemon for SQLx and E2E checks, and the Android SDK or Xcode for mobile builds.
   Install web dependencies with `bun install --cwd web --frozen-lockfile` only when permitted.
3. Make a checklist of every applicable tier below.
   Run independent checks separately so one failure does not hide later checks.
   Do not run competing builds in the same workspace or overlapping simulator/emulator runs concurrently.
   Preserve exit codes when capturing logs (use `set -o pipefail` when piping to `xcbeautify`).
4. Use isolated test runners and dedicated test targets only.
   Never reset or modify the user's local Postgres database volume, install apps onto personal devices,
   run UI tests against a non-dedicated Android emulator or iOS simulator containing user data,
   or install development CAs into the host trust store or onto shared devices.
5. Note that `./scripts/build-ios.sh --debug`, `./scripts/build-android.sh --debug`, and `./test.sh --all`
   regenerate gitignored debug mobile cores and bindings, replacing any generated release cores.
   `./test.sh` delegates to the `crates/xtask` runner configured by `xtask.toml`.
   It runs independent non-autofixing tasks in parallel and writes per-task logs under `target/test-logs/`.
   Task IDs given as arguments run only those tasks and their prerequisites.

## Formatting and shared tooling

Run from the repository root, scoped to the selected area:

- **Rust formatting**: `cargo fmt --all --check` (or `cargo fmt --all` when fixing).
- **Shell scripts**: `shfmt -d` (check-only) or `shfmt -w` (fix) on shell scripts excluding `android/gradlew`,
  and `shellcheck -x` on shell scripts excluding `android/gradlew`.
- **Python scripts**: `uv run --frozen ruff format --check` (check-only) or `uv run --frozen ruff format` (fix),
  `uv run --frozen ruff check` (check-only) or `uv run --frozen ruff check --fix` (fix),
  and `uv run --frozen ty check`.
- **Swift formatting** (macOS, for `all`, `mobile`, or `ios`):
  `swiftformat --lint ios` (check-only) or `swiftformat ios` (fix).
  `ios/.swiftformat` excludes generated bindings and frameworks.
- **Kotlin and Gradle formatting** (for `all`, `mobile`, or `android`):
  `./android/ktlint.sh --check` (check-only) or `./android/ktlint.sh` (fix).
  It skips generated UniFFI bindings and Gradle output.
- **Semantic line breaks**: run `slb` (check-only) or `slb -f` (fix) when installed.
  Record an explicit omission if `slb` is absent.
  Check `.agents/commands/` and `.agents/rules/` as well.
  Preserve `slb-ignore-file` in `crates/uniffi-bindgen/src/swift/upstream-async.swift`.
- **JS/TS**: `bun run --cwd web format:check` (check-only) or `bun run --cwd web format` (fix),
  `bun run --cwd web lint` (check-only) or `bun run --cwd web lint:fix` (fix), and `bun check --cwd web`.
- Do not use autofixing `prek` hooks in `check-only` mode.
  In fix mode, run `prek run --all-files` as a final check and review any hook edits before finishing.

## Rust workspace

Run from the repository root for `all`, `rust`, `backend`, `core`, `web`, or `mobile`:

1. `cargo fmt --all --check`.
2. `cargo clippy --workspace --all-targets --locked -- -Dwarnings`
   (or narrow with `-p <package>` only when inspecting a single leaf crate without shared `api-types` changes).
3. `cargo deny check` to verify advisories, licenses, bans, and sources against `deny.toml`.
4. `SQLX_OFFLINE=true cargo build --locked --workspace` to verify offline compilation without Postgres.
5. `cargo test --workspace`
   (or `cargo nextest run --workspace` followed by `cargo test --workspace --doc`, because nextest skips doctests).
   For `web`-only work, at minimum run `cargo test --locked -p fieldlog-web`.
   For `core`-only work, also verify `cargo test --locked -p uniffi-bindgen` when touching bindings or templates.
6. For `all`, `rust`, or `backend`, check compile-time SQLx metadata against disposable Postgres:
   `./scripts/build-backend.sh --check`.
   Requires a running Docker daemon and `cargo-sqlx`.
   If Docker is unavailable, report SQLx metadata verification as blocked, not passed.
   In fix mode, only refresh `.sqlx/` with `./scripts/build-backend.sh`
   when SQL or `backend/schema.sql` changed intentionally.

## Web and Python scripts

Run for `all`, `web`, or `infra`:

1. `bun run --cwd web theme:check` to verify the synced theme files.
2. `./test.sh --web` (or `bun run --cwd web test:web`) for the Docker-free Playwright browser suite.
   If no Playwright-compatible browser is available, report the browser suite as blocked, not passed.
3. `uv run --script ./scripts/check-localization.py`
   to validate the native iOS and Android catalogs and web site translations.
4. `bash ./tests/test-setup-local-env.sh` and `bash ./tests/test-setup-dev.sh` for the setup script tests.

## Live Postgres, Compose, and E2E checks

Live database and identity checks are opt-in. Do not target an existing service, volume, `.env`, or account.

1. When `e2e` is requested, run `./test.sh --e2e`.
   It checks seed idempotence, verified database transport, startup, direct Postgres,
   and multipart client round trips against freshly created databases and test-owned loopback servers.
   It removes the fixtures on exit.
2. `./test.sh --all --e2e --coverage` combines the opted-in tiers on dedicated devices.
   Never start or reset the development stack as a fallback. Report each blocked or unrun tier separately.

## Android

Run for `all`, `mobile`, or `android`:

1. `./android/ktlint.sh --check`.
2. `./scripts/build-android.sh --debug` to build native libraries and regenerate Kotlin bindings.
3. `bash ./android/gradlew --project-dir android assembleDebug lintDebug`.
4. `bash ./android/gradlew --project-dir android testDebugUnitTest`.
5. Backend-free Compose UI tests on a dedicated `Fieldlog_UI_Tests*` API 26–35 emulator.
   Reuse an emulator via `FIELDLOG_ANDROID_TEST_SERIAL` or auto-select and boot it with `test.sh` logic,
   and never run against a personal device:

   ```shell
   ANDROID_SERIAL=<serial> bash ./android/gradlew --project-dir android \
       -Pfieldlog.uiTests=true connectedDebugAndroidTest \
       -Pandroid.testInstrumentationRunnerArguments.class=dev.fieldlog.app.FieldlogUiTest
   ```

   Omit the class selector to also run the browser-callback, Keystore, native UniFFI,
   and photo-normalization instrumented tests.
   If no API 26–35 emulator or SDK image is available, report instrumented and UI tests as blocked, not passed.

## iOS (macOS only)

On non-macOS hosts, report iOS checks as unavailable on this host, never as passed.
On macOS, run for `all`, `mobile`, or `ios`:

1. `swiftformat --lint ios`.
2. `./scripts/build-ios.sh --debug` to build the debug XCFramework, patched Swift bindings, and Xcode project.
3. Unsigned Debug builds for both iOS device and simulator destinations (using `set -o pipefail` with `xcbeautify`):

   ```shell
   xcodebuild -project ios/Fieldlog.xcodeproj -scheme Fieldlog -configuration Debug \
       -derivedDataPath target/ios/build -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO build
   xcodebuild -project ios/Fieldlog.xcodeproj -scheme Fieldlog -configuration Debug \
       -derivedDataPath target/ios/build -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO build
   ```

4. Unit and UI tests on a dedicated `Fieldlog Tests` simulator
   or an explicit `FIELDLOG_IOS_SIMULATOR_ID` with no user data:

   ```shell
   xcodebuild -project ios/Fieldlog.xcodeproj -scheme Fieldlog -configuration Debug \
       -destination "platform=iOS Simulator,id=$FIELDLOG_IOS_SIMULATOR_ID" \
       -only-testing:FieldlogTests -only-testing:FieldlogUITests -parallel-testing-enabled NO test
   ```

   Report missing Xcode or simulator runtimes as blocked, not passed.

5. Mac unit and UI tests. The UI tests drive the real mouse and keyboard:

   ```shell
   xcodebuild -project ios/Fieldlog.xcodeproj -scheme FieldlogMac -configuration Debug \
       -destination 'platform=macOS' -derivedDataPath target/ios/macos-tests test
   ```

## Coverage (when requested)

- **Rust**: `cargo llvm-cov --workspace --no-report` (or `cargo llvm-cov nextest --workspace`, plus `--doc` separately),
  then `cargo llvm-cov report --html` and `cargo llvm-cov report --summary-only`
  (report at `target/llvm-cov/html/index.html`).
  For opted-in direct Postgres and startup coverage, use `./test.sh --e2e --coverage`.
  Never inherit an existing backend URL or database URL for live tests.
- **Android**: `bash ./android/gradlew --project-dir android -Pfieldlog.coverage=true createDebugUnitTestCoverageReport`
  (report at `android/app/build/reports/coverage/test/debug/index.html`).
- **iOS**: add `-enableCodeCoverage YES -resultBundlePath target/ios-coverage.xcresult` to `xcodebuild test`,
  then inspect with `xcrun xccov view --report --only-targets target/ios-coverage.xcresult`.
  Remember that mobile coverage numbers include generated UniFFI bindings, so judge app sources by per-file coverage.

## Completion and reporting

Wait for every started check and record its exit status.
Keep passing, failing, blocked, skipped, and diagnostic-only outcomes distinct,
including exact commands and working directories.
Report a check that could not run because of a missing tool, service, or platform as blocked, not passed.
Do not claim validation for another OS or architecture than the one actually checked.

Unless `check-only` was requested, diagnose and fix issues found by the checks with minimal scoped changes.
Use applicable formatters where appropriate, and inspect every autofix carefully.
Rerun failed checks and validation affected by the changes until they pass or a concrete blocker remains.
In `check-only` mode, report findings and suggested fixes without applying them.
Never weaken tests, lints, `deny.toml` policies, SQLx metadata checks, or TLS/auth assertions to obtain a pass.

Finish with a concise summary of failures first, diagnostic and coverage artifact paths,
validation gaps (such as skipped live E2E, sign-in, emulator, simulator, or non-macOS iOS checks),
the host OS and architecture actually checked,
any generated artifacts that were regenerated or replaced,
and a final `git status --short` comparison identifying any unexpected modifications.
State whether mobile debug cores were regenerated (replacing any prior release cores).
