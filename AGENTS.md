# AGENTS.md

Guidance for coding agents working in this repository.

## Overview

Fieldlog is a developer demo:
native iPhone, iPad, and Mac (SwiftUI) and Android (Compose) apps share a Rust core through UniFFI,
plus a Rust backend (axum + sqlx + Postgres) and server-rendered web companion (Askama + htmx).
See README.md for layout and run instructions.

## Planning

When Plan Mode is active or when creating or adjusting an implementation plan,
read and follow `.agents/skills/plan-workflow/SKILL.md`.

## Agent Commands and Rules

Reusable command prompts live in [`.agents/commands/`](.agents/commands/)
and scoped rules live in [`.agents/rules/`](.agents/rules/).
`.cursor/commands`, `.claude/commands`, and `.opencode/commands` link to `.agents/commands/`.
`.agents/skills/<name>/SKILL.md` links to `.agents/commands/<name>.md` for agents that discover slash commands as skills.
`.claude/rules` links to `.agents/rules/`,
the `.mdc` files in `.cursor/rules/` link to its files because Cursor reads only `.mdc` rules there,
and `opencode.json` loads them as opencode instructions.
`CLAUDE.md` is a symlink to this file.
Edit only the canonical files in `.agents/` and `AGENTS.md`.

- `/all-checks [scope] [check-only] [e2e] [coverage]` runs the applicable verification suite
  and fixes found issues by default.
  Add `check-only` to report without applying fixes.
- `/code-review [scope] [changes|base=<ref>] [focus]` reviews current project code without editing.
- `/guidelines-review [scope] [changes|path] [check-only]`
  applies small, behavior-preserving organization and style fixes.
- `/plan-workflow [goal or plan to adjust]` creates
  or adjusts an implementation plan with commit, test, guideline, and verification steps.
- `/update-deps [dependency|all] [version] [check-only]` updates dependencies
  and adapts the code to their release notes.
- `/commit` splits completed work into logical commits using
  [`.agents/rules/commit-messages.md`](.agents/rules/commit-messages.md).

Scopes default to `all` and accept `rust`, `backend`, `core`, `web`, `ios`, `android`, `mobile`, and `infra`.
The `ios` scope covers the iPhone, iPad, and Mac apps in `ios/`.

## Rust Build and Test Commands

After making Rust changes, always run:

```shell
cargo fmt
cargo clippy --workspace --all-targets -- -Dwarnings
cargo test --workspace
```

