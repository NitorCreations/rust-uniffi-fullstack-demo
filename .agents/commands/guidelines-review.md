---
name: guidelines-review
description: Apply a lightweight, behavior-preserving cleanup against the project's existing organization and style rules.
argument-hint: "[all|rust|backend|core|web|ios|android|mobile|infra] [changes|path] [check-only]"
---

# Review and apply project guidelines

Check the selected code against the repository's existing guidelines and make small, justified cleanup edits.
This is lighter than a full correctness review or an all-checks run.
Arguments: $ARGUMENTS
Treat arguments or instructions appended to this command as scope, file selection, and mode.
If the arguments line still shows a literal `$ARGUMENTS` placeholder, use the text the user wrote after the command.
Default to the whole repository, applying safe fixes.
`check-only` reports without editing.

## Scope

Accept these scope selectors, case-insensitively:

- `all`, or no scope: all first-party code and configuration in the repository.
- `rust`: the Rust workspace (`backend/`, `web/src/`, and every crate under `crates/`).
- `backend`: `backend/`, `crates/api-types/`, `crates/service-runtime/`, `crates/web-common/`, and backend scripts.
- `core`: `crates/core/`, `crates/api-types/`, and `crates/uniffi-bindgen/`.
- `web`: `web/` (routes, templates, static assets, marketing site, and web scripts) and `crates/web-common/`.
- `ios`: `ios/` and iOS scripts.
- `android`: `android/` and Android scripts.
- `mobile`: both `ios` and `android`, plus `crates/core/` and `crates/uniffi-bindgen/`.
- `infra`: `infra/`, `scripts/`, `tests/`, `crates/xtask/`, `xtask.toml`,
  and root shell scripts (`common.sh`, `build.sh`, `test.sh`, `run-backend.sh`).

An explicit file or directory narrows that scope.
`changes` limits cleanup to staged, unstaged, and non-ignored untracked changes relative to `HEAD`,
plus nearby declarations that must move together for a coherent cleanup.
Do not infer `changes` from a dirty working tree.
Without a file selection, inspect the selected area as a whole.
A clean `changes` selection is a no-op, not permission for a repository-wide sweep.
Exclude generated files, build directories, and binary fixtures,
including `ios/Fieldlog/Generated/`, `ios/Frameworks/`, `ios/Fieldlog.xcodeproj/`,
`android/app/src/main/java/uniffi/`, `android/app/src/main/jniLibs/`, `.sqlx/*.json`,
and vendored `web/static/htmx.min.js`, `web/static/leaflet.js`, and `web/static/leaflet.css`.

## Preparation

Read root `AGENTS.md`, relevant area `README.md` and nested `AGENTS.md` files,
`.agents/rules/code-organization.md`, and `.agents/rules/comments.md`.
Record `git status --short` before edits.
State the selected scope and whether fixes or `check-only` mode are selected.
Use written rules and existing domain boundaries as authority.
Do not invent new conventions or edit rules to fit code.
Preserve unrelated work, and do not edit another area just because a shared formatting script checks it.
Do not stage, commit, clean build directories, or run destructive Git commands.

## Lightweight checklist

### Organization and boundaries

- Keep shared API types and validation in `crates/api-types`, shared mobile business logic in `crates/core`,
  reusable backend code in `backend/src/lib.rs` (keeping `main.rs` focused on startup/config),
  shared HTTP service and web primitives in `crates/service-runtime` and `crates/web-common`,
  and presentation/platform adapters in Swift and Kotlin.
- Keep substantial reusable types in cohesive files without mechanically demanding one type per file.
  Around 1000 lines of non-test code is a signal to inspect concerns,
  not permission for arbitrary splits or tiny new files.
  Defer large module moves or API redesigns and report them with a concrete reason.
- Follow Rust item ordering: constants, structs public-before-private, enums public-before-private,
  trait and inherent `impl` blocks in type order, public functions, private functions, and `#[cfg(test)]`.
  Within `impl` blocks, put constructors and factories first,
  then public instance methods, public associated functions, private instance methods, and private associated functions.
- Keep Rust `use` imports at file or module scope with matching `#[cfg]` gates,
  keep visibility narrow, and keep unit tests beside the code they exercise
  and backend integration tests in `backend/tests/`.
  Keep test modules at the root level, never nested inside another test module.
- Prefer small named-field structs over non-trivial tuples, named constants over magic literals,
  and renaming over shadowing that hides meaning.
- Keep shell scripts in separate files rather than embedded in configuration files,
  with `parse_args` called at the top level (no `main` function),
  both short and long option forms listed in help text, `-d`/`--dryrun` for dry runs,
  and a brief doc comment immediately above every shell function.

### Style, naming, and documentation

