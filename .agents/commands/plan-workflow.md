---
name: plan-workflow
description: Create or adjust implementation plans following Fieldlog scope, commit, testing, coding guideline, and verification standards. Use whenever Plan Mode is active or when creating, updating, or refining an implementation plan.
argument-hint: "[goal or plan to adjust]"
---

# Plan implementation work

Apply these standards whenever Plan Mode is active, when authoring a new implementation plan,
or when adjusting an existing plan.
Arguments: $ARGUMENTS
Treat arguments or instructions appended to this command as the goal, scope, or plan to adjust.
If the arguments line still shows a literal `$ARGUMENTS` placeholder, use the text the user wrote after the command.

## Creating or adjusting a plan

- When creating a new plan, structure every task, test, commit, and verification step around the rules below.
- When adjusting an existing plan, preserve the requested scope and technical direction
  while adding any missing scope, commit, regression test, coding guideline, or verification steps.
- Keep plans proportional to the task complexity without omitting the required testing, commit, or verification steps.

## Scope

- Plan for the full scope the user asked for.
  Do not infer a narrower scope from the open file, the current directory, or the most recent discussion.
- Put shared request and response types and validation in `crates/api-types`,
  and mobile business logic in `crates/core`, so the backend, iOS, and Android stay in sync.
  Plan Swift and Kotlin changes only for presentation, UI state, and platform adapters.
- When a change touches the core's exported UniFFI API, plan the matching iOS and Android app changes together,
  with tests on both platforms.
- When a change touches backend SQL or `backend/schema.sql`, plan the `.sqlx/` refresh in the same commit
  and a fresh local database from `backend/schema.sql` instead of migration files or backfills.
- Do not plan compatibility code for older app builds, their persisted local data, or old local databases.
- Read the agent instructions of every touched project before planning its changes:
  root `AGENTS.md` and the READMEs of the touched areas (`backend/`, `crates/*/`, `web/`, `ios/`, `android/`, `infra/`).

## Task and commit structure

- Structure each subitem or task as one or more logical, self-contained commits.
- Follow `.agents/rules/commit-messages.md` and `.agents/commands/commit.md` for commit splitting and message format.
- Use the area prefix when appropriate, such as `backend:`, `core:`, `web:`, `ios:`, `android:`, `infra:`,
  `api-types:`, `docs:`, `ci:`, or `build:`, and never use `feat:` or `chore:`.
- Include a concise commit body explaining what changed and why.
- Stage with explicit paths, and do not amend existing commits or push changes unless explicitly asked.

## Bugfix and shortcoming tests

- Whenever a task fixes an identified bug, issue, or shortcoming,
  plan test cases that reproduce the issue before implementing the fix.
- Confirm those tests fail against the existing behavior,
  then verify they pass after the fix to demonstrate the resolution and prevent future regressions.
- Follow the testing conventions in `AGENTS.md` and `.agents/rules/code-organization.md`:
  prefer Rust tests (unit tests beside the code and backend integration tests in `backend/tests/`),
  then native Android and iOS tests, and Bun and Playwright tests in `web/` for browser journeys.
  Do not plan Python test or probe scripts for behavior those tests can verify.
- Do not plan implementation-specific expected values or widened tolerances to make divergent results pass.
  When a fix changes fixtures or expected output, regenerate only the affected entries.

## Per-task lightweight verification

- Require lightweight, targeted checks and tests for each task and commit
  rather than deferring all validation to the end.
- Prefer fast scoped checks for the affected area, such as:
  - `cargo test -p <package>` and `cargo clippy --workspace --all-targets -- -Dwarnings` for Rust changes.
  - `./scripts/build-backend.sh` to refresh `.sqlx/` after SQL or schema changes,
    and `./scripts/build-backend.sh --check` to verify it.
  - `./scripts/build-ios.sh` and `./scripts/build-android.sh` to regenerate bindings
    after the core's exported API changes, then `cd android && ./gradlew assembleDebug` and the iOS build on macOS.
  - `bun check --cwd web`, `oxfmt`, and `oxlint` for JS/TS changes, and `./test.sh --web` for browser journeys.
  - `shfmt` and `shellcheck -x` for shell scripts, and `uv run --frozen ruff check` for Python scripts.
  - `slb` on touched Markdown, comments, and doc comments.
- Require running the repository pre-commit hooks (`prek`, configured in `.pre-commit-config.yaml`) for each commit.

## Coding guidelines

Plan for the repository's organization, style, and documentation conventions from the start
rather than deferring cleanup to the end:

- **Structure and boundaries**: keep reusable backend code in the library and `backend/src/main.rs` on startup,
  shared HTTP primitives in `crates/web-common` and `crates/service-runtime`, and narrow visibility.
  Follow the Rust item order in `.agents/rules/code-organization.md`:
  constants, structs, enums, impls in type order with constructors first, public functions, private functions, tests.
  Treat around 1000 lines of non-test code as a signal to inspect concerns, not a hard limit.
- **Style and APIs**: respect the workspace lints,
  with no unwraps, panics, unchecked indexing, or unchecked arithmetic in production code.
  Use `thiserror` in libraries and `Result<_, ApiError>` in backend handlers,
  FFI-friendly UniFFI types with no exported error field named `message`,
  and `sqlx::query!` or `sqlx::query_as!` for static SQL.
- **Docs, comments, and config**: module docs, public item docstrings with `# Errors` sections,
  current-state comments, semantic line breaks, and README updates when commands, configuration, or setup change.
  Follow the shell script rules (`common.sh`, `parse_args`, short and long options) for new or changed scripts.
- **Guideline check for larger edits**: when a task adds modules, changes public APIs, or refactors existing code,
  include a lightweight guideline pass over the changed files matching `.agents/commands/guidelines-review.md`,
  using `AGENTS.md`, `.agents/rules/code-organization.md`, and `.agents/rules/comments.md` as authority.

## Final full verification

- Always include a final task after all implementation items are complete to run the full applicable checks,
  tests, builds, and lints, following `.agents/commands/all-checks.md`.
- Require fixing any findings, warnings, formatting issues, or test failures surfaced by the full run before finishing.

## Plan checklist

Before presenting or updating a plan, verify that it covers:

- [ ] The full requested scope, with shared tests for shared behavior across the backend, core, and both apps
- [ ] Each subitem or task maps to one or more logical commits with area prefixes and a concise commit body
- [ ] Every bugfix or shortcoming task writes reproducing tests first, then verifies the fix and prevents regression
- [ ] Each task includes targeted lightweight checks, tests, and pre-commit hooks
- [ ] SQL changes refresh `.sqlx/`, and exported core API changes regenerate bindings and rebuild both apps
- [ ] Implementation tasks explicitly adhere to repository coding and documentation guidelines
- [ ] A final task runs the full applicable checks, tests, builds, and lints and fixes any findings or errors