End-to-end tests need Postgres and `DATABASE_URL`.
Follow the [workspace test instructions](docs/development.md#live-database-tests)
to use the password from the local `.env` file.

## Rust Code Organization

Keep imports at the top of each file or module, not inside functions.
Order Rust items as follows:

1. Module-level constants and statics.
2. Structs (public before private).
3. Enums (public before private).
4. Trait implementations and inherent `impl` blocks, in the order their types are defined.
5. Public functions.
6. Private functions.
7. The `#[cfg(test)]` module.

Within an `impl` block, put constructors and factories first
(`new`, `default`, `from_*`, and builder-style `with_*` methods that return `Self`).
Order the remaining methods by visibility first, then by receiver:

1. Public instance methods.
2. Public associated functions (no `self` receiver).
3. Private instance methods.
4. Private associated functions.

Keep unit tests next to the code they exercise and backend integration tests in `backend/tests/`.
Use a `proptest` property test for a rule that must hold for every input, such as an order or a round trip,
and commit the `proptest-regressions/` seed it writes when it finds a bug together with the fix.
Keep `backend/src/main.rs` focused on startup and configuration.
Put reusable backend code in the library.
Give each Rust crate a concise `README.md` covering its purpose and relevant build or test commands.

## Rust Code Style and Formatting

- Use Rust 2024 and the workspace `.rustfmt.toml` (120-column maximum).
- Prefer [Semantic Line Breaks](https://sembr.org/) in Markdown, comments, and doc comments.
  Start new sentences on a new line when practical and wrap at natural clause boundaries.
- Use descriptive names and avoid banner comments.
  Use a doc comment or a focused module to explain a group of related items.
- Document every public item, including non-obvious behavior and side effects.
  Add an `# Errors` section to fallible public functions where required.
- The root `Cargo.toml` denies `unsafe_code`, Clippy's `pedantic` and `nursery` groups,
  and restriction lints such as `unwrap_used`, `expect_used`, `panic`, and `indexing_slicing`.
  Handle errors explicitly in production code and use checked or saturating arithmetic as appropriate.
- `clippy.toml` relaxes the `unwrap`, `expect`, `panic`, and indexing restrictions in unit tests.
  Integration tests may use narrowly scoped lint exceptions where needed.
  Give every `#[allow]` or `#[expect]` a `reason = "..."` and prefer `#[expect]` for intentional exceptions.
- Use typed errors with `thiserror` in library code.
  Reserve `anyhow` for binary entry points.
  Fallible backend handlers return `Result<_, ApiError>`, which renders the shared `ErrorResponse` JSON
  instead of ad hoc error responses.
- Use `serde` derives for shared request and response types, and `jiff` for Rust timestamps outside the UniFFI boundary.

## Rules

- Prioritize testing and verification in Rust tests (`cargo test --workspace`, unit tests, and `backend/tests/`),
  followed by native Android, iOS, and web tests (using Bun and Playwright in `web/` for browser UI journeys).
  Do not add Python test or probe scripts for behavior that can be verified in Rust, Android, iOS, or web tests.
- Use Bun (pinned in `.bun-version` and `web/package.json`), never Node (`node`, `npm`, or `npx`),
  for host-side JavaScript/TypeScript tooling, scripts, and Playwright tests.
  Write host-side web scripts and tests in TypeScript (`.ts`) under `web/scripts/`,
  using `bun:test` (`*.test.ts`) for fast Docker-free unit and browser suites
  (keep browser-served assets like `web/static/notes.js` as plain JS).
  Format, lint, and type-check JS/TS with `oxfmt` (`.oxfmtrc.json`), `oxlint` (`.oxlintrc.json`),
  and `bun check` (`bun check --cwd web`).
- Use `uv` for managing and running Python scripts and Python tooling (`ruff`, `ty`).
  Do not use Flask.
  If a Python HTTP server is genuinely needed, use FastAPI instead.
- Give every Python script and shell script a short top-level comment explaining what it does
  (a module docstring in Python, or a header `#` comment in shell scripts).
- Always pass `--locked` to `cargo install`, including in setup instructions and error messages.
- Keep scripts in separate files rather than embedding them in configuration files,
  so they can be syntax-highlighted, formatted, and linted.
- Source `common.sh` in shell scripts and use `BASH_PLATFORM` (`mac`, `windows`, or `linux`)
  for platform checks unless there is a clear reason for something else.
- Put a brief doc comment immediately above every shell function.
  Explain its purpose and any non-obvious inputs or side effects.
- Never define a `main` function in a shell script.
  Handle command-line arguments only in a dedicated `parse_args` function called at the top level,
  before running the script's work.
- Parse command-line arguments in Rust with `clap` and its `derive` feature, from the workspace dependency.
  In the mobile core use it only as a dev-dependency.
- Give every binary and script that takes arguments `-h` and `--help`.
  Every Rust binary also answers `-V` and `--version` with the `VERSION_STRING` that `build.rs` sets.
- Give every option defined by a shell script both a short and a long form, and list both in its help text.
  Use `-d` and `--dryrun` for dry runs.
- Always format JSON output written to the terminal with `jq` (for example, `jq . <<< "$json"`)
  rather than printing raw compact JSON strings.
- Request/response types and validation belong in `crates/api-types`, so the backend and mobile core share them.
- Business logic belongs in `crates/core`, not in Swift or Kotlin. The apps should only render state and call the core.
- UniFFI-exported types in `crates/core` must use FFI-friendly types (String ids, `SystemTime`, records/enums).
- Never name a field `message` in an exported error enum: it breaks the Kotlin bindings.
- Don't edit generated files: `ios/Fieldlog/Generated/`, `ios/Frameworks/`, `android/app/src/main/java/uniffi/`,
  `android/app/src/main/jniLibs/`. Re-run `scripts/build-ios.sh` or `scripts/build-android.sh` instead.
- After changing the core's exported API, regenerate bindings and build both apps.
  For Android, run `cd android && ./gradlew assembleDebug`.
  iOS needs Xcode.
- Use `sqlx::query!` or `sqlx::query_as!` for static backend SQL. After changing SQL or the schema,
  [refresh and check `.sqlx/`](backend/README.md#compile-time-sql-checks)
  against Postgres initialized from `backend/schema.sql`.
  Normal builds use the checked-in metadata and do not need a connection.
- While developing the PoC schema, do not add migration files. Edit `backend/schema.sql` directly.
  Keep SQLx migration support in backend startup.
  After a schema change, replace the old local Fieldlog database with a fresh one initialized from that file.
  Do not upgrade or backfill the old database.
  Use the explicit [local reset steps](infra/README.md#stop-or-reset-the-stack).
  Startup and seeding must never delete existing data.
- Do not add compatibility for older app builds or their persisted local data during the PoC.
  When a breaking change needs a clean start, clear app data and reset disposable development databases explicitly.
