# Android

The Jetpack Compose app calls the shared Rust core ([`fieldlog-core`](../crates/core/README.md)) through UniFFI.
The Kotlin code owns the UI and platform adapters, and the core owns networking, auth, offline storage, and sync.
The [shared Rust core guide](../docs/rust-core.md) explains the boundary.

## Build

Run the [workspace setup](../README.md#prerequisites), apply its shell exports,
and [start the backend](../README.md#1-start-the-backend-and-web-preview).
If your Android SDK is outside the default location
(`~/Library/Android/sdk` on macOS, `%LOCALAPPDATA%/Android/Sdk` on Windows),
set `ANDROID_HOME` before building.
On Windows, run shell scripts from Git Bash.

From the repository root, build the Rust `.so` libraries and generate Kotlin bindings:

```shell
./scripts/build-android.sh --debug --open
```

`--open` opens the project in Android Studio.
To build a debug APK without it, run Gradle from `android/`:

```shell
./gradlew assembleDebug
```

Rerun `./scripts/build-android.sh` after changing `crates/core` or `crates/core/uniffi.toml`.
Choose `--debug` for the Cargo dev profile or `--release` for the size-optimized `release-mobile` profile.
Release builds verify the recorded profile and `.so` SHA-256 checksums (`verifyReleaseCore`),
enable R8 shrinking (`app/proguard-rules.pro`), enforce 16 KB ELF `LOAD` page alignment,
read signing credentials from `fieldlog.signing.*` / `FIELDLOG_ANDROID_SIGNING_*`
(or `-Pfieldlog.allowUnsignedRelease=true` for local unsigned inspection),
and require `FIELDLOG_PUBLIC_SITE_HOST`.
Set `FIELDLOG_AUTH_CALLBACK_HOST` only to override the sign-in callback host,
which defaults to the host of the HTTPS OIDC callback, or else to the public site host.

Gradle and compilation require a full JDK 25 containing `java`, `javac`, and `jlink`
(the app still emits Java 17 bytecode for Android `minSdk = 26`).
On macOS, `export JAVA_HOME=$(/usr/libexec/java_home -F -v 25)` selects an installed JDK 25.

## Accounts and secure storage

The welcome screen offers **Continue without an account** for an offline device-only notebook.
When both an HTTPS backend and a build-time configured OIDC issuer are present,
it also offers **Create account** and **Sign in**.
See [native OIDC build configuration](../crates/core/README.md#oidc-client-and-release-url-configuration).

Use `dev.fieldlog.android-debug:/oauth2redirect` for Debug builds,
`dev.fieldlog.android-test:/oauth2redirect` for isolated UI tests,
and Verified App Links (`https://<host>/auth/callback/android`) for Release builds.
Sign-in opens Chrome Custom Tabs using an encrypted single-use Core transaction that survives Android process death.
Refresh tokens and identity records are encrypted with Android Keystore AES-256-GCM inside `noBackupFilesDir`,
with cloud backup and device transfer disabled and `FLAG_SECURE` applied.

Signing in leaves device-only notes in the local notebook.
Open **Settings → Review device notes** to explicitly move them to the signed-in account or keep them on the device.
Settings also supports an optional **Manage account** link (`FIELDLOG_OIDC_PROFILE_URL`),
**Sign out**, and a two-step **Delete account** requiring fresh browser reauthentication.
It also has an **Appearance** choice (System, Light, or Dark)
and, on Android 13 and later, an **App language** link to the system language page.
When a backend request for a note fails, the error shows a stable code
and, when the backend sent a request ID, its first eight characters as a reference to the backend log.
Debug builds also show the status, technical detail, and full request ID, with a button to copy them.
In debug builds, **Developer settings** can switch to anonymous development mode (`http://10.0.2.2:8080`).

## Format

[Workspace setup](../README.md#prerequisites) installs `ktlint` (`brew install ktlint` or `scoop install ktlint`).
From `android/`, run:

```shell
./ktlint.sh          # format
./ktlint.sh --check  # check only
```

Both commands use [`.editorconfig`](.editorconfig) and exclude generated UniFFI bindings and Gradle output.

## Offline drafts and background sync

Drafts, confirmed entries, and queued saves are scoped per `(backend_url, account_scope)` under `noBackupFilesDir`.
The shared Rust `SyncEngine` handles FIFO replay, exponential backoff, and conflict review (`412`/`409`/`410`),
while Android `WorkManager` schedules background retries when connectivity returns.
Unsaved photos, a new audio recording, and newly captured coordinates stay in memory until you tap **Save**;
once queued, the stripped JPEG and audio sidecars and the UUIDv7 `request_id` persist across restarts.
Deleting a synced note while offline, or when the backend is unreachable, queues the delete and hides the note.
A queued delete replaces any queued edit of that note, appears as **Deleting** in the pending list, and has no undo.
If the note changed on another device, sync keeps it, and conflict review only offers **Keep the note**.

## Audio clips

**Record audio** asks for the `RECORD_AUDIO` permission,
then records one AAC clip of up to 30 seconds with `MediaRecorder` into the app cache.
The core checks the recording before it can be saved.
Leaving the app stops a recording and keeps what was recorded.
Clips play from memory through `MediaPlayer`, and saved clips download on the first press of play.

## Location and observation time

The editor captures one location fix only when you ask for it, and never tracks location in the background.
The permission prompt asks for precise and approximate location together.
With **Precise** granted, the fix comes from the fused provider on Android 12 and later, or GPS or network before that.
With only **Approximate** granted, the fix comes from the fused or network provider,
and the editor says the attached location is approximate.
Stale fixes older than 15 seconds are ignored.

The **Observed** field starts at the current time for a new note and at the note's observation time for an edit.
Change it with the date and time pickers.
An untouched field leaves the time to the core, so a new note uses its request time and an edit keeps the stored time.
Like a newly captured location, a picked time is kept across process death but not in the closed draft.

## New note shortcut and Quick Settings tile

Long-press the launcher icon for the **New note** shortcut,
or add the **New note** tile from the Quick Settings editor.
Both open `MainActivity` with the `dev.fieldlog.app.action.NEW_NOTE` action, which opens the new-note editor.
When the app is signed out on the welcome screen, the action continues without an account into the device notebook.
On a locked device, the tile asks you to unlock first.
From a shell, `adb shell am start -a dev.fieldlog.app.action.NEW_NOTE -n dev.fieldlog.app/.MainActivity` does the same.

## Optional Google Maps Lite preview

The **Notes** and **Map** tabs share the same loaded entries.
The default build has zero Google Play Services dependencies (`src/noMaps/`)
and displays a coordinate list for all located notes.
To compile the optional interactive Google Maps Lite preview (`src/maps/`):

1. Enable **Maps SDK for Android** and create a restricted API key for `dev.fieldlog.app`
   and your build certificate's SHA-1 fingerprint (`./gradlew :app:signingReport`).
2. Set `fieldlog.mapsApiKey` in `~/.gradle/gradle.properties` or `FIELDLOG_MAPS_API_KEY` in the environment,
   then rebuild. Do not commit the key.
3. Run on a device or emulator with Google Play services.
   The **Map** tab and note details load maps by default.
   Turning off **Load maps automatically** in Settings shows coordinates until you tap **Show map**.

## Run on an emulator

Create a virtual device in Android Studio's Device Manager or via `./scripts/setup-dev.sh --emulator`.
Click **Run** in Android Studio, or from `android/` run `./gradlew installDebug`.
The default debug URL `http://10.0.2.2:8080` reaches `localhost:8080` on your host machine.

## Tablet and foldable layouts

The app adapts to the window width with Material 3 adaptive layouts (`AdaptiveLayout.kt` and `NotesScreen.kt`).

- **Compact (phones, folded foldables):** a bottom navigation bar,
  and a selected note, map pin, or queued save review opens on its own with back to return.
- **Medium (600 dp, unfolded foldables and portrait tablets):** a navigation rail replaces the bottom bar.
- **Expanded (840 dp, landscape tablets and large unfolded foldables):**
  `ListDetailPaneScaffold` keeps the notes list beside the selected note or queued save review,
  the map shows the selected note in a side pane,
  and the editor and settings float as cards over the notes instead of covering the window.

Back, including the predictive back gesture, steps through earlier details before returning to the list.
To try the layouts, create a **Pixel Tablet** or **Pixel Fold** virtual device in Android Studio's Device Manager,
or the **Resizable (Experimental)** device, which switches between phone, foldable, and tablet sizes from its toolbar.
Rotate or fold the device to switch between layouts while the selection stays in place.

`AdaptiveLayoutTest` checks the navigation type for each width in the JVM unit tests,
and `AdaptiveLayoutUiTest` renders the navigation and list-detail panes at compact, medium,
and expanded window sizes with `DeviceConfigurationOverride.WindowSize` as part of the instrumented tests below.
To run only those on the UI-test emulator:

```shell
ANDROID_SERIAL=emulator-5554 ./gradlew -Pfieldlog.uiTests=true connectedDebugAndroidTest \
  -Pandroid.testInstrumentationRunnerArguments.class=dev.fieldlog.app.AdaptiveLayoutUiTest
```

## Test the app

Run `./test.sh --all android-lint-unit android-ui-tests` from the repository root,
or run Gradle directly from `android/`:

```shell
./gradlew lintDebug testDebugUnitTest
```

For Compose UI and instrumented tests on a dedicated API 26–35 emulator (never a personal device):

```shell
ANDROID_SERIAL=emulator-5554 ./gradlew -Pfieldlog.uiTests=true connectedDebugAndroidTest
```

`-Pfieldlog.uiTests=true` installs the isolated `dev.fieldlog.app.uitest` package
and resets its local state before each test.

### Unit test coverage

```shell
./gradlew -Pfieldlog.coverage=true createDebugUnitTestCoverageReport
```

Open `android/app/build/reports/coverage/test/debug/index.html` (also generated by `./test.sh --all --coverage`).
