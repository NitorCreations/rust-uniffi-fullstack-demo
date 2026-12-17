# fieldlog-core

The shared Rust core for the SwiftUI apps (iPhone, iPad, and Mac) and the Jetpack Compose app (Android),
exported with UniFFI.
The [shared Rust core guide](../../docs/rust-core.md) explains the binding pipeline, FFI design choices,
and how to add an exported function.

## Responsibilities

- **`FieldlogClient`:** Validates backend URLs and performs async HTTP requests to list, create, update,
  and delete entries and stream multipart JPEG photos and AAC audio clips,
  using the shared contracts in [`api-types`](../api-types/README.md).
  Edits send `If-Match` with `base_revision` and return `FieldlogError::Conflict` on stale revisions (`412`).
  Queued creates and edits attach a UUIDv7 `request_id` retained across retries so replays are idempotent.
  After the first full listing, `list_entries` fetches only the changes
  since its last change token from `GET /entries/changes`,
  and lists everything again when the backend answers `410`.
  `restore_entry` undoes a delete within ten minutes.
- **Shared note logic:** `query_entries` filters, searches, and sorts notes, `group_entries` puts them in date sections,
  and `all_tags`, `format_coordinates`, `share_text`, and `export_entries` (GeoJSON, GPX, or CSV)
  give both apps the same results as the web notebook.
- **`validate_draft`:** Runs the exact same title, note, and coordinate validation rules
  as the backend locally without a network round trip.
  `inspect_entry_audio` checks a recording with the backend's clip rules and reports its duration,
  and `entry_audio_limits` gives the apps the 30-second recording limit.
- **Errors:** `error_kind` classifies a `FieldlogError`,
  and `error_report` gives the stable code, HTTP status, technical detail, and backend request ID the apps show.
- **`AuthSession`:** Implements standard OpenID Connect Authorization Code + `S256` PKCE,
  validates `state`, ID token (`iss`, `aud`, `nonce`, signature via JWKS), and optional `at_hash`,
  refreshes tokens via the native secure-storage adapter (`AuthPlatform`),
  and attempts RFC 7009 refresh-token revocation using the discovered `revocation_endpoint` on sign-out.
  `begin_sign_in` / `complete_sign_in` persist an encrypted single-use transaction for process-death-safe Android auth.
- **`OfflineStore` & `LocalNotebook`:**
  Atomic JSON persistence with JPEG and M4A sidecars, isolated by `(canonical_backend_url, account_scope)`,
  plus a separate device-only notebook with explicit, crash-safe transfer into a signed-in account.
- **`SyncEngine`:** Single-flight FIFO replay, exponential backoff (`15s` to `120s`),
  conflict-review state machine, and file-backed multipart JPEG and audio streaming directly from private journal sidecars.
  Conflict review can keep the server's photos and clip when it revises a stale edit.
  `OfflineStore::enqueue_delete` queues a delete that supersedes the note's queued edit and hides the note at once.
  Replay sends it with `If-Match`, treats a note that is already gone as deleted,
  and turns a changed note into a conflict that only keeping the server's note resolves.
  `background_pass` runs one replay for the iOS background tasks and Android WorkManager,
  skipping the network when the queue is empty.
- **Account erasure (`erase.rs`):**
  Writes a durable purge obligation and receipt before sending `DELETE /account` with fresh browser reauthentication
  (`X-Fieldlog-Reauth`), blocking note reads/replay until deletion finishes.

## OIDC client and release URL configuration

Native OIDC sign-in uses a public PKCE client selected at build time
(never embed a client secret in a mobile binary).
The platform build scripts set `FIELDLOG_NATIVE_PLATFORM` to `ios`, `macos`, or `android`.
They map `FIELDLOG_IOS_OIDC_*`, `FIELDLOG_MACOS_OIDC_*`, or `FIELDLOG_ANDROID_OIDC_*` onto these shared build-time variables:

| Variable | Required | Purpose |
| --- | --- | --- |
| `FIELDLOG_OIDC_ISSUER` | For sign-in | Exact HTTPS issuer URL (for example `https://idp.example.com/realms/fieldlog`). |
| `FIELDLOG_OIDC_CLIENT_ID` | With issuer | Public OIDC client ID registered for this platform and build variant. |
| `FIELDLOG_OIDC_CALLBACK` | With issuer | Exact registered redirect URI (`dev.fieldlog.<platform>-debug:/oauth2redirect` in Debug; `https://<host>/auth/callback/<platform>` in Release). |
| `FIELDLOG_OIDC_AUDIENCE` | Optional | API audience parameter if required by your OIDC provider. |
| `FIELDLOG_OIDC_SCOPES` | Optional | Space-separated extra scopes beyond `openid email profile offline_access`. |
| `FIELDLOG_OIDC_PROFILE_URL` | Optional | Same-origin HTTPS URL for the **Manage account** link in Settings. |

For **Release** cores, also set `FIELDLOG_RELEASE_API_URL` and `FIELDLOG_RELEASE_OIDC_ISSUER` before building:

```shell
export FIELDLOG_RELEASE_API_URL=https://api.example.com
export FIELDLOG_RELEASE_OIDC_ISSUER=https://idp.example.com/realms/fieldlog
export FIELDLOG_OIDC_ISSUER="$FIELDLOG_RELEASE_OIDC_ISSUER"
export FIELDLOG_IOS_OIDC_CLIENT_ID=fieldlog-ios
export FIELDLOG_IOS_OIDC_CALLBACK=https://fieldlog.example.com/auth/callback/ios
./scripts/build-ios.sh --release
```

A macOS build sets `FIELDLOG_MACOS_OIDC_CLIENT_ID` and `FIELDLOG_MACOS_OIDC_CALLBACK` the same way,
with a Release callback of `https://<host>/auth/callback/macos`
and Debug callbacks of `dev.fieldlog.macos-debug:/oauth2redirect` or `dev.fieldlog.macos-test:/oauth2redirect`.
Each platform accepts only its own callback path and schemes.

Release cores embed these URLs at compile time, enforce HTTPS on every API and OIDC endpoint,
and reject development CAs and runtime host overrides.
Debug cores allow anonymous HTTP connections only to development hosts:
loopback (`http://localhost:8080`), the Android emulator host (`http://10.0.2.2:8080`),
`.local` names, and private network addresses for physical test devices.
Public hosts need HTTPS.
Debug cores also accept optional single-origin `DevelopmentTls` certificates for local testing.

## Build and test

```shell
cargo test -p fieldlog-core
```

After changing any exported UniFFI type or signature, regenerate bindings with
[`scripts/build-ios.sh`](../../scripts/build-ios.sh) and [`scripts/build-android.sh`](../../scripts/build-android.sh),
then rebuild both mobile apps.
Keep exported types FFI-friendly, as the [guide](../../docs/rust-core.md#types-and-errors) describes.
