#!/usr/bin/env bash
set -euo pipefail

# Build the Rust core for Android with cargo-ndk and generate Kotlin bindings.
#
# Requires: Android NDK (Android Studio > SDK Manager > SDK Tools > NDK), ANDROID_NDK_HOME or ANDROID_HOME set,
# and cargo-ndk (`cargo install cargo-ndk --locked`).
#
# Outputs (both gitignored):
#   android/app/src/main/jniLibs/<abi>/libfieldlog_core.so
#   android/app/src/main/java/uniffi/fieldlog_core/fieldlog_core.kt
#
# ABIs: arm64-v8a (devices, Apple Silicon emulators) and x86_64 (Intel emulators).
# Override with ABIS="arm64-v8a" to build faster.

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Build the Rust libraries and generate Kotlin bindings.
For OIDC sign-in, supply the public OIDC client configuration described in crates/core/README.md.
Release also requires FIELDLOG_RELEASE_API_URL and FIELDLOG_RELEASE_OIDC_ISSUER.

OPTIONS:
    -h | --help       Display these instructions.
    -d | --debug      Build with the Cargo dev profile.
    -r | --release    Build with the Cargo release-mobile profile (default).
    -o | --open       Open the project in Android Studio after building.
    -v | --verbose    Display commands being executed."

# Select the Rust build profile and enable shell tracing when requested.
parse_args() {
    PROFILE="release-mobile"
    OPEN_PROJECT=false
    local selected_profile=""
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                print_usage_and_exit 0
                ;;
            -d | --debug)
                [ "$selected_profile" != release-mobile ] ||
                    print_error_and_exit "Use either --debug or --release, not both."
                PROFILE="dev"
                selected_profile="$PROFILE"
                ;;
            -r | --release)
                [ "$selected_profile" != dev ] ||
                    print_error_and_exit "Use either --debug or --release, not both."
                PROFILE="release-mobile"
                selected_profile="$PROFILE"
                ;;
            -o | --open)
                OPEN_PROJECT=true
                ;;
            -v | --verbose)
                set -x
                ;;
            *)
                print_usage_and_exit 1 "Unknown argument '$1'"
                ;;
        esac
        shift
    done
}

# Require cargo-ndk and locate the Android SDK if no SDK or NDK path is configured.
check_android_toolchain() {
    check_command cargo-ndk "cargo-ndk not found. Install it with: cargo install cargo-ndk --locked"

    configure_android_sdk
    if [[ -z "${ANDROID_NDK_HOME:-}" && -z "${ANDROID_HOME:-}" ]]; then
        print_error_and_exit "Set ANDROID_HOME or ANDROID_NDK_HOME."
    fi
}

# Build the selected Android ABIs and regenerate the Kotlin bindings from the host library.
build_android() {
    export FIELDLOG_NATIVE_PLATFORM=android
    local setting unprefixed prefixed
    for setting in CLIENT_ID AUDIENCE SCOPES CALLBACK PROFILE_URL; do
        unprefixed="FIELDLOG_OIDC_${setting}"
        prefixed="FIELDLOG_ANDROID_OIDC_${setting}"
        if [ -z "${!unprefixed:-}" ] && [ -n "${!prefixed:-}" ]; then
            export "${unprefixed}=${!prefixed}"
        fi
    done
    local profile="$1"
    local require_release=0
    local crate="fieldlog-core"
    local jni_libs="android/app/src/main/jniLibs"
    local kotlin_out="android/app/src/main/java"
    local abi_list abi host_lib
    local rust_targets=() ndk_args=() libraries=() hash_command=()

    cd "$REPO_ROOT"
    check_android_toolchain
    if [ "$profile" = release-mobile ]; then
        require_release=1
        print_magenta "Checking release URLs..."
        FIELDLOG_REQUIRE_RELEASE_CORE=0 cargo run --quiet -p "$crate" --example check_release_configuration
    elif [[ -n "${FIELDLOG_OIDC_ISSUER:-}" ]]; then
        cargo run --quiet -p "$crate" --example check_release_configuration -- --debug
    fi
    if command -v shasum > /dev/null; then
        hash_command=(shasum -a 256)
    elif command -v sha256sum > /dev/null; then
        hash_command=(sha256sum)
    else
        print_error_and_exit "Install shasum or sha256sum to record the core build profile."
    fi
    read -r -a abi_list <<< "${ABIS:-arm64-v8a x86_64}"

    for abi in "${abi_list[@]}"; do
        case "$abi" in
            arm64-v8a) rust_targets+=("aarch64-linux-android") ;;
            armeabi-v7a) rust_targets+=("armv7-linux-androideabi") ;;
            x86_64) rust_targets+=("x86_64-linux-android") ;;
            x86) rust_targets+=("i686-linux-android") ;;
            *)
                print_error_and_exit "Unknown ABI '$abi'."
                ;;
        esac
        ndk_args+=(-t "$abi")
        libraries+=("$abi/libfieldlog_core.so")
    done

    print_magenta "Installing Rust targets if missing..."
    rustup target add "${rust_targets[@]}" > /dev/null

    print_magenta "Building $crate for ${abi_list[*]} ($profile)..."
    rm -rf "$jni_libs"
    # The NDK x86_64 byte-swap header uses GNU inline asm, including in aws-lc's C11 sources.
    # Select the GNU dialect for this target without changing host or other ABI builds.
    # Enforce 16 KB ELF LOAD segment alignment explicitly regardless of NDK defaults.
    # --platform matches minSdk in android/app/build.gradle.kts.
    local page_align="-C link-arg=-Wl,-z,max-page-size=16384"
    CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="${CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS:+${CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS} }${page_align}" \
        CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS="${CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS:+${CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS} }${page_align}" \
        CFLAGS_x86_64_linux_android="${CFLAGS_x86_64_linux_android:--std=gnu11}" \
        FIELDLOG_REQUIRE_RELEASE_CORE="$require_release" \
        cargo ndk "${ndk_args[@]}" --platform 26 -o "$jni_libs" build -p "$crate" --lib --profile "$profile"

    # Bindings are generated from a host build: library mode reads the UniFFI metadata embedded in the binary.
    print_magenta "Generating Kotlin bindings..."
    cargo build -p "$crate" --lib
    case "$BASH_PLATFORM" in
        mac) host_lib="target/debug/libfieldlog_core.dylib" ;;
        windows) host_lib="target/debug/fieldlog_core.dll" ;;
        *) host_lib="target/debug/libfieldlog_core.so" ;;
    esac
    rm -rf "$kotlin_out/uniffi"
    cargo run --quiet -p uniffi-bindgen -- generate --library "$host_lib" --language kotlin --out-dir "$kotlin_out" --no-format

    (
        cd "$jni_libs"
        printf '%s\n' "$profile"
        "${hash_command[@]}" "${libraries[@]}"
    ) > "$jni_libs/.fieldlog-core-profile"

    print_green "Done: $REPO_ROOT/$jni_libs"
}

parse_args "$@"
build_android "$PROFILE"
if [ "$OPEN_PROJECT" = true ]; then
    open_android_studio
fi
