---
description: Code organization, module boundaries, and file structure for Fieldlog
trigger: glob
globs: backend/src/**, backend/tests/**, crates/**, web/src/**, ios/Fieldlog/**, ios/FieldlogTests/**, ios/FieldlogUITests/**, ios/FieldlogMacUITests/**, android/app/src/**, scripts/**, tests/**, *.sh
paths:
  - "backend/src/**"
  - "backend/tests/**"
  - "crates/**"
  - "web/src/**"
  - "ios/Fieldlog/**"
  - "ios/FieldlogTests/**"
  - "ios/FieldlogUITests/**"
  - "ios/FieldlogMacUITests/**"
  - "android/app/src/**"
  - "scripts/**"
  - "tests/**"
  - "*.sh"
alwaysApply: false
---

# Code organization

These rules apply to first-party Rust, Swift, Kotlin, and shell sources in Fieldlog.
Never edit generated files:
`ios/Fieldlog/Generated/`, `ios/Frameworks/`, `ios/Fieldlog.xcodeproj/`,
`android/app/src/main/java/uniffi/`, `android/app/src/main/jniLibs/`, or `.sqlx/*.json`.
Regenerate them with the repository scripts instead.

## Domain and crate boundaries

- Keep shared request/response types, wire constants, and validation rules in `crates/api-types`,
  so the backend and mobile core stay in sync.
- Keep mobile business logic, HTTP transport, authentication session state,
  local notebook persistence, and offline storage in `crates/core`, not in Swift or Kotlin.
- Keep `crates/uniffi-bindgen` as a host-side build tool, never a runtime dependency of the apps or backend.
- Keep shared HTTP service bootstrap and observability in `crates/service-runtime`,
  and HTTP primitives shared by the backend and `fieldlog-web` (language negotiation, cookies) in `crates/web-common`.
  Never put shared helpers inside a binary crate.
- Keep `crates/xtask` limited to the Fieldlog builtins of the local test runner,
  and define tasks in `xtask.toml` rather than in Rust code.
- Keep `backend/src/main.rs` focused on startup, logging, configuration, and shutdown signals.
  Put reusable backend router, handler, auth, database, and server code in `backend/src/lib.rs` and its submodules.
- Keep `web/site/` self-contained as a static marketing site that can deploy
  without Rust or links to the local notebook.
  Keep Axum routes, Askama templates,
  and static assets for the notebook under `web/src/`, `web/templates/`, and `web/static/`.
- Give each Rust crate a concise `README.md` covering its purpose and relevant build or test commands.

## Rust declaration order and modules

Keep `use` imports at the top of each file or module, never inside functions.
Place platform- or config-gated imports at file scope behind the same `#[cfg]` gate as the code that uses them.
Order items within a Rust file or module as follows:

1. Module-level constants and statics (when present).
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

Additional Rust structure rules:

- Keep visibility as narrow as possible (`pub(crate)` or `pub(super)` in library crates when external export is not needed).
  A helper that only crosses into a sibling module of the same parent is `pub(super)`, not `pub`.
- Declaration sorting is subordinate to correctness and lifetime or initialization dependencies.
- Prefer small structs with descriptive named fields over tuples in struct fields, return types,
  parameters, and collections, unless the tuple is genuinely trivial or immediately obvious
  (such as a `(start, end)` range or a standard `(key, value)` pair).
- Use named constants instead of repeated or unexplained magic literals.
- Avoid shadowing variables in a way that hides meaning. Rename instead of suppressing the warning.
- Keep unit tests next to the code they exercise and backend integration tests in `backend/tests/`.
- Never nest modules inside test modules.
  Every test module is a separate root-level `#[cfg(test)]` module, and none is wrapped in a parent `mod tests`.
- When several files share test helpers,
  put them in a `#[cfg(test)]` gated module such as `test_helpers.rs` declared from the parent module.
- Use typed errors derived with `thiserror` in library code, and reserve `anyhow` for binary entry points.
  Fallible backend handlers return `Result<_, ApiError>`, rendering the shared `ErrorResponse` JSON.
- Use `serde` derives for shared request and response types, and `jiff` for Rust timestamps outside the UniFFI boundary.
- Respect workspace lints, including `unsafe_code`, `pedantic`, `nursery`,
  and restriction lints such as `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`,
  `arithmetic_side_effects`, and `string_slice`.
  Handle errors explicitly in production code and use checked or saturating arithmetic where appropriate.
  Give every `#[expect]` or `#[allow]` a `reason = "..."`, and prefer `#[expect]` for intentional exceptions.

## UniFFI boundary

- UniFFI-exported types in `crates/core` must use FFI-friendly types (`String` ids, `SystemTime`, records, and enums).
- Never name a field `message` in an exported error enum, because it conflicts with Kotlin's `Exception.message`.
- After changing the core's exported API, regenerate bindings with `./scripts/build-ios.sh`
  and `./scripts/build-android.sh`, and rebuild both mobile apps.
- Keep `crates/uniffi-bindgen/src/swift/upstream-async.swift` byte-for-byte identical to UniFFI's generated helper
  (aside from its leading `slb-ignore-file` directive) so Swift task cancellation patching stays verifiable.

## SQL and schema

- Use `sqlx::query!` or `sqlx::query_as!` for static backend SQL.
- While developing the PoC schema, edit `backend/schema.sql` directly instead of adding migration files,
  while keeping SQLx migration support in backend startup.
- Refresh `.sqlx/` metadata with `./scripts/build-backend.sh` after changing queries or the schema,
  and commit the updated metadata with the SQL changes.

## Mobile apps (Swift and Kotlin)

- Native apps own presentation, UI state, platform adapters
  (Keychain/Keystore, system browser auth, camera/photo import, one-time location capture, and map rendering),
  and localization.
  Do not duplicate core validation or sync business logic in Swift or Kotlin.
- Keep Android build-variant and flavor code in its dedicated source sets
  (`android/app/src/maps/` versus `android/app/src/noMaps/`, and `android/app/src/debug/` versus `android/app/src/release/`).
- Keep iOS project configuration in `ios/project.yml` and regenerate `ios/Fieldlog.xcodeproj/` with `scripts/build-ios.sh`,
  or with `xcodegen generate --spec ios/project.yml --project ios` when only the spec changed.
- Format Swift with `swiftformat` according to `ios/.swiftformat` (Swift 6, 100-column max width),
  and Kotlin/Gradle scripts with `./android/ktlint.sh` according to `android/.editorconfig` (120-column max width).

## Shell scripts

- Keep scripts in separate files rather than embedding them in configuration files,
  so they can be syntax-highlighted, formatted with `shfmt`, and linted with `shellcheck -x`.
- Source `common.sh` for shared platform detection, logging helpers, and `REPO_ROOT`.
  Use `BASH_PLATFORM` (`mac`, `windows`, or `linux`) from `common.sh` for platform checks in shell scripts
  unless there is a clear reason for something else.
- Never define a `main` function in a shell script.
  Handle command-line arguments only in a dedicated `parse_args` function called at the top level
  before running the script's work.
- Give every option defined by a shell script both a short and a long form, and list both in its help text.
  Use `-h` / `--help` for help and `-d` / `--dryrun` for dry runs.
- Always pass `--locked` to `cargo install`, including in setup instructions and error messages.

## File size and cohesion

- Keep substantial reusable types in cohesive files within their owning domain.
  Small related helper types, records, and enums may remain together without mechanically demanding one type per file.
- Around 1000 lines of non-test code is a signal to inspect whether a file mixes separate concerns,
  not a hard limit or permission for arbitrary splits or tiny single-helper files.
  When splitting, split along the concerns the file has grown into, and give each new file its own module docs.
- Avoid very small files. Fold tiny helpers into the closest topic file in the same domain.
