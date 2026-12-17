# Fieldlog Architecture

This document describes the architecture and key technical mechanisms of the Fieldlog demo.
At its center is one Rust core (`fieldlog-core`) shared by the native SwiftUI apps for iPhone, iPad, and Mac
and the Jetpack Compose app for Android through UniFFI.
A Rust HTTP API and server-rendered web companion (`fieldlog-backend` + `fieldlog-web`) share its wire contract,
backed by PostgreSQL 18, S3-compatible object storage, and any standard OpenID Connect (OIDC) provider.
The [shared Rust core guide](rust-core.md) covers the core's build pipeline and FFI design in more depth.

## System Topology

```mermaid
flowchart LR
    subgraph mobileApps [Native Apps]
        iOS["iOS, iPadOS, macOS (SwiftUI)"]
        Android["Android (Compose)"]
        Core["fieldlog-core (Rust + UniFFI)"]
        iOS -->|"UniFFI Swift"| Core
        Android -->|"UniFFI Kotlin"| Core
    end

    subgraph webLayer [Browser Layer]
        Browser["Desktop and Mobile Browsers"]
    end

    subgraph edgeLayer [Edge Ingress]
        Ingress["Reverse Proxy / Load Balancer (TLS)"]
    end

    subgraph servicesLayer [Backend and Data Services]
        Backend["fieldlog-backend (Axum + Askama + htmx)"]
        Postgres["PostgreSQL 18 (Notes, Sessions, Receipts)"]
        ObjectStore["S3-Compatible Storage (Photos)"]
        OidcProvider["Standard OIDC Provider (Keycloak, Auth0, Cognito, etc.)"]
    end

    Core -->|"HTTPS API"| Ingress
    Core -.->|"OIDC PKCE + Refresh"| OidcProvider
    Browser -->|"HTTPS Web + Static"| Ingress
    Browser -.->|"OIDC Authorization Code"| OidcProvider
    Ingress -->|"HTTP"| Backend
    Backend -->|"SQLx"| Postgres
    Backend -->|"SigV4"| ObjectStore
    Backend -->|"Discovery + JWKS + Token Exchange"| OidcProvider
```

### Runtime Services

- **`fieldlog-backend` (`backend/src/main.rs`, `backend/src/lib.rs`):**
  Serves the JSON/multipart notes API, the optional authenticated Askama/htmx web notebook,
  the loopback-only anonymous development preview, and the static demo site when mounted.
  Exposes a separate private admin listener (`ADMIN_ADDRESS`, default `127.0.0.1:9090`)
  serving `/metrics` (Prometheus text), `/ready`, and `/live`.
  Passing `--run-maintenance` runs one bounded maintenance pass
  (pruning expired receipts and web sessions, and draining `photo_deletions` from object storage)
  for scheduled container tasks.
- **PostgreSQL 18 (`backend/schema.sql`):**
  Stores accounts, linked `(issuer, subject)` identities, entries, photo object metadata
  (`entry_photos`: `object_key`, `byte_size`, `sha256`), at most one audio clip per entry
  (`entry_audio`: the same columns plus `duration_ms`),
  the durable `photo_deletions` queue populated by `AFTER DELETE OR UPDATE` triggers on both tables,
  idempotency receipts, browser login attempts, browser sessions, and deletion tombstones.
  Production enforces `sslmode=verify-full` with an absolute `sslrootcert`
  and separates `fieldlog_schema` (DDL owner) from `fieldlog_runtime` (DML only).
- **Private Object Storage (`backend/src/photo_store.rs`):**
  Stores validated JPEG attachments and AAC audio clips under opaque PII-free keys
  (`photos/<uuidv7>.jpg` and `audio/<uuidv7>.m4a`).
  Both the core and the backend check clips with `api_types::inspect_m4a`,
  which requires one AAC sound track in an MPEG-4 file and reads its duration.
  Objects are verified by SHA-256 on download
  and streamed through `fieldlog-backend` under existing auth, quotas, and `Cache-Control: no-store`.
  Clips answer single `Range` requests, which Safari needs to play them.
  Supports any S3-compatible bucket signed with AWS SigV4 (`PHOTOS_S3_*`) in production
  and local-directory storage (`PHOTOS_LOCAL_DIR`) for local development and Compose.
