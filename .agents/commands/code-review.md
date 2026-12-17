---
name: code-review
description: Review project correctness, safety, architecture, and tests, optionally limited to a subproject.
argument-hint: "[all|rust|backend|core|web|ios|android|mobile|infra] [changes|base=<ref>] [focus]"
---

# Review the project

Perform an evidence-based code review.
Do not modify code unless the user explicitly requests fixes.
Arguments: $ARGUMENTS
Treat arguments or instructions appended to this command as scope, review target, and focus.
If the arguments line still shows a literal `$ARGUMENTS` placeholder, use the text the user wrote after the command.

## Select scope and target

Default to reviewing the current first-party code across the whole repository, not just the latest diff.
Do not infer a narrower scope from an open file, current directory, or recent conversation about one area.
Accept these scope selectors, case-insensitively:

- `all`, or no selector:
  the entire repository, including Rust crates, backend, web, iOS, Android, infrastructure, and scripts.
- `rust`: the Rust workspace (`backend/`, `web/src/`, and every crate under `crates/`),
  `backend/schema.sql`, `.sqlx/`, `Cargo.toml`, `xtask.toml`, and `deny.toml`.
  Changes to a shared crate also bring its dependents into scope where they are affected.
- `backend`: `backend/`, `crates/api-types/`, `crates/service-runtime/`, `crates/web-common/`,
  `backend/schema.sql`, `.sqlx/`, and backend-facing infrastructure
  and scripts.
- `core`: `crates/core/`, `crates/api-types/`, and `crates/uniffi-bindgen/`.
- `web`: `web/` (routes, Askama templates, static assets, demo site), `crates/web-common/`, and `backend/src/web*.rs`.
- `ios`: `ios/`, iOS scripts (`scripts/build-ios.sh`, `scripts/verify-ios-release-core.sh`),
  and the UniFFI boundary where it affects iOS.
- `android`: `android/`, `scripts/build-android.sh`, and the UniFFI boundary where it affects Android.
- `mobile`: both `ios` and `android`, plus `crates/core/` and `crates/uniffi-bindgen/`.
- `infra`: `infra/`, `scripts/`, `tests/`, `crates/xtask/`, `xtask.toml`,
  and root shell scripts (`common.sh`, `build.sh`, `test.sh`, `run-backend.sh`).

Shared support is in scope only where it affects the selected area.
Read callers, consumers, and counterpart implementations as needed to establish behavior,
but do not turn a limited review into an unrelated audit of the rest of the repository.
Exclude generated files and build outputs from routine review,
including `ios/Fieldlog/Generated/`, `ios/Frameworks/`, `ios/Fieldlog.xcodeproj/`,
`android/app/src/main/java/uniffi/`, `android/app/src/main/jniLibs/`, `.sqlx/*.json`,
and vendored `web/static/htmx.min.js`, `web/static/leaflet.js`, and `web/static/leaflet.css`.
Review generator configuration, `crates/uniffi-bindgen/`, and dependency manifests when relevant.

An explicit file or directory further narrows the selected scope.
`changes` selects staged, unstaged, and non-ignored untracked changes relative to `HEAD`.
`base=<ref>` selects branch changes from the merge base of that ref and `HEAD`, plus local changes.
Resolve the named ref without changing branches or fetching unless permitted.
If an explicitly requested ref is missing, ask rather than guessing a different comparison.
For either diff mode, read the full affected functions and callers and report issues introduced by the selected changes.
A clean diff is an empty change review, not permission to silently switch to a whole-project audit.
Do not interpolate arbitrary command arguments into shell commands.

## Load project guidance

1. Read root `AGENTS.md`, `README.md`, and record `git status --short`.
2. Read the READMEs, nested `AGENTS.md` files, and rules for the selected scopes:
   - `backend`: `backend/README.md`, `backend/schema.sql`, `crates/api-types/README.md`,
     `crates/service-runtime/README.md`, and `crates/web-common/README.md`.
   - `core`: `crates/core/README.md`, `crates/api-types/README.md`, and `crates/uniffi-bindgen/README.md`.
   - `web`: `web/README.md`, `crates/web-common/README.md`, plus `docs/localization.md` when localization is relevant.
   - `ios`: `ios/README.md`, plus `docs/localization.md` when localization is relevant.
   - `android`: `android/README.md`, plus `docs/localization.md` when localization is relevant.
   - `infra`: `infra/README.md` and `crates/xtask/README.md`.
   - Applicable `.agents/rules/` files (`code-organization.md`, `comments.md`).
3. When a skill exists for a framework or domain in the selected scope, load it before judging that code.

Use repository instructions as the authority, not personal style preferences.
A focused style-and-organization cleanup belongs in `.agents/commands/guidelines-review.md`.
Do not invoke specialized Bugbot or security-review agents unless the user explicitly requests that kind of review.

## Review workflow

1. State the interpreted scope, target, and any requested focus before investigating.
   Map the selected domains and their tests so a default whole-project review does not become a diff-only review.
2. Inspect implementation, call sites, ownership, invariants, error paths, and the tests that establish the contract.
   Prioritize risky boundaries over mechanically reading repetitive or generated code.
3. Where useful, split independent domains among read-only reviewers with explicit scope and shared contracts.
   Reconcile findings centrally.
   Do not duplicate reports or let reviewers edit the working tree.
4. Validate each candidate finding against the actual API, platform behavior, and existing tests.
   Look for a concrete triggering input or sequence, then trace it to an observable failure.
   Run a focused existing test or a safe scratch reproduction where practical.
   Distinguish confirmed defects from hypotheses.
   Drop speculative findings instead of padding the report.
