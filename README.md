# Fieldlog: a Rust UniFFI full-stack demo

A technical demo and proof of concept of **one Rust core shared by native apps on every platform**.
Native **iPhone, iPad, and Mac apps (SwiftUI)** and a native **Android app (Jetpack Compose)**
call the same Rust library through [UniFFI](https://mozilla.github.io/uniffi-rs/).
A **Rust backend (Axum + SQLx + Postgres)** and a **server-rendered Rust web app (Askama + htmx)**
complete the stack and share the wire contract and validation rules with the apps.

The app itself is a field notebook: notes with photos, a short audio clip, tags, and a location,
written offline and synced across devices.
It exists to give the shared core real work to do,
such as offline storage, sync with conflict handling, OpenID Connect sign-in, and media uploads,
rather than a toy example.

<p align="center">
  <img src="docs/images/ios-list.png" width="190" alt="iPhone note list with notes grouped under Today, Yesterday, and December 2026">
  <img src="docs/images/ios-map.png" width="190" alt="iPhone map tab with note locations as pins across Finland">
  <img src="docs/images/android-list.png" width="190" alt="Android note list with filter chips and the same seeded notes">
  <img src="docs/images/android-detail.png" width="190" alt="Android note detail with saved coordinates and a Google Maps Lite preview">
</p>

<p align="center">
  <img src="docs/images/mac.png" width="49%" alt="Mac app with a sidebar note list and a note detail with an Apple Maps preview">
  <img src="docs/images/web-notes.png" width="40%" alt="Server-rendered web notebook listing the same notes">
</p>

The same seeded notes on iPhone, Android, Mac, and the web notebook, all served by one local backend.
The [iPhone detail view](docs/images/ios-detail.png) shows a note with its Apple Maps preview.

## Why this is interesting

- **Business logic written once.**
  Networking, authentication, offline persistence, the sync queue, conflict handling, validation, search,
  and export live in Rust (`crates/core`).
  The Swift and Kotlin code only renders state, calls the core, and adapts platform APIs.
- **No cross-platform UI framework.**
  Each app is a fully native SwiftUI or Compose app with platform navigation, widgets, and large-screen layouts.
- **One contract for every client.**
  Request and response types, limits, and validation rules live in one crate (`crates/api-types`),
  used by the mobile core, the backend, and the web app, so a client validates a draft with the server's own rules.
- **Hard behavior tested once.**
  Offline sync, retries, conflicts, and the auth flow are covered by `cargo test`, fuzzing, and mutation testing,
  instead of being reimplemented and retested in two app languages.
- **A Rust backend too.**
  The same language and many of the same crates serve the HTTP API and the server-rendered web notebook.

The shared core is about 15k lines of Rust, including its unit tests, plus 2k lines of shared contract types.
The Swift and Kotlin apps are about 10k and 11k lines, almost all of it UI.

## Architecture

```text
SwiftUI ── UniFFI (Swift) ──┐
                            ├── fieldlog-core ── HTTP ── axum ── SQLx ── Postgres
Compose ── UniFFI (Kotlin) ─┘        │                     │
                                     └───── api-types ─────┴── Askama + htmx (web)
```

| Concern | Rust core (`crates/core`) | Swift apps (`ios/`) | Android app (`android/`) |
| --- | --- | --- | --- |
| HTTP, retries, multipart uploads | ✓ `reqwest` + `rustls` | | |
| OIDC sign-in, token refresh, sign-out | ✓ PKCE flow and token lifecycle | system browser | Custom Tabs |
| Secure credential storage | calls the app through a callback trait | Keychain | Keystore |
| Offline drafts and cached notes | ✓ atomic JSON journal and sidecar files | | |
| Sync queue, backoff, conflict review | ✓ `SyncEngine` | schedules background tasks | schedules WorkManager |
| Validation, search, sorting, date sections, export | ✓ shared with the backend through `api-types` | | |
| UI, navigation, localization | | SwiftUI | Jetpack Compose |
| Camera, photo picker, audio recording, location | | ✓ | ✓ |
| Maps | | MapKit | optional Google Maps Lite |

The [shared Rust core guide](docs/rust-core.md) explains how the core is built, bound, called, and tested.
The [architecture guide](docs/ARCHITECTURE.md) covers the whole system:
topology, auth, the offline sync state machine, media handling, and trade-offs.

### The same Rust code from Swift and Kotlin

The core exports plain Rust functions and objects.
UniFFI generates idiomatic bindings, so an `async fn` becomes `async throws` in Swift and `suspend` in Kotlin,
and records become Swift structs and Kotlin data classes.
Abbreviated from the real code:

```rust
// crates/core/src/client.rs
#[uniffi::export(async_runtime = "tokio")]
impl FieldlogClient {
    pub async fn list_entries(&self) -> Result<Vec<LogEntry>, FieldlogError> { /* delta sync */ }
}

// crates/core/src/query.rs
#[uniffi::export]
pub fn query_entries(
    entries: Vec<LogEntry>,
    query: EntryQuery,
    pending_entry_ids: Vec<String>,
) -> Vec<LogEntry> { /* filter, search, and sort */ }
```

```swift
// ios/Fieldlog/FieldlogModel.swift and ios/Fieldlog/EntryListView.swift
let snapshot = try await client.listEntries()
let visible = queryEntries(entries: entries, query: self.coreQuery, pendingEntryIds: pendingEntryIDs)
```

```kotlin
// android/app/src/main/java/dev/fieldlog/app/FieldlogViewModel.kt and EntryList.kt
val result = cancellableResult { activeClient.listEntries() }
val visibleEntries = queryEntries(state.entries, EntryQuery(searchQuery, filter, sort, tagFilter), pendingIds)
```

Both apps show the same notes in the same order with the same search behavior,
and the web notebook gets the same results from the same `api-types` code on the server.

## Things worth knowing about the UniFFI bridge

- **Async across FFI:** UniFFI runs `FieldlogClient`'s Rust `async fn` methods on Tokio.
  They appear as `async throws` in Swift and `suspend` in Kotlin.
  [`uniffi-bindgen`](crates/uniffi-bindgen/README.md#swift-task-cancellation) patches the generated Swift async helper
  so Swift task cancellation propagates to Rust futures.
- **Errors:** Exported error enums (`FieldlogError`, `AuthError`, `OfflineError`, `SyncError`, `EraseError`)
  map to Swift `Error` enums and Kotlin sealed `Exception` hierarchies.
  Never name an exported error field `message` because it collides with Kotlin's `Exception.message`.
- **Networking:** `reqwest` and `rustls` handle HTTP inside Rust,
  so iOS ATS and Android cleartext policies do not block local HTTP development in debug builds.
  Release cores reject HTTP and development CAs at compile time.
- **Timestamps:** Jiff timestamps serialize as UTC RFC 3339 strings on the wire and `TIMESTAMPTZ` in Postgres,
  converting to `SystemTime` across UniFFI (`Date` in Swift, `java.time.Instant` in Kotlin).
- **Binary size:** The `release-mobile` profile uses `opt-level = "z"`, LTO, and symbol stripping,
  producing about 5 MiB for `arm64-v8a` and 6 MiB for `x86_64` before APK compression.
- **Generated files:** The XCFramework, `.so` files, Swift/Kotlin bindings, and `Fieldlog.xcodeproj` are gitignored.
  Regenerate them with `./scripts/build-ios.sh` or `./scripts/build-android.sh` after changing `crates/core`.

## Features exercised

The notebook features are chosen to stress the shared core on every client:

- **Offline first:** drafts and queued creates, edits, and deletes survive restarts and replay in order once online.
- **Sync and conflicts:** delta sync, idempotent replays, and a conflict review screen for stale edits.
- **Media:** up to four photos and one audio clip of up to 30 seconds per note, streamed as multipart uploads.
- **Auth:** sign-in with any standard OpenID Connect provider, or a device-only notebook with no account.
- **Shared note logic:** tags, search, sorting, date sections, and GeoJSON, GPX, or CSV export.
- **Platform integration:** widgets, shortcuts, Quick Settings tiles, large-screen layouts,
  English and Finnish localization, and light and dark themes.
- **Web companion:** the browser notebook views, adds, edits, exports, and deletes the same notes.

The [iOS](ios/README.md), [Android](android/README.md), and [web](web/README.md) READMEs describe each client's flows.

## Code tour

Start with these files to see how the pieces fit:

| File | What it shows |
| --- | --- |
| [`crates/core/src/lib.rs`](crates/core/src/lib.rs) | The exported API surface and the UniFFI scaffolding. |
| [`crates/core/src/client.rs`](crates/core/src/client.rs) | Async HTTP client with delta sync, called from Swift and Kotlin. |
| [`crates/core/src/sync.rs`](crates/core/src/sync.rs) | The shared sync engine: FIFO replay, backoff, and conflict resolution. |
| [`crates/core/src/offline.rs`](crates/core/src/offline.rs) | Crash-safe offline journal and sidecar files. |
| [`crates/core/src/auth.rs`](crates/core/src/auth.rs) | OIDC PKCE sign-in and the `AuthPlatform` callback trait the apps implement. |
| [`crates/api-types/src/lib.rs`](crates/api-types/src/lib.rs) | The wire contract and validation shared by the core, backend, and web. |
| [`crates/uniffi-bindgen/`](crates/uniffi-bindgen/README.md) | Binding generation and the Swift task cancellation patch. |
| [`scripts/build-ios.sh`](scripts/build-ios.sh), [`scripts/build-android.sh`](scripts/build-android.sh) | From `cargo build` to an XCFramework or per-ABI `.so` files and generated bindings. |
| [`backend/src/lib.rs`](backend/src/lib.rs) | The Axum router, API, and web notebook. |

## Quick start (local demo)

Clone the repository:

```shell
git clone https://github.com/NitorCreations/rust-uniffi-fullstack-demo.git
cd rust-uniffi-fullstack-demo
```

### 1. Start the backend and web preview

You need Docker installed and running. See [Prerequisites](#prerequisites) for the full setup.
Create a local `.env` with a generated Postgres password, then start the stack:

```shell
./scripts/setup-local-env.sh
./run-backend.sh --wait
curl -fsS http://localhost:8080/health
```

Startup automatically seeds six fictional field notes when the database is empty
(set `FIELDLOG_SEED_DB=false` to skip seeding).
Open these local URLs in a browser:

- Demo site: <http://localhost:8080>
- Live web notebook preview (read-only): <http://localhost:8080/notes>
- Interactive API docs: <http://localhost:8080/docs> (also `/redoc`, `/doc/`, and `/api-docs/openapi.json`)
- Build metadata: <http://localhost:8080/version>
- Prometheus metrics (loopback admin port): <http://127.0.0.1:9090/metrics>

### 2. Run the mobile apps

- **iOS, iPadOS, and macOS (macOS + Xcode):** see [ios/README.md](ios/README.md#build) to build the XCFramework,
  generate `ios/Fieldlog.xcodeproj`,
  and run on a simulator or [as a Mac app](ios/README.md#mac-app) against `http://localhost:8080`.
- **Android (macOS / Windows / Linux):**
  see [android/README.md](android/README.md#build) to build the `.so` libraries and Kotlin bindings,
  then run on an emulator against `http://10.0.2.2:8080`.
  A [tablet or foldable emulator](android/README.md#tablet-and-foldable-layouts) shows the large-screen layout.

On first launch, choose **Continue without an account** to try the offline device-only notebook,
or open **Developer settings → Use development mode without sign-in** to sync notes to the local backend
and watch them appear live in <http://localhost:8080/notes>.

## Cloud container deployment

`infra/backend.Dockerfile` provides two runtime targets:

- `backend`: local development image with default features (`local-dev` anonymous mode and local photo storage).
- `backend-cloud`: production image built with `--no-default-features`.
  It disables anonymous mode, local disk photos, and Swagger/Scalar UI,
  sets `API_ENV=production`, `HOST=0.0.0.0`, `PORT=8080`, `LOG_FORMAT=json`, and runs
  as non-root `nobody` with a `/health` check.

Build a multi-architecture image suitable for AWS ECS/Fargate (Graviton or x86_64),
Kubernetes, or any container runtime:

```shell
docker buildx build --platform linux/amd64,linux/arm64 \
  -f infra/backend.Dockerfile --target backend-cloud \
  -t fieldlog-backend:cloud .
```

See [infra/README.md](infra/README.md#cloud-deployment) for the `--run-maintenance` scheduled cleanup task
and required environment variables: managed Postgres with TLS, an S3-compatible photo bucket,
and any standard OIDC provider such as Keycloak, Auth0, Amazon Cognito, or Okta.

## Prerequisites

On macOS and Windows, setup installs the required tools
and builds `cargo-ndk`, `cargo-nextest`, `cargo-llvm-cov`, `cargo-deny`, and `sqlx-cli` with the configured Rust toolchain.

### Known-good local toolchains

The workspace checks and mobile builds were verified on Apple Silicon macOS with:

- Rust and Cargo 1.100.0.
- Xcode 27.2 and XcodeGen 2.47.0.
- Android NDK r30 and Temurin JDK 25 for Gradle.
- Bun 1.4.5 and `uv`.

These are tested versions, not enforced pins.
The setup script may install newer stable tools.

### macOS

Run from the repository root:

```shell
./scripts/setup-dev.sh
```

The script installs Homebrew if needed, then sets up Rust and its Cargo tools,
Docker Desktop, XcodeGen, `xcbeautify`, Android Studio, `libpq` (PostgreSQL client tools),
`uv` for Python scripts, `curl`, `gh`, `ripgrep`, `jq`, `prek`, `shfmt`, `shellcheck`,
SwiftFormat, ktlint, Temurin JDK 25, and the Android SDK/NDK via Google's `android` CLI.
Install Xcode from the App Store and open it once before building the iOS and Mac apps.
Install [Bun](https://bun.sh/) separately for `web/` scripts, and Google Chrome for the Playwright tests.
Pass `./scripts/setup-dev.sh --emulator` to also download an Android system image and create a default virtual device.

### Windows (Git Bash)

Install [Git for Windows](https://gitforwindows.org/) and [Scoop](https://scoop.sh/),
then run `./scripts/setup-dev.sh` from Git Bash (or `.\scripts\setup-dev.ps1` from PowerShell).
Install [uv](https://docs.astral.sh/uv/) and [Bun](https://bun.sh/) separately for Python and web scripts,
and Google Chrome for the Playwright tests.
iOS builds require macOS and Xcode.

## Development and testing

```shell
# Build the Rust workspace, the bindings, and the debug apps
./build.sh

# Run static checks, Rust, Playwright web, Android, and iOS tests in parallel
./test.sh --all
```

The [development guide](docs/development.md) covers single-platform builds, pre-commit hooks, live database tests, coverage,
fuzzing, mutation testing, and the coding agent setup.

## Repository guide

- [Shared Rust core](docs/rust-core.md): crate layout, the binding pipeline,
  FFI design choices, adding an exported function, testing, and costs.
- [Development](docs/development.md): build, checks, tests, coverage, fuzzing, and mutation testing.
- [Architecture](docs/ARCHITECTURE.md): system topology, crate boundaries,
  UniFFI bridge, OIDC auth, offline sync, and trade-offs.
- [Localization](docs/localization.md):
  English and Finnish localization across iOS, Android, web notebook, and static site.
- [Backend](backend/README.md): Axum HTTP API, generic OIDC verification,
  S3/local photo storage, SQLx checks, and metrics.
- [Web](web/README.md): static demo site, live anonymous preview,
  authenticated Askama/htmx notebook, and Playwright tests.
- [iOS, iPadOS, and macOS](ios/README.md) and [Android](android/README.md):
  native app setup, offline and map flows, and tests.
- [Infrastructure](infra/README.md): local Compose stack,
  generic cloud Docker target (`backend-cloud`), seeding, and OTLP export.
- Workspace crates: [api-types](crates/api-types/README.md), [fieldlog-core](crates/core/README.md),
  [service-runtime](crates/service-runtime/README.md), [web-common](crates/web-common/README.md),
  [uniffi-bindgen](crates/uniffi-bindgen/README.md), and [xtask](crates/xtask/README.md).

## Status and scope

Fieldlog is a proof of concept for learning and reference, not a product.

- There is no hosted service and no app store release.
  The static site's privacy, terms, and support pages show how a real app would ship them.
- The API, schema, and on-device data format change freely.
  There are no migrations or compatibility layers for older builds.
- The backend is designed for a single instance.
  See the [trade-offs](docs/ARCHITECTURE.md#current-trade-offs-and-scaling-boundaries) for what scaling out would need.
- The repository is set up for coding agents.
  [`AGENTS.md`](AGENTS.md) holds the project rules, and [`.agents/`](.agents/) holds reusable commands and scoped rules.
  They double as a concise description of the project's conventions for human readers.

## License

Copyright 2026 Nitor Creations Oy.

Licensed under the [Apache License, Version 2.0](LICENSE).
You may use, modify, and distribute the code, including in commercial and client projects,
under the terms of the license.
The vendored htmx and Leaflet files in `web/static/` keep their own licenses.
