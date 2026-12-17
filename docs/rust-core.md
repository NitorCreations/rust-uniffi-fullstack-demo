# The shared Rust core

This guide explains how one Rust library runs inside the SwiftUI apps for iPhone, iPad, and Mac
and the Jetpack Compose app for Android.
It covers how the crates are split, how a build turns Rust into native libraries and generated bindings,
the design choices at the FFI boundary, how to add to the API, how the core is tested, and what the approach costs.

The [architecture guide](ARCHITECTURE.md) describes the whole system,
and the [`fieldlog-core` README](../crates/core/README.md) lists the core's responsibilities and build configuration.

## Crate layout

| Crate | Role | Used by |
| --- | --- | --- |
| [`crates/api-types`](../crates/api-types/README.md) | Wire types, limits, validation, export formats, and audio clip checks. | Core, backend, web |
| [`crates/core`](../crates/core/README.md) (`fieldlog-core`) | HTTP client, auth, offline store, sync engine, and shared note logic, exported with UniFFI. | iOS, iPadOS, macOS, Android |
| [`crates/uniffi-bindgen`](../crates/uniffi-bindgen/README.md) | Host-side binding generator with a Swift cancellation patch. | Build scripts only |

`api-types` has no UniFFI dependency and no I/O.
That keeps it usable by the backend and the server-rendered web app,
which share the exact validation code the apps run before a draft ever leaves the device.
`fieldlog-core` wraps those types in FFI-friendly records and adds everything a client needs on top.

The core is compiled as three crate types:

- `staticlib` for the iOS and macOS XCFramework.
- `cdylib` for the Android `.so` libraries and for reading the UniFFI metadata when generating bindings.
- `lib` for Rust tests, examples, and fuzz targets.

## From Rust to native apps

```mermaid
flowchart LR
    Core["crates/core"]
    HostLib["Host build (cdylib)"]
    Bindgen["uniffi-bindgen"]
    Swift["fieldlog_core.swift + C header"]
    Kotlin["fieldlog_core.kt"]
    AppleLibs["aarch64-apple-ios, -ios-sim, macOS universal (staticlib)"]
    AndroidLibs["arm64-v8a, x86_64 (cdylib via cargo-ndk)"]
    XCF["FieldlogCore.xcframework"]
    Xcode["Xcode: SwiftUI apps"]
    Gradle["Gradle: Compose app"]

    Core --> HostLib --> Bindgen
    Bindgen --> Swift --> Xcode
    Bindgen --> Kotlin --> Gradle
    Core --> AppleLibs --> XCF --> Xcode
    Core --> AndroidLibs -->|"jniLibs/"| Gradle
```

