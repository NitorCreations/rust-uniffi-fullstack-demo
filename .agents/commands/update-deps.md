---
name: update-deps
description: Update Fieldlog dependencies, then adapt the code to their release notes.
argument-hint: "[dependency|all] [version] [check-only]"
---

# Update dependencies

Move the project to newer dependency releases and adapt the code to what changed.
Arguments: $ARGUMENTS
Treat arguments or instructions appended to this command as the dependency, target version, and options.
If the arguments line still shows a literal `$ARGUMENTS` placeholder, use the text the user wrote after the command.
Without a dependency, or with `all`, refresh every dependency.
A named dependency with a version such as `1.2.0` or `v1.2.0` selects that release.
A named dependency without a version selects its latest release.
`check-only` reports the available updates, the breaking changes, and the code they touch, without editing anything.

Dependencies live in these manifests and lockfiles:

- **Rust**: `[workspace.dependencies]` in the root `Cargo.toml` and `Cargo.lock`.
  Member crates inherit versions with `workspace = true`.
  Git dependencies in `[workspace.dependencies]` have no version and move only through `Cargo.lock`.
  When an update raises `rust-version` in `Cargo.toml`,
  check that the digest-pinned Rust builder images in `infra/backend.Dockerfile` still satisfy it.
  `fuzz/` is a separate workspace with its own `fuzz/Cargo.toml` and `fuzz/Cargo.lock`.
  Refresh it with `cargo update --manifest-path fuzz/Cargo.toml`.
- **Web (Bun)**: `web/package.json` and `web/bun.lock`.
  The Bun version is pinned in `.bun-version` and the `packageManager` field of `web/package.json`,
  and both must move together.
  `htmx.org`, `leaflet`, and `playwright-core` are exact pins.
  After an `htmx.org` or `leaflet` update, refresh the vendored copy with `bun run --cwd web vendor:htmx`
  or `bun run --cwd web vendor:leaflet`.
- **Python (uv)**: the `dev` dependency group in `pyproject.toml` and `uv.lock`.
  Scripts with third-party dependencies declare them inline (PEP 723).
- **Android**: `android/gradle/libs.versions.toml` and the Gradle wrapper.
  Update them only when they are named or `all` is requested, and verify with the Android build.

Keep the rules in `AGENTS.md`:
use Bun rather than Node tooling, `uv` for Python, and `--locked` for every `cargo install`.
Do not add compatibility code for older app builds or local data as part of an update.

## Find the releases

1. Read the current versions from the manifests.
2. List the available releases, for example with `cargo outdated`, `cargo search`, `bun outdated --cwd web`,
   `uv tree --outdated`, `gh release list -R <owner>/<repo>`, or the package registry.
   Stop and report if nothing newer than the current versions exists.
3. For each dependency with a major or otherwise breaking update, and for any named dependency,
   read the full notes of every release after the current one up to the target, not only the latest,
   because breaking changes accumulate across skipped releases.
4. Collect the breaking changes, deprecations, renamed or removed APIs, changed default features,
   and new minimum toolchain versions.

## Update the pins and lockfiles

1. Set any named Rust dependency to the target as a full `major.minor.patch` version in `[workspace.dependencies]`,
   and move coupled crates together, such as the `opentelemetry` family, `sqlx` and `jiff-sqlx`,
   or the `utoipa` family.
2. Run `cargo upgrade -i` from the repository root to raise the Rust requirements
   (`-i` is `--incompatible`, which also takes semver-breaking releases).
   It skips exact pins on its own.
   It requires `cargo-edit` (`cargo install --locked cargo-edit`).
3. Run `cargo update` to refresh `Cargo.lock`.
4. Run `bun update --cwd web` (or `bun update --cwd web <package>@<version>`) to refresh `web/bun.lock`.
5. Run `uv lock --upgrade` (or `uv lock --upgrade-package <name>`) to refresh `uv.lock`, then `uv sync`.

Summarize the results for the user:
list every dependency that changed version, and flag any major bump for review.

## Adapt the code

1. Build everything the update touches:
   `SQLX_OFFLINE=true cargo build --locked --workspace`, `bun check --cwd web`,
   and for core or UniFFI changes `./scripts/build-android.sh`, `cd android && ./gradlew assembleDebug`,
   and `./scripts/build-ios.sh` with the iOS build on macOS.
   Fix each compile error at its cause, following the migration advice in the release notes.
2. Search the code for every API that the notes list as changed, removed, or renamed,
   because not every break is a compile error.
   Behavior changes in defaults, parsing, error types, TLS, and I/O can alter how the program or its tests behave.
3. After a `uniffi` update, regenerate bindings for both apps,
   and keep `crates/uniffi-bindgen/src/swift/upstream-async.swift` identical to the new upstream helper.
   After an `sqlx` update, check `.sqlx/` with `./scripts/build-backend.sh --check`.
4. Look for improvements the notes make possible, and apply the small ones that are clearly better:
   a new API that replaces a local workaround, a bug fix that makes a workaround unnecessary,
   or a new option that matches an existing custom implementation.
   List larger or debatable improvements for the user instead of doing them.
   Do not change user-visible behavior without asking, and report any such change the update forces.
5. Keep `AGENTS.md` and the READMEs accurate if the update changes what they state.
   Write them as current state, not as a changelog.

## Verify

1. Run the formatter, linter, and tests for every affected area, following `.agents/commands/all-checks.md`,
   including `cargo deny check` for Rust updates.
2. Do not widen tolerances or edit expectations to make a test pass.
   A failing test after the update is either a real regression or a deliberate upstream change:
   find out which, and report it.

## Report

Do not commit unless the user asks.
When committing, follow `.agents/rules/commit-messages.md`:
a plain Rust lockfile refresh uses the `cargo update` message, and code adaptations get their own area-prefixed commits.
Summarize:

- the old and new versions of each changed dependency, with major bumps called out,
- each code change and the release note that required it,
- improvements applied and improvements left for the user to decide,
- the verification that ran and its results, and anything that could not run.