- **Standard OIDC Provider (optional):**
  Any OIDC-compliant identity provider supporting Discovery, JWKS (`RS256` or `ES256`),
  Authorization Code + `S256` PKCE for public native clients, and a confidential client for the web companion.
  Local development can run without an identity provider using `AUTH_DEV_ANONYMOUS=true`.
- **Generic Cloud Container (`infra/backend.Dockerfile`):**
  Builds a non-root `backend-cloud` image (`--no-default-features`, multi-arch `linux/amd64` + `linux/arm64`)
  configured entirely via environment variables for AWS ECS/Fargate, Kubernetes, Fly.io, or any OCI host.

## UniFFI and Mobile Boundary

The native apps call the core directly in process.
See the [shared Rust core guide](rust-core.md#design-choices-at-the-ffi-boundary) for the reasoning behind these choices.

- **Async execution:** UniFFI bridges Rust `async fn` methods to Swift `async throws`
  and Kotlin `suspend` functions using `#[uniffi::export(async_runtime = "tokio")]`.
- **FFI-friendly types:** Identifiers cross FFI as `String` UUIDs,
  timestamps convert between `jiff::Timestamp` (UTC RFC 3339 on the wire)
  and `std::time::SystemTime` (`Date` in Swift, `java.time.Instant` in Kotlin on `minSdk = 26`).
  Exported error enums (`FieldlogError`, `AuthError`, `OfflineError`, `EraseError`, `SyncError`)
  never use a `message` field to avoid colliding with Kotlin's `Exception.message`.
- **Platform callback trait:** `AuthPlatform` (`#[uniffi::export(foreign)]`) delegates system browser authorization
  (`ASWebAuthenticationSession` on iOS, Chrome Custom Tabs on Android) and hardware-backed secret storage
  (`SecItem*` Keychain on iOS, AES-256-GCM Android Keystore on Android) back to the host app.
- **Release-core verification:** Both platforms enforce build-time guards
  (`scripts/verify-ios-release-core.sh` and `verifyReleaseCore` in `android/app/build.gradle.kts`)
  verifying SHA-256 hashes of the compiled `release-mobile` Rust libraries and rejecting debug cores,
  HTTP URLs, development CAs, and runtime host overrides in Release builds.

## Repository and Crate Boundaries

```mermaid
flowchart TB
    ApiTypes["crates/api-types (Wire Types, Limits, Validation)"]
    Core["crates/core (Client, AuthSession, OfflineStore, SyncEngine, LocalNotebook)"]
    Bindgen["crates/uniffi-bindgen (Host Binding Generator + Swift Patch)"]
    WebCommon["crates/web-common (Language, Cookies, Static Assets)"]
    ServiceRuntime["crates/service-runtime (Tracing, Shutdown, Admin Metrics)"]
    Web["web (Askama Templates, Static Site, htmx Assets)"]
    Backend["backend (Axum API, Auth, DB, Web Auth)"]
    IosApp["ios (SwiftUI + MapKit + Keychain)"]
    AndroidApp["android (Compose + WorkManager + Optional Maps Lite + Keystore)"]

    Core --> ApiTypes
    Web --> ApiTypes
    Web --> WebCommon
    Backend --> ApiTypes
    Backend --> Web
    Backend --> WebCommon
    Backend --> ServiceRuntime
    IosApp -.->|"Generated Swift + XCFramework"| Core
    AndroidApp -.->|"Generated Kotlin + jniLibs"| Core
    Bindgen -.->|"Build-Time Codegen"| IosApp
    Bindgen -.->|"Build-Time Codegen"| AndroidApp
```

- **`crates/api-types`:** Shared request/response DTOs (`#[serde(deny_unknown_fields)]` on write payloads),
  validation rules (`entry_issues`, `normalized`), and wire/quota constants
  (120-char title, 2000-char note, 3 MB / 2560 px JPEG, 30 s / 640,000-byte AAC clip in MPEG-4, 50-item pages, 500 notes / 32 MiB / 4096 receipts per account).
- **`crates/core`:** Compiled as `lib`, `staticlib`, and `cdylib` (`opt-level = "z"`, LTO, stripped in `release-mobile`).
  Owns `FieldlogClient`, `AuthSession` (including durable single-use sign-in transactions), `OfflineStore`,
  `SyncEngine`
  (single-flight FIFO replay, exponential backoff, conflict resolution, and file-backed multipart photo streaming),
  `LocalNotebook`, account erasure obligations, and release-build configuration guards.
- **`crates/uniffi-bindgen`:** Host-only codegen tool wrapping UniFFI 0.33.0.
  Adds `patch-swift-cancellation` (`crates/uniffi-bindgen/src/swift_cancellation.rs`)
  to wire Swift `Task` cancellation into UniFFI async calls and satisfy Swift 6 strict concurrency.
- **`crates/service-runtime` & `crates/web-common`:** Shared tracing, graceful shutdown, Prometheus admin server,
  EN/FI language negotiation, cookie parsing, and hashed static asset helpers.
- **`backend`:** Reusable library (`backend/src/lib.rs`) plus the `fieldlog-backend` binary entry point.
  Uses compile-time verified `sqlx::query!` / `sqlx::query_as!` queries backed by checked-in `.sqlx/` metadata
  and gates OpenAPI documentation UI assets behind the optional `docs` feature (excluded in `--no-default-features` builds).
- **`web`:** Standalone static site in English (`web/site/`) and Finnish (`web/site/fi/`)
  that deploys without Rust, plus Axum routes, compile-time EN/FI localization (`web/src/i18n.rs`, `POST /language`),
  Askama templates (`web/templates/`), light/dark theming (`prefers-color-scheme`),
  vendored htmx 2.0.11 (`web/static/htmx.min.js`), vendored Leaflet 1.9.4 for the notes map (`web/static/leaflet.js`),
  and progressive-enhancement scripts (`web/static/notes.js`).
  Only `/notes/map` allows OpenStreetMap tiles in its content security policy,
  so other notebook pages never contact the tile host.
- **`ios` and `android`:** Thin native shells owning presentation, UI state, platform auth browsers,
  Keychain/Keystore adapters, camera/photo import, one-time location capture, map rendering, and EN/FI localization.
  Android decomposes `FieldlogViewModel` into focused account, editor, and sync controllers
  and isolates Google Maps Lite into `src/maps/` vs `src/noMaps/`
  so default builds ship with zero Google Play Services dependencies.
  The `ios` app builds for iPhone, iPad, and Mac from one SwiftUI codebase.

## Authentication, Sessions, and Trust Boundaries

### Native OIDC + PKCE Flow

1. Each native platform pins its own public OIDC client registration at build time:
   `FIELDLOG_OIDC_ISSUER`, `FIELDLOG_OIDC_CLIENT_ID`, and `FIELDLOG_OIDC_CALLBACK`,
   plus optional `FIELDLOG_OIDC_AUDIENCE`, `FIELDLOG_OIDC_SCOPES`, and `FIELDLOG_OIDC_PROFILE_URL`.
2. `AuthSession` runs Authorization Code + `S256` PKCE + `state` + `nonce` through the system
   browser with redirects disabled on token/discovery calls (`reqwest::redirect::Policy::none()`).
   Sign-out attempts RFC 7009 refresh-token revocation using the discovered `revocation_endpoint` when present.
3. Access tokens are verified on the backend (`backend/src/auth.rs`) using `RS256` or `ES256` against a cached,
   refresh-coalesced JWKS set (`15m` soft TTL, `30s` refresh throttle, `1h` hard trust deadline).
   The backend enforces `iss`, `aud` (`OIDC_AUDIENCE`), optional `OIDC_ALLOWED_CLIENTS` (`azp`/`client_id`),
   `email_verified == true`, absence of `nonce`, and token type checks.
4. Identities link strictly by verified `(issuer, subject)`, never by email,
   and first-time provisioning uses a transaction-scoped Postgres advisory lock
   while failing closed if `(issuer, subject)` exists in `deleted_identities`.

### Web Companion Authentication and Privacy Controls

- **Confidential client & Postgres sessions (`backend/src/web_auth.rs`):**
  Browser sign-in uses a confidential OIDC client
  (`S256` PKCE + `state` + `nonce` + `__Host-fieldlog-login` cookie bound to `web_login_attempts`).
  Successful sign-in stores only a SHA-256 hash of the session token in `web_sessions`
  (`__Host-fieldlog`: `Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=28800`),
  capping at 10 sessions per account with 30-minute idle and 8-hour absolute lifetimes and storing no provider tokens.
- **CSRF and `form-action 'self'` handoffs:**
  Mutating POST endpoints verify exact `Origin == WEB_ORIGIN` and a session-bound CSRF token.
  Because CSP enforces `form-action 'self'`,
  cross-origin auth/logout redirects render an intermediate handoff page (`provider.html`)
  with a `rel="noreferrer"` link.
- **Private search & history protection:**
  `GET /notes?<query>` redirects `303` to `/notes`.
  Search and pagination submit via `POST /notes` with generic page titles (`Notes · Fieldlog`, `Note · Fieldlog`)
  and `hx-history="false"` so note titles and search queries never enter URLs or browser history.
- **Back-channel logout:**
  `POST /auth/backchannel-logout` validates signed OIDC logout tokens against JWKS
  and removes matching `web_sessions` rows by `sid` or `sub`.

## Offline Storage, Sync, and Conflict Resolution

```mermaid
stateDiagram-v2
    [*] --> Draft: Edit in Native App
    Draft --> Queued: Save (UUIDv7 request_id + JPEG sidecar)
    Queued --> Syncing: Online Replay
    Syncing --> Confirmed: 200/201 (Cache Updated, Queue Pruned)
    Syncing --> Queued: Network or 5xx (Backoff Retry)
    Syncing --> ConflictReview: 412 Precondition Failed / 410 / Edit 404
    ConflictReview --> Confirmed: Keep Server Version
    ConflictReview --> Queued: Revise Against Latest Revision
    ConflictReview --> Queued: Save Draft as New Copy
```

- **Scoped local persistence (`crates/core/src/offline.rs`, `crates/core/src/local.rs`):**
  `OfflineStore` isolates each `(canonical_backend_url, account_scope)` under `v1-<sha256>/`,
  storing `journal.json` (active drafts, up to 100 pending saves, and transfer import receipts),
  `entries.json` (confirmed snapshot cache), and `<request_id>-<index>.jpeg` and `<request_id>-audio.m4a` sidecars
  via atomic write-temp + rename.
  A `journal.json` that no longer parses moves with its attachment sidecars into a `journal.corrupt-<milliseconds>/` directory,
  and the store starts with an empty journal, so one damaged file cannot block every later save.
  `LocalNotebook` (`local-notes-v1/`) stores device-only notes independently of any account or backend.
- **Explicit device-note adoption:**
  Signing in leaves device-only notes in `LocalNotebook`.
  Only after the user explicitly confirms the destination account
  and backend in Settings does `LocalNotebook::confirm_transfer` / `move_to`
  snapshot selected notes into `transfers.json` with fresh UUIDv7 `request_id`s
  and drain them in batches into the signed-in account's `OfflineStore` using
  `journal.imports` receipts to guarantee at-most-once adoption across crashes.
- **Queued deletes:**
  `OfflineStore::enqueue_delete` queues a delete for replay when a delete cannot reach the backend.
  It drops the note's queued edit and draft, takes that edit's base revision, and hides the note from the cache at once.
  Replay sends `DELETE` with `If-Match`.
  A note that is already gone counts as deleted,
  and a changed note becomes a conflict that only keeping the server's note resolves.
- **Delta sync:**
  `FieldlogClient::list_entries` reads every entry once, then asks `GET /entries/changes` for the entries written
  and the IDs deleted since its last change token, and merges them into the previous listing.
  Changes are ordered by Postgres transaction IDs (`change_xid`),
  and deletions come from `entry_tombstones`, kept for 30 days.
  A token older than that returns `410 Gone`, and the client lists everything again.
- **Background sync:**
  The core's `SyncEngine::background_pass` runs one replay and says whether to retry later.
  iOS calls it from `BGAppRefreshTask` and `BGProcessingTask` handlers, and Android from a WorkManager worker.
- **Idempotency and optimistic concurrency (`backend/src/db.rs`):**
  Every `POST /entries` and `PUT /entries/{id}` carries a UUIDv7 `request_id` (7-day retention, 5-minute clock-skew bound)
  and computes a SHA-256 mutation digest over normalized metadata plus photo and audio bytes.
  Replaying the same `request_id` with an identical digest returns the committed entry;
  a mismatched digest returns `409 Conflict`; an expired or deleted target returns `410 Gone`.
  Updates enforce strong revision ETags via `If-Match` (`"<revision>"`),
  returning `412 Precondition Failed` with the current `ETag` on stale edits
  so both native `ConflictReview` and web `edit.html` preserve the user's draft alongside the latest server version.
  Deletes accept the same optional `If-Match`.
- **Soft delete:**
  `DELETE /entries/{id}` sets `deleted_at` and records a tombstone.
  `POST /entries/{id}/restore` undoes it within 10 minutes with a new revision,
  and maintenance then removes the entry, which queues its photo objects for deletion.

## Media, Location, and Device Privacy

- **Photos:**
  Each entry holds up to four photos, stored in `entry_photos` with their display `position`.
  Updates list the saved photos to keep in order with `keep_photo_ids`, followed by new photo parts.
  Native apps use zero-permission system pickers (`PhotosPicker` / `PickVisualMedia`) and camera capture,
  normalize orientation upright onto sRGB, downscale to `<= 2560 px` and `<= 3,000,000` bytes,
  and strip all `APP0..APP15` (EXIF/GPS/XMP/IPTC/ICC) and `COM` segments before queueing.
  The backend (`backend/src/upload.rs`, `backend/src/photo.rs`) enforces a shared upload concurrency semaphore (`8` active uploads),
  `15s` idle and `120s` total streaming deadlines, strict marker rejection, and a full decode via `oxiarc-jpeg`
  on `spawn_blocking` gated by a `2`-slot decode semaphore (`80 MiB` coefficient cap).
  Clients fetch saved photos only on explicit user action.
- **Location and maps:**
  Location capture is strictly one-time and explicit (never background tracking, never prompting on editor open).
  Android asks for precise location alongside approximate location and labels approximate fixes, as iOS does.
  Maps load by default, in the Android app only in builds with a Google Maps key.
  Turning off automatic map loading in Settings shows coordinates first,
  and the user then chooses when to load Apple MapKit or Google Maps Lite tiles.
- **Data protection on device:**
  iOS protects offline storage with `FileProtectionType.complete` + `isExcludedFromBackup = true`
  and stores credentials in `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` Keychain items.
  Android stores offline data and Keystore AES-256-GCM credentials under `noBackupFilesDir`,
  excludes all domains from cloud backup and device transfer, and applies `FLAG_SECURE`.

## Note Features Across Clients

- **Tags:** Up to ten per note, normalized in `api-types` and stored in `entries.tags` with a GIN index.
  Lists filter by tag in the backend query and in the core's `query_entries`.
- **Observation time:** `observed_at` is set on create and can be corrected on edit,
  bounded from 1900 to five minutes ahead of the server clock.
- **Export:** `api-types` formats notes as GeoJSON, GPX, or CSV,
  so `GET /entries/export`, the web Export menu, and the apps' share sheets produce the same files.
- **Quick entry:** iOS opens the editor from `fieldlog://new`, a Shortcuts action, a Home Screen widget,
  and a Control Center control.
  Android has a New note app shortcut and a Quick Settings tile.
  The web notebook's manifest has a New note shortcut to `/notes/new`.

## Account Erasure Flow

1. **Reauthentication:** Native deletion (`DELETE /account`) and web deletion (`POST /account/delete/confirm`)
   both require fresh reauthentication (`prompt=login&max_age=0`, `auth_time` within 5 minutes)
   for the same `(issuer, subject)`.
2. **Local obligation and fence (`crates/core/src/erase.rs`):**
   Before calling `DELETE /account`, the mobile core durably writes `account-erasure-v1.json` (with a random UUIDv4 receipt)
   and sets a Keychain/Keystore fence so the app locks into `AccountErasureView` / `ErasureScreen` across restarts
   and blocks all note reads or sync replays until deletion completes.
3. **Atomic backend deletion (`backend/src/db.rs`):**
   The backend transactionally inserts all linked identities into `deleted_identities`,
   stores a hashed receipt in `web_deletion_receipts`,
   and cascades deletion across `accounts`, `entries`, `entry_photos` (queuing object cleanup in `photo_deletions`),
   `mutation_receipts`, and `web_sessions`.
   Deletion completes immediately in Postgres (`provider_pending: false`),
   while the mobile app finishes purging local credentials and offline files.

## Backend Reliability, Security, and Observability

- **Request pipeline (`backend/src/middleware.rs`, `backend/src/admission.rs`):**
  Outer-to-inner layers generate a random UUID as `x-request-id`, record HTTP metrics and structured `tracing` logs,
  apply default security headers (`Cache-Control: no-store`, `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`), enforce a global `128`-request concurrency cap (`503`),
  apply per-route timeouts (`5s` standard, `UploadPolicy` for multipart writes),
  and enforce per-account admission budgets (`240` requests/60 s, `8` concurrent reads, `2` concurrent writes -> `429`).
- **Storage quotas:** Every entry write locks the account row (`FOR NO KEY UPDATE`)
  and enforces `<= 500` entries, `<= 32 MiB` combined text, photo, and audio bytes,
  and `<= 4096` receipts (`507 Insufficient Storage`).
- **Observability (`backend/src/telemetry.rs`):**
  OpenTelemetry SDK `SdkMeterProvider` exports `fieldlog_http_requests`, `fieldlog_http_request_duration`,
  `fieldlog_http_in_flight_requests`, DB pool occupancy and acquire timeouts (`fieldlog_db_pool_*`),
  fixed-reason admission rejections (`fieldlog_admission_rejections`),
  and live upload permit saturation (`fieldlog_upload_permits_*`)
  via Prometheus (`/metrics` on `ADMIN_ADDRESS`) and optional OTLP/gRPC (`OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`).
  Note content, coordinates, photos, search queries, and credentials are kept out of logs, metrics, and URLs.

## Current Trade-Offs and Scaling Boundaries

- **Single-instance deployment:** Per-account rate/concurrency limits (`backend/src/admission.rs`),
  upload semaphores (`backend/src/upload.rs`), and background pruning timers are process-local.
  Scaling horizontally beyond one backend instance requires shared ingress/distributed admission
  and coordinated maintenance scheduling.
- **External photo object storage (`backend/src/photo_store.rs`):**
  Validated JPEGs live in private S3-compatible object storage, while Postgres keeps only `(object_key, byte_size, sha256)`
  and a trigger-populated `photo_deletions` queue drained by the background worker and `--run-maintenance`.
- **JSON offline store & shared Rust sync engine:**
  Atomic JSON files + JPEG sidecars keep `crates/core` small and SQLite-free for up to 500 entries,
  while `SyncEngine` (`crates/core/src/sync.rs`) owns single-flight FIFO replay, exponential backoff,
  conflict-resolution policy, and file-backed multipart photo streaming for both Swift and Kotlin.
- **Schema evolution:** During development, local Compose starts on a fresh database volume
  whenever `backend/schema.sql` changes and keeps the older ones.
  Production deployments should freeze `backend/schema.sql`
  and run versioned SQLx migrations out-of-band as `fieldlog_schema`.