[`scripts/build-ios.sh`](../scripts/build-ios.sh) builds the core for each Apple target,
generates Swift bindings from a host build, applies the cancellation patch,
and packages the libraries into an XCFramework under `ios/Frameworks/`.
[`scripts/build-android.sh`](../scripts/build-android.sh) builds per-ABI `.so` files with
[`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk) into `android/app/src/main/jniLibs/`
and generates Kotlin bindings into `android/app/src/main/java/uniffi/`.
UniFFI reads the interface from the compiled library itself (`generate --library`),
so there is no separate interface definition file to keep in sync.

The generated bindings and libraries are gitignored.
Rerun the scripts after changing the core, or run `./build.sh` to rebuild everything.
Pass `--release` to the scripts to build the size-optimized `release-mobile` profile,
which also embeds the production API and OIDC URLs and is verified by hash in the Xcode and Gradle release builds.

## Design choices at the FFI boundary

### What is exported

The core exports five objects and plain functions.

- **Objects** (`#[derive(uniffi::Object)]`), shared across FFI as reference-counted handles:
  `FieldlogClient`, `AuthSession`, `OfflineStore`, `SyncEngine`, and `LocalNotebook`.
  They hold state, such as an HTTP connection pool, a token cache, or a file lock, and become Swift classes
  and Kotlin classes that implement `AutoCloseable`.
- **Records and enums** (`uniffi::Record`, `uniffi::Enum`) are copied by value
  and become Swift structs and enums and Kotlin data classes and sealed classes.
  `LogEntry`, `EntryDraft`, `EntryQuery`, and `SyncSnapshot` are examples.
- **Functions** (`#[uniffi::export]`) cover stateless shared logic
  such as `validate_draft`, `query_entries`, `group_entries`, and `export_entries`.

Records copy their data on each call.
For large lists that is cheap compared to a network call, but the apps still avoid needless calls.
The iOS list view, for example, keeps its last result and asks the core again only when an input changes.

### Async functions

The network-facing objects, `FieldlogClient`, `AuthSession`, and `SyncEngine`, export `async fn` methods.
Their `impl` blocks carry `#[uniffi::export(async_runtime = "tokio")]`.
They appear as `async throws` in Swift and `suspend` functions in Kotlin,
so each platform calls them with its own concurrency model.
Rust futures run on a Tokio runtime owned by the core.

UniFFI's Swift helper does not forward Swift task cancellation to the Rust future.
[`uniffi-bindgen`](../crates/uniffi-bindgen/README.md#swift-task-cancellation) patches the generated helper
so cancelling a Swift `Task` cancels the Rust request, and checks that the upstream template still matches.
Kotlin coroutine cancellation works without a patch.

Synchronous exports, such as the `OfflineStore` methods that write files, block the calling thread.
The apps call them off the main thread: iOS through a serial `StoreWriter` queue and Android on `Dispatchers.IO`.

### Calling back into the app

Some work only the platform can do.
`AuthPlatform` is a foreign trait (`#[uniffi::export(foreign)]`) that each app implements:

```rust
pub trait AuthPlatform: Send + Sync {
    async fn authorize(&self, url: String) -> Result<Option<String>, AuthError>;
    fn load_secret(&self, key: String) -> Result<Option<String>, AuthError>;
    fn save_secret(&self, key: String, value: String) -> Result<(), AuthError>;
    fn clear_secret(&self, key: String) -> Result<(), AuthError>;
    fn preferred_language(&self) -> Option<String>;
}
```

The core runs the whole OIDC PKCE flow and decides when to read or refresh tokens.
The app only opens the system browser (`ASWebAuthenticationSession` or Chrome Custom Tabs)
and stores secrets in the Keychain or the Android Keystore.
See [`AuthPlatformAdapter.swift`](../ios/Fieldlog/AuthPlatformAdapter.swift)
and [`AndroidAuthPlatform.kt`](../android/app/src/main/java/dev/fieldlog/app/AndroidAuthPlatform.kt).

### Types and errors

- Identifiers cross FFI as `String` UUIDs, which every language handles without extra types.
- Timestamps are `jiff::Timestamp` inside Rust and `SystemTime` at the boundary,
  which UniFFI maps to `Date` in Swift and `java.time.Instant` in Kotlin.
- Exported error enums (`FieldlogError`, `AuthError`, `OfflineError`, `SyncError`, `EraseError`)
  become Swift `Error` enums and Kotlin exception hierarchies.
  Never name an error field `message`, because it clashes with Kotlin's `Exception.message`.
- Networking runs in Rust with `reqwest` and `rustls`, so the apps never see HTTP details.
  Debug cores may use plain HTTP to development hosts, and release cores reject it at compile time.

### Keeping the apps testable

Each app talks to the core through a small interface of its own,
such as `FieldlogServing` in Swift and `EntryClient` in Kotlin, backed by thin wrappers around the generated classes.
Native unit tests swap in fakes, such as `FakeSyncEngine`, to test UI state without the Rust library or a backend.

## Adding an exported function

1. **Write it in Rust.**
   Put shared contract or validation rules in `crates/api-types`,
   and client logic in the matching `crates/core/src` module.
   Annotate it with `#[uniffi::export]`, or add a method to an exported `impl` block.
   Use FFI-friendly types: records, enums, `String` ids, `SystemTime`, `Vec`, and `Option`.
2. **Test it in Rust.**
   Add unit tests next to the code and run `cargo test -p fieldlog-core`.
   This is where edge cases belong, because one test covers both apps.
3. **Regenerate the bindings.**
   Run `./scripts/build-ios.sh` and `./scripts/build-android.sh`, or `./build.sh`.
4. **Call it from both apps.**
   The function appears with a camel case name, for example `query_entries` becomes `queryEntries`.
   Add it to the app's service interface if the UI tests need a fake.
5. **Build and test both apps.**
   Run `cd android && ./gradlew assembleDebug` and the Xcode build, or `./test.sh --all` on macOS.

Changing a signature breaks the Swift and Kotlin call sites at compile time,
which makes the boundary easy to keep consistent.

## Tracing an app error to a server log

A failed request shows how one small feature crosses every layer, with each part written once.

1. The [backend middleware](../backend/src/middleware.rs) gives each request a random ID,
   logs the failure with a fixed `kind`, and returns the ID in the `x-request-id` header.
   The response body never says more than it did without the ID.
2. `check_status` in the [core client](../crates/core/src/client.rs) keeps the ID on the error it returns,
   unless it is too long or not a plain identifier.
3. `error_report` turns a `FieldlogError` into an `ErrorReport` with a stable code,
   the HTTP status, the detail, and the request ID.
   A queued save fails later, so `SyncOutcome` carries the same report.
4. The apps add the report below their own localized message.
   Every build shows the code and the first eight characters of the ID, such as `SERVER_ERROR · Ref: eb3a614e`.
   Debug builds also show the rest, with a **Copy error details** button.
   See [`SupportDetails.swift`](../ios/Fieldlog/SupportDetails.swift)
   and [`SupportDetails.kt`](../android/app/src/main/java/dev/fieldlog/app/SupportDetails.kt).

To find the cause, search the backend log for the reference.
With `LOG_FORMAT=json`:

```shell
grep eb3a614e backend.log | jq '{level, message, kind, status, route: .span.route}'
```

The log line names the error, such as `"kind": "database"` with status `503`.
An error without a reference is a rejected sign-in (`401`), a stale edit (`412`), a response the core could not use,
or a request that got no response from the backend.

To try it, start the backend, stop Postgres, and refresh the list in either app.

## Testing strategy

Most behavior is tested in Rust, where it is written once.

- **Core unit tests** cover the client against a local test server, the auth flow, the offline journal,
  sync replay with retries and conflicts, and the shared note logic.
- **Backend integration tests** in `backend/tests/` run the API against Postgres.
  [`client_e2e.rs`](../backend/tests/client_e2e.rs)
  drives the real core against the real backend in the live suite (`./test.sh --e2e`).
- **Native tests** cover UI state, platform adapters, and layouts on iOS and Android,
  using fakes for the core where possible.
- **Fuzzing** ([`fuzz/`](../fuzz/README.md)) targets the parsers, validators, and merge logic in the shared crates.
- **Mutation testing** ([`cargo-mutants`](https://mutants.rs/)) checks that the tests actually pin down the behavior.

See the [development guide](development.md) for the commands.

## Costs and trade-offs

- **Binary size.**
  The `release-mobile` profile uses `opt-level = "z"`, LTO, `panic = "abort"`, and symbol stripping.
  The core is about 5 MiB for `arm64-v8a` and 6 MiB for `x86_64` before APK compression.
- **Toolchains.**
  Building everything needs Rust with the mobile targets, Xcode, the Android NDK, and `cargo-ndk`.
  `./scripts/setup-dev.sh` installs everything except Xcode, but the first setup is heavier than a single-platform app.
- **Build times.**
  Each Rust change means rebuilding the core for every target and regenerating bindings before the apps see it.
  Debug builds and per-platform scripts keep the loop reasonable.
- **Debugging across FFI.**
  Native debuggers stop at the generated bindings.
  Rust logic is easiest to debug through its own tests, which is another reason to keep logic in Rust and test it there.
- **UniFFI gaps.**
  Some features need workarounds, such as the Swift cancellation patch.
  Pin the UniFFI version, and review generated code when upgrading.

## Lessons learned

- **Keep the boundary narrow and data-shaped.**
  Records in and records out, with a handful of stateful objects, are easier to evolve than fine-grained callbacks.
- **Let the core own the state machines.**
  The sync queue, conflict review, and auth flow are the parts most likely to diverge between two native codebases,
  and they are the parts most worth sharing.
- **Leave platform UX native.**
  Pickers, permissions, background scheduling, and secure storage stay in Swift and Kotlin,
  and the core asks for them through small callbacks or takes their results as plain data.
- **Share the contract with the server.**
  Putting validation in `api-types` means the apps reject an invalid draft by the same rules the backend enforces.
- **Watch for blocking calls.**
  Synchronous exports run on the caller's thread,
  so decide early which calls are `async` and which the apps must move off the main thread.