- Follow Rust 2024 and `.rustfmt.toml` (120-column maximum), `ios/.swiftformat` (Swift 6, 100-column maximum),
  and `android/.editorconfig` (ktlint `intellij_idea` style, 120-column maximum).
- Use descriptive full names instead of abbreviations or single-character variables, and avoid banner comments.
- Follow error-handling and lint-attribute conventions:
  `thiserror` in libraries, `anyhow` in binary entry points, `Result<_, ApiError>` in fallible backend handlers,
  `jiff` outside the UniFFI boundary, explicit error handling and checked/saturating arithmetic in production Rust,
  and `#[expect(..., reason = "...")]` over `#[allow(..., reason = "...")]`.
- Check module docs, public Rust item docstrings and `# Errors` sections,
  consistent struct-field and enum-variant docstrings, script header comments, shell function doc comments,
  and comments describing current behavior rather than change history.
- Use semantic line breaks in Markdown, comments, and doc comments, with no trailing code comments.
  Reformat comments only in code touched by the cleanup and directly related documentation.
  Preserve `slb-ignore-file` and exact upstream formatting in `crates/uniffi-bindgen/src/swift/upstream-async.swift`.
- Check that every `cargo install` invocation in scripts and documentation passes `--locked`,
  and that each Rust crate has a concise `README.md`.
- Keep dependency versions in authoritative manifests, not duplicated in prose.
- Keep literal user-facing text, localized strings, HTTP/OpenAPI/SQL contracts,
  CLI flags, and public UniFFI signatures unchanged in a style-only cleanup.
  Do not redesign user interfaces as part of a guideline pass.

## Apply safe fixes

Prefer a small coherent batch of mechanical or clearly behavior-preserving edits.
For a broad scope, inventory every selected area first, then work through bounded batches.
Do not stop after the first file and claim the whole repository was checked.
If the full cleanup cannot reasonably fit one pass, report inspected areas and deferred batches explicitly.

Preserve all observable behavior, HTTP/OpenAPI/JSON wire formats, SQL queries and `.sqlx/` metadata,
UniFFI signatures, Swift/Kotlin concurrency and lifecycle behavior, offline persistence formats, and security checks.
Do not refresh `.sqlx/`, edit `backend/schema.sql`, or weaken test assertions during a cosmetic cleanup.

Review every formatter or lint autofix carefully.
Use scoped formatting so unrelated files and pre-existing changes are not rewritten.
In `check-only` mode, do not run autofixing commands.
If a correctness bug, security defect, or risky refactor is discovered,
report it separately instead of silently expanding the task.

## Proportionate verification

After edits, required project validation still applies.
A lightweight review is not an exemption from it.

- **Rust edits**: run `cargo fmt --all --check` (or `cargo fmt --all`),
  `cargo clippy --workspace --all-targets -- -Dwarnings`,
  and `cargo test --workspace` (or targeted crate tests plus workspace clippy/build check).
- **Swift edits** (macOS): run `swiftformat --lint <paths>` (or scoped `swiftformat <paths>`),
  and build/test affected iOS targets when code (not just comments or formatting) changed.
- **Kotlin / Gradle edits**: run `./android/ktlint.sh --check <paths>` (or scoped `./android/ktlint.sh <paths>`),
  and run `bash ./android/gradlew --project-dir android testDebugUnitTest` when code changed.
- **Shell edits**: run `shfmt -d <paths>` (or `shfmt -w <paths>`) and `shellcheck -x <paths>`.
- **JS/TS edits**: run `./web/node_modules/.bin/oxfmt --check <paths>` (or without `--check`),
  `./web/node_modules/.bin/oxlint --deny-warnings <paths>`, and `bun check --cwd web` for TypeScript.
- **Python edits**: run `uv run --frozen ruff format --check <paths>` (or without `--check`),
  `uv run --frozen ruff check <paths>`, and `uv run --frozen ty check`.
- **Prose / comment edits**: run `slb` (check-only) or `slb -f` (fix) on touched files when available.
- Escalate to SQLx checks, mobile binding regeneration, or live/E2E tests if a change affects SQL, UniFFI exports,
  authentication, offline storage, or concurrency (such a change is no longer merely cosmetic).

Do not launch the full expensive suite from `.agents/commands/all-checks.md`
(such as live Docker E2E or emulator/simulator runs) by default for cosmetic changes.
Never modify developer databases, `.env`, or personal devices.
Report unavailable tools, tests not run, and platform limits honestly.

## Completion

Review the final diff for accidental behavior changes and unrelated formatting churn.
Summarize the scope actually inspected, guideline categories corrected, checks run,
and concrete remaining violations or risky changes deferred for a full review.
In `check-only` mode, provide concise file-and-line findings tied to the written rule.
Do not claim a full correctness or security audit from this lighter pass.