5. Run only checks needed to substantiate findings, using non-autofixing modes and isolated test runners.
   Read `.agents/commands/all-checks.md` for verification commands, but do not run the complete suite by default.
   Missing tools or unavailable platform coverage must be reported as limits, not converted into code defects.

### Project-specific checklist

- **Shared API and UniFFI boundary**: request/response types and validation live in `crates/api-types`.
  Business logic lives in `crates/core` rather than duplicated or diverged across Swift and Kotlin.
  Exported UniFFI types use FFI-friendly types (`String` ids, `SystemTime`, records/enums)
  and never name an exported error field `message`.
  Swift task cancellation patching in `crates/uniffi-bindgen` stays sound and verifiable.
  Core API changes stay in sync with both mobile apps.
- **Authentication, authorization, and account lifecycle**:
  OIDC JWT verification (JWKS signature, issuer, audience, expiry), PKCE with `S256`,
  callback state, ID-token, and access-token hash validation;
  strict per-account ownership (`404` on another account's entry, `401` on missing/invalid token or deleted identity);
  `API_ENV=production` hides OpenAPI docs and anonymous notebook and forbids `AUTH_DEV_ANONYMOUS` and development CAs;
  account/backend isolation across `AuthSession`, `OfflineStore`, and `FieldlogClient`
  so switching accounts or signing out never leaks cached entries, drafts, pending saves, or tokens;
  `DELETE /account` requires fresh same-identity proof, returns a committed receipt status,
  and leaves photo and audio object cleanup to the durable `photo_deletions` worker. Check recovery without the original token.
- **Transport security and release configuration**:
  HTTPS required for authenticated requests and OIDC endpoints.
  `DevelopmentTls` and `WEB_OIDC_DEVELOPMENT_CA` stay strictly debug-only / development-only,
  scoped to one origin, with certificate and hostname verification intact
  and no fallback trust store or redirect bypass.
  Release mobile cores embed and enforce `FIELDLOG_RELEASE_API_URL` and `FIELDLOG_RELEASE_OIDC_ISSUER`,
  and release build checks verify profile and library checksums.
- **Backend HTTP API, uploads, concurrency, and Postgres/SQLx**:
  `If-Match` revision checks (`428`, `400`, `412` with `ETag`, `*`),
  idempotent `POST /entries` retries matching `request_id` and payload/JPEG bytes,
  multipart metadata and photo size/dimension/MIME validation, upload admission limits,
  separate upload total/idle timeouts versus post-upload request timeout,
  and `Cache-Control: no-store` on photo downloads;
  static `sqlx::query!` / `sqlx::query_as!` queries stay consistent with `backend/schema.sql` and `.sqlx/`,
  and startup/seeding never delete existing user data.
- **Rust safety, error handling, and observability**:
  typed `thiserror` errors in libraries, `Result<_, ApiError>` in fallible handlers,
  no panics, unwraps, unchecked slicing, or arithmetic overflow in production code.
  `GET /metrics` stays on private `ADMIN_ADDRESS`.
  Logs and metrics never record secrets, bearer tokens, cookies, callback queries,
  search terms, or form bodies.
- **Offline queue, local notebook, and iOS/Android behavior**:
  local-only note adoption into a signed-in account, pending save ordering,
  foreground retry and backoff, non-retriable failure handling, blocking edits on entries with pending edits,
  queued deletes that replace a pending edit,
  and unsaved photo/location ephemerality across process death versus persisted queued saves.
  EXIF and GPS metadata stripping before photo upload.
  One-time location capture without live tracking or unexpected permission prompts.
  Device-only no-backup storage for credentials and offline data.
  Swift 6 actor/task cancellation safety and Kotlin coroutine cancellation/lifecycle safety.
  Android `maps` versus `noMaps` build variants and graceful fallback without Play Services or an API key.
- **Web marketing site and authenticated notebook**:
  static `web/site/` remains deployable standalone with no link to the local notebook;
  browser sessions obey idle/total expiry, store no provider tokens, handle back-channel logout and account deletion,
  prevent cross-account access and CSRF/XSS in Askama templates and htmx responses,
  and disable the anonymous notebook when authenticated web or `API_ENV=production` is configured.
- **Infrastructure, shell scripts, and test isolation**:
  shell scripts follow `parse_args`, proper quoting, short+long options, and cleanup traps.
  Tests isolate storage, defaults, Keychain/Keystore, emulators, simulators, and disposable Compose/Postgres stacks
  without mutating developer databases or personal devices.
- **Architecture and guideline violations**:
  report violations when they create a concrete maintenance, safety, or dependency problem.
  Keep cosmetic preferences and broad speculative refactors out of the defect list.

## Report

Put actionable findings first, ordered by severity.
For each finding, give a concise title, repository-relative file and precise line range,
the triggering conditions, the observable consequence, and the evidence or reproduction.
Use priorities consistently: P0 for a release-blocking critical failure, P1 for a high-impact defect,
P2 for a normal defect, and P3 for a low-impact actionable issue.
Do not assign a high priority without explaining the impact and reach.

Then summarize the areas inspected, checks actually run, and remaining coverage gaps or open questions.
If there are no confirmed findings, say so explicitly and still state the review limits.
Do not imply the repository is bug-free, every platform was tested, or the whole scope was reviewed
when only a subset was inspected.
Verify that the review left existing work unchanged.
