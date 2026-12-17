# uniffi-bindgen

A small host-side wrapper around the UniFFI CLI.
It uses the same workspace UniFFI dependency as [`fieldlog-core`](../core/README.md),
so the bindings are generated with the version that built the Rust scaffolding.
It is a build tool, not part of either app’s runtime.

The [iOS](../../scripts/build-ios.sh)
and [Android](../../scripts/build-android.sh) build scripts invoke this crate to generate Swift
and Kotlin bindings from a host build of the core.
Use those scripts rather than editing the generated files.

To inspect the generator options, run `cargo run -p uniffi-bindgen -- generate --help` from the workspace root.

## Swift task cancellation

The iOS build script runs `patch-swift-cancellation` on the generator's staging output.
UniFFI 0.33.0 exposes Rust future cancellation in the C ABI, but its Swift helper does not use it.
The patch forwards Swift task cancellation for `async throws` exports and leaves nonthrowing exports unchanged.
It checks the pinned upstream templates and fails the build if they no longer match.
Keep `src/swift/upstream-async.swift` byte-for-byte identical to the generated helper, including comment wrapping.
The patch skips only the leading `slb-ignore-file` directive, which protects the fixture from comment reflow.
The Swift patch fixtures contain code from [UniFFI’s `Async.swift` template](https://docs.rs/crate/uniffi_bindgen/0.33.0/source/src/bindings/swift/templates/Async.swift),
licensed under the [Mozilla Public License, v2.0](https://mozilla.org/MPL/2.0/).

As of December 16, 2026, `0.33.0` is the latest published release and there is no upstream replacement in a release.
Track [UniFFI issue #2771](https://github.com/mozilla/uniffi-rs/issues/2771)
and [PR #3057](https://github.com/mozilla/uniffi-rs/pull/3057), which proposes per-callable Swift opt-in.

When upgrading UniFFI, review the patch and run `cargo test -p uniffi-bindgen`.
Once a release supports forwarding Swift task cancellation to Rust, opt in the mobile core’s HTTP methods if required
and regenerate the bindings without the patch.
Remove the patch only after [the iOS transport test](../../ios/FieldlogTests/TransportCancellationTests.swift) confirms
that cancellation throws `CancellationError` and closes a stalled HTTP connection.
