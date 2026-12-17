# iOS, iPadOS, and macOS

The SwiftUI apps call the shared Rust core ([`fieldlog-core`](../crates/core/README.md)) through UniFFI.
The Swift code owns the UI and platform adapters, and the core owns networking, auth, offline storage, and sync.
The [shared Rust core guide](../docs/rust-core.md) explains the boundary.
One set of sources in `Fieldlog/` builds the `Fieldlog` iPhone and iPad app (iOS 18+)
and the `FieldlogMac` Mac App Store app (macOS 15+).
Mac-only entitlements live in `Fieldlog/macOS/`,
and `Fieldlog/PlatformSupport.swift` holds the few platform differences the shared views need.

## Build

Follow the [workspace prerequisites](../README.md#prerequisites)
and [start the backend](../README.md#1-start-the-backend-and-web-preview).
From the repository root, build the XCFramework, generate the Swift bindings and Xcode project,
and open the project in Xcode:

```shell
./scripts/build-ios.sh --debug --open
```

Rerun `./scripts/build-ios.sh` after changing `crates/core` or `ios/project.yml`.
Choose `--debug` for the Cargo dev profile or `--release` for the size-optimized `release-mobile` profile.
Release app builds verify the recorded profile and library checksums (`scripts/verify-ios-release-core.sh`)
and fail unless they match a release core.
The release core requires [build-time approved HTTPS URLs](../crates/core/README.md#oidc-client-and-release-url-configuration)
and rejects development CAs.
The build script applies a [Swift cancellation patch](../crates/uniffi-bindgen/README.md#swift-task-cancellation)
so cancelling a Swift `Task` cancels the in-flight Rust HTTP future.
The project targets iOS 18+, macOS 15+, and Swift 6 (`ios/project.yml`).
`./scripts/build-ios.sh` builds the iOS device, iOS simulator, and universal macOS slices.
Pass `--platform ios` or `--platform macos` to build only one platform while iterating.
Native OIDC sign-in uses `ASWebAuthenticationSession` and device-only Keychain storage
(`kSecAttrAccessibleWhenUnlockedThisDeviceOnly`).
Release builds use `ASWebAuthenticationSession.Callback.https` on `/auth/callback/ios` with
`webcredentials` + `applinks` Associated Domains (`Fieldlog/Fieldlog-Release.entitlements`).
Debug builds keep `dev.fieldlog.ios-debug:/oauth2redirect` in `Fieldlog/Info-Debug.plist`.

## Welcome, local notebook, and sign in

The welcome screen offers **Continue Without an Account** for an offline device-only notebook.
When both an HTTPS backend and a build-time configured OIDC issuer are present,
it also offers **Create Account** and **Sign In**, opening the provider's page in the system browser.
See [native OIDC client configuration](../crates/core/README.md#oidc-client-and-release-url-configuration).

Signing in leaves device-only notes on the device.
In **Settings → Device notebook**, review the destination account and choose **Move Notes** or **Keep on Device**.
Moving includes saved photos and coordinates, leaving unfinished drafts on the device.
Settings shows the account's name and email, an optional **Manage Account** link
when `FIELDLOG_OIDC_PROFILE_URL` is configured, **Sign Out**, and a two-step **Delete Account**
that requires fresh same-account browser reauthentication before erasing server and device data.
Settings also has an **Appearance** choice (System, Light, or Dark),
and on iPhone and iPad an **App Language** link to the app's page in the system settings.

When a backend request for a note fails, the error shows a stable code
and, when the backend sent a request ID, its first eight characters as a reference to the backend log.
Debug builds also show the status, technical detail, and full request ID, with a button to copy them.

A debug app includes a **Developer** section in Settings (and on the welcome screen)
to set a backend URL and identity issuer URL, switch to anonymous development mode (`http://localhost:8080`),
or return to the welcome screen.
Release builds lock the backend and issuer to the URLs embedded in the Rust core
and require `FIELDLOG_PUBLIC_SITE_HOST` for the Terms, Privacy Policy, Support, and web deletion links.

## Format

[Workspace setup](../README.md#macos) installs SwiftFormat (`brew install swiftformat`).
From `ios/`, run:

```shell
swiftformat .
```

[`.swiftformat`](.swiftformat) excludes generated bindings and frameworks.
Run `swiftformat --lint .` to check without modifying files.

## Run on a simulator

In Xcode on an Apple Silicon Mac, select the `Fieldlog` scheme and an iPhone simulator, then press **Cmd+R**.
The debug app defaults to `http://localhost:8080`, which reaches the local Compose backend on your Mac.
Select **Developer Settings → Use Development Mode Without Sign-In** to send notes to the local backend
and view them in the [live web preview](http://localhost:8080/notes).

## Run on a physical iPhone

1. Connect and unlock your iPhone, trust the Mac, and enable Developer Mode if prompted.
   Choose a signing team for the `Fieldlog` target in Xcode
   (set `DEVELOPMENT_TEAM` in `ios/Fieldlog.local.xcconfig` to persist it across XcodeGen runs).
2. Select the iPhone as the run destination and run the Debug app with **Cmd+R**.
3. Choose **Continue Without an Account** to use the offline device notebook without a server,
   or point Settings at an HTTPS deployment configured with your OIDC provider.

## iPad layout

The app shell is a sidebar-adaptable `TabView`.
iPhone shows a tab bar, and iPad shows a sidebar with a pending-save summary.
On regular width, the notes list drives a detail column through list selection,
and the map shows a selected note in an inspector beside it.
Settings, sign-in, and the editor open as form sheets.
**New Note** is a prominent compose button within thumb reach,
beside the tab bar on iPhone and at the bottom trailing corner of the notes list and the map on iPad.
On Mac it is a titled button at the trailing end of the window toolbar.
The iPad app keeps one window, like the Mac app, because every window would share the same sync.
With a hardware keyboard, the app menu offers **New Note** (⌘N), **Refresh Notes** (⌘R), and **Settings…** (⌘,),
the View menu switches between **Notes** (⌘1) and **Map** (⌘2),
and a note's toolbar offers **Edit** (⌘E) and **Delete** (⌘⌫).
Buttons, menu items, and titles use Apple's title-style capitalization.

## Quick entry

Several shortcuts open the new-note editor directly, once the notebook can take a new note:

- **Link:** `fieldlog://new`, which the app registers next to the debug sign-in callback scheme.
  Try it on a simulator with `xcrun simctl openurl booted fieldlog://new`.
- **Shortcuts and Siri:** the **New Note** action (`NewEntryIntent`) and the
  "New note in Fieldlog" phrase ("Uusi merkintä sovelluksessa Fieldlog" in Finnish).
  The phrases live in `Fieldlog/AppShortcuts.xcstrings`. The Mac app offers the same action in Shortcuts.
- **Widget:** a small **New Note** Home Screen widget from the `FieldlogWidgets` extension
  (`FieldlogWidgets/`, bundle ID `dev.fieldlog.app.widgets`), embedded in the iPhone and iPad app only.
- **Control:** a **New Note** Control Center control from the same extension, which opens `fieldlog://new`.

The extension compiles only `FieldlogWidgets/` and `Fieldlog/QuickEntryLink.swift`, and does not link the Rust core.
Set `DEVELOPMENT_TEAM` once in `ios/Fieldlog.local.xcconfig` to sign the app, the extension, and the test targets.

## Mac app

`FieldlogMac` is a native SwiftUI app with a single notebook window,
the same list and detail layout as iPad with a Notes and Map picker in the toolbar, and the same menu commands,
except that **Edit** has no ⌘E, which is **Use Selection for Find** on the Mac.
Build the XCFramework with its macOS slice, then run the `FieldlogMac` scheme on **My Mac**:

```shell
./scripts/build-ios.sh --debug
xcodebuild -project ios/Fieldlog.xcodeproj -scheme FieldlogMac -destination platform=macOS test
```

- **Sandbox:** The app runs in the App Sandbox with outgoing network, location, Photos, audio input,
  and user-selected read-only file access (`Fieldlog/macOS/FieldlogMac*.entitlements`).
  Debug builds also allow a loopback listener, which the unit tests use.
- **Photos:** `PhotosPicker` and dragging an image file onto the editor. The Mac app has no camera capture.
- **Export:** The notes list's **Export** menu shares every loaded note
  as a GeoJSON, GPX, or CSV file through the system sharing menu,
  as the share sheet does on iPhone and iPad.
- **Sign-in:**
  Release builds use `ASWebAuthenticationSession.Callback.https` on `/auth/callback/macos`
  with the `FIELDLOG_MACOS_OIDC_*` client settings described in the
  [core README](../crates/core/README.md#oidc-client-and-release-url-configuration).
  Register the Mac app ID and that callback with the OIDC provider and in `apple-app-site-association`.
  Debug builds use the `dev.fieldlog.macos-debug:/oauth2redirect` scheme.
- **Keychain:** Signed builds keep secrets in the data protection keychain, like iOS.
  Debug builds signed to run locally have no application identifier for it,
  so they use the login keychain, which may ask for access the first time.
  Set `DEVELOPMENT_TEAM[sdk=macosx*]` in `ios/Fieldlog.local.xcconfig` to sign with your team instead.
- **App Store:** Archive the `FieldlogMac` scheme with a release core
  (`./scripts/build-ios.sh --release` with the release URLs) and validate it in the Organizer.
  The Rust core is a universal (`arm64` and `x86_64`) static library, so the app is universal too.

## Test the app

After generating the bindings and Xcode project, select the `Fieldlog` or `FieldlogMac` scheme and press **Cmd+U**,
or run `./test.sh --all ios-tests macos-tests` from the repository root.
`FieldlogMacTests` runs the platform-neutral `FieldlogTests` sources on macOS.
The iPad split view and inspector UI test runs only on an iPad simulator.
The browser sign-in cancellation test runs only on iOS,
because macOS asks for permission before every browser sign-in session.

- `FieldlogTests` exercises the ViewModel, account/erasure state machines, image resizing and EXIF stripping,
  Swift task cancellation across UniFFI, and Rust core validation/timestamp round trips.
- `FieldlogUITests` launches the Debug app with `-FieldlogUITesting` (isolated defaults, Keychain, and offline directory)
  to smoke-test the welcome flow, English/Finnish localization and regional formatting,
  invalid backend rejection, blank-title validation, and offline queueing without requiring a backend.
- `FieldlogMacUITests` launches the Mac app the same way and checks that the app menu has one guarded Settings item
  and that **File › New Note** saves a note.
  It drives the real mouse and keyboard, and macOS asks once to allow UI automation for the test runner.

To run both targets manually on a dedicated simulator:

```shell
set -o pipefail
xcodebuild -project ios/Fieldlog.xcodeproj -scheme Fieldlog -configuration Debug \
    -destination "platform=iOS Simulator,id=$SIMULATOR_UDID" -parallel-testing-enabled NO test 2>&1 | xcbeautify
```

Add `-enableCodeCoverage YES -resultBundlePath target/ios-coverage.xcresult` to inspect
coverage with `xcrun xccov view --report --only-targets target/ios-coverage.xcresult`
(or run `./test.sh --all --coverage`).

### Location, photos, and offline flows

- **Location:** Location capture is one-time and explicit (never background tracking).
  In the simulator, use **Features → Location → Custom Location** or [`Fixtures/Helsinki.gpx`](Fixtures/Helsinki.gpx).
  The **Map** tab and each located note show Apple MapKit maps by default.
  Turning off **Show maps automatically** in Settings shows coordinates first,
  with a **Show Map** button and a notice that loading a map reveals the viewed area to Apple Maps.
  On Mac, a Notes and Map picker in the toolbar (⌘1 and ⌘2) switches between the notes and the full map.
- **Photos:** Uses `PhotosPicker` (no full photo-library permission),
  image drag and drop, and camera capture on iPhone and iPad,
  normalizes orientation onto sRGB, downscales to `<= 2560 px` / `<= 3 MB`,
  and strips EXIF/GPS metadata before queueing.
- **Audio:** **Record Audio** asks for the microphone,
  then records one AAC clip of up to 30 seconds with `AVAudioRecorder`.
  The core checks the clip before it can be saved.
  Leaving the app stops a recording and keeps what was recorded.
  A new recording stays in memory until you save, as new photos do, and the queued clip persists as a sidecar.
  Saved clips download on the first press of play.
- **Offline:** Confirmed entries, drafts, and queued saves are scoped per `(backend_url, account_scope)`.
  They live in `Application Support/FieldlogOffline` with `isExcludedFromBackup = true`,
  and with `FileProtectionType.complete` on iPhone and iPad.
  On Mac the directory is inside the app's sandbox container.
  Stale edits trigger `ConflictReview` so you can keep the server version, revise against the latest revision,
  or save your queued draft as a copy.
- **Offline deletes:** Deleting a synced note while the backend is unreachable,
  or deleting a note that has a queued edit, queues the delete instead and hides the note.
  The queue shows it as **Deleting** with the note's title, it is never offered for editing,
  and an offline delete has no undo offer because nothing reached the backend yet.
  If the note changed on another device, the delete stops for review, where **Keep the Note** is the only choice.
