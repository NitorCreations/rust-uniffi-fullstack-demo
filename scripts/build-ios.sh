#!/usr/bin/env bash
# Build the Rust core for iOS and macOS and generate the XCFramework, Swift bindings, and Xcode project.
set -euo pipefail

# Outputs (all gitignored):
#   ios/Frameworks/FieldlogCore.xcframework  static libraries + C header/modulemap
#   ios/Fieldlog/Generated/fieldlog_core.swift  Swift bindings, compiled into the app targets
#   ios/Fieldlog.xcodeproj  Xcode project, generated from ios/project.yml
#
# Builds for Apple Silicon iOS devices and simulators (aarch64-apple-ios, aarch64-apple-ios-sim)
# and a universal macOS library (aarch64-apple-darwin, x86_64-apple-darwin).
# Add x86_64-apple-ios to SIM_TARGETS if you need an Intel simulator.

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

DEVICE_TARGET="aarch64-apple-ios"
SIM_TARGETS=("aarch64-apple-ios-sim")
MACOS_TARGETS=("aarch64-apple-darwin" "x86_64-apple-darwin")
MACOS_DEPLOYMENT_TARGET="15.0"
# XCFramework slice libraries in checksum order, shared with verify-ios-release-core.sh.
SLICE_LIBS=(
    ios-arm64/libfieldlog_core.a
    ios-arm64-simulator/libfieldlog_core.a
    macos-arm64_x86_64/libfieldlog_core.a
)

USAGE="Usage: $0 [OPTIONS]

Build the Rust XCFramework and generate the Swift bindings and Xcode project for iOS and macOS.
For OIDC sign-in, supply the public OIDC client configuration described in crates/core/README.md.
Release also requires FIELDLOG_RELEASE_API_URL and FIELDLOG_RELEASE_OIDC_ISSUER.

OPTIONS:
    -h | --help                Display these instructions.
    -D | --debug               Build with the Cargo dev profile.
    -r | --release             Build with the Cargo release-mobile profile (default).
    -p | --platform PLATFORM   Build ios, macos, or all slices (default: all).
    -o | --open                Open the project in Xcode after building.
    -d | --dryrun              Print commands without running them.
    -v | --verbose             Display commands being executed."

# Parse command-line options into script globals.
parse_args() {
    PROFILE="release-mobile"
    PLATFORM="all"
    OPEN_PROJECT=false
    local selected_profile=""
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                print_usage_and_exit 0
                ;;
            -D | --debug)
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
            -p | --platform)
                [ $# -gt 1 ] || print_usage_and_exit 1 "Missing value for $1"
                case "$2" in
                    ios | macos | all) PLATFORM="$2" ;;
                    *) print_usage_and_exit 1 "Unknown platform '$2'" ;;
                esac
                shift
                ;;
            -o | --open)
                OPEN_PROJECT=true
                ;;
            -d | --dryrun)
                DRY_RUN=true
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

# Succeed when the selected --platform includes the given platform (ios or macos).
builds_platform() {
    [ "$PLATFORM" = all ] || [ "$PLATFORM" = "$1" ]
}

# Print the effective OIDC setting for a platform (ios or macos) and setting suffix (for example CALLBACK).
# An explicit unprefixed FIELDLOG_OIDC_* value wins over the platform-prefixed one.
platform_oidc_value() {
    local unprefixed="FIELDLOG_OIDC_$2"
    local prefixed
    prefixed="FIELDLOG_$(printf '%s' "$1" | tr '[:lower:]' '[:upper:]')_OIDC_$2"
    if [ -n "${!unprefixed:-}" ]; then
        printf '%s' "${!unprefixed}"
    else
        printf '%s' "${!prefixed:-}"
    fi
}

# Export the compile-time platform and OIDC client settings for one platform (ios or macos).
# Call it only in a subshell so one platform's settings never reach another platform's build.
export_platform_env() {
    local setting value
    export FIELDLOG_NATIVE_PLATFORM="$1"
    for setting in CLIENT_ID AUDIENCE SCOPES CALLBACK PROFILE_URL; do
        value="$(platform_oidc_value "$1" "$setting")"
        if [ -n "$value" ]; then
            export "FIELDLOG_OIDC_${setting}=$value"
        fi
    done
    if [ "$1" = macos ]; then
        export MACOSX_DEPLOYMENT_TARGET="$MACOS_DEPLOYMENT_TARGET"
    fi
}

# Validate the public native configuration for one platform (ios or macos) and profile.
check_platform_configuration() {
    local platform="$1" profile="$2" crate="$3"
    (
        export_platform_env "$platform"
        if [ "$profile" = dev ]; then
            if [[ -n "${FIELDLOG_OIDC_ISSUER:-}" ]]; then
                run_command cargo run --quiet -p "$crate" --example check_release_configuration -- --debug
            fi
        else
            FIELDLOG_REQUIRE_RELEASE_CORE=0 run_command cargo run --quiet -p "$crate" --example check_release_configuration
        fi
    )
}

# Build the core library for one platform (ios or macos) and each given Rust target.
build_platform_targets() {
    local platform="$1" profile="$2" crate="$3" require_release="$4"
    shift 4
    (
        export_platform_env "$platform"
        local target
        for target in "$@"; do
            print_magenta "Building $crate for $target ($profile)..."
            FIELDLOG_REQUIRE_RELEASE_CORE="$require_release" \
                run_command cargo build -p "$crate" --lib --profile "$profile" --target "$target"
        done
    )
}

# Print the NativeClient.xcconfig entries for one platform (ios or macos) and profile.
# The iOS keys are unprefixed and the macOS keys use a FIELDLOG_MACOS_ prefix.
native_client_settings() {
    local platform="$1" profile="$2"
    local prefix="FIELDLOG_" callback
    if [ "$platform" = macos ]; then
        prefix="FIELDLOG_MACOS_"
    fi
    callback="$(platform_oidc_value "$platform" CALLBACK)"
    if [ "$profile" = dev ]; then
        callback="${callback:-dev.fieldlog.$platform-debug:/oauth2redirect}"
        printf '%sNATIVE_DEBUG_SCHEME = %s\n' "$prefix" "${callback%%:*}"
    elif [[ "$callback" == https://* ]]; then
        local callback_host="${callback#https://}"
        printf '%sAUTH_CALLBACK_HOST = %s\n' "$prefix" "${callback_host%%/*}"
    fi
}

# Build the selected device, simulator, and macOS libraries, regenerate Swift bindings, and package the XCFramework.
build_apple_core() {
    local profile="$1"
    local require_release=0
    local profile_dir="$profile"
    local crate="fieldlog-core" lib_name="libfieldlog_core" module_name="fieldlog_coreFFI"
    local build_dir="$REPO_ROOT/target/ios"
    local headers_dir="$build_dir/headers"
    local xcframework="$REPO_ROOT/ios/Frameworks/FieldlogCore.xcframework"
    local profile_file="$REPO_ROOT/ios/Frameworks/.fieldlog-core-profile"
    local xcconfig="$REPO_ROOT/ios/Frameworks/NativeClient.xcconfig"
    local swift_out="$REPO_ROOT/ios/Fieldlog/Generated"
    local platforms=() targets=() library_args=()
    local platform target sim_libs macos_libs settings

    cd "$REPO_ROOT"

    if [ "$BASH_PLATFORM" != mac ]; then
        print_error_and_exit "Apple builds need macOS with Xcode."
    fi
    check_command xcbeautify "Install xcbeautify with ./scripts/setup-dev.sh or brew install xcbeautify."
    check_command xcodegen "Install xcodegen with ./scripts/setup-dev.sh or brew install xcodegen."
    if builds_platform ios; then
        platforms+=(ios)
        targets+=("$DEVICE_TARGET" "${SIM_TARGETS[@]}")
    fi
    if builds_platform macos; then
        platforms+=(macos)
        targets+=("${MACOS_TARGETS[@]}")
    fi

    if [ "$profile" = dev ]; then
        profile_dir="debug"
    else
        require_release=1
        print_magenta "Checking release URLs..."
    fi
    for platform in "${platforms[@]}"; do
        check_platform_configuration "$platform" "$profile" "$crate"
    done

    print_magenta "Installing Rust targets if missing..."
    if [ "${DRY_RUN:-}" = true ]; then
        run_command rustup target add "${targets[@]}"
    else
        rustup target add "${targets[@]}" > /dev/null
    fi

    if builds_platform ios; then
        build_platform_targets ios "$profile" "$crate" "$require_release" "$DEVICE_TARGET" "${SIM_TARGETS[@]}"
    fi
    if builds_platform macos; then
        build_platform_targets macos "$profile" "$crate" "$require_release" "${MACOS_TARGETS[@]}"
    fi

    # Bindings are generated from a host build: library mode reads the UniFFI metadata embedded in the binary.
    print_magenta "Generating Swift bindings..."
    run_command cargo build -p "$crate" --lib
    run_command rm -rf "$build_dir/swift" "$headers_dir"
    run_command cargo run --quiet -p uniffi-bindgen -- generate --library "target/debug/$lib_name.dylib" --language swift --out-dir "$build_dir/swift" --no-format
    run_command cargo run --quiet -p uniffi-bindgen -- patch-swift-cancellation "$build_dir/swift/fieldlog_core.swift"

    run_command mkdir -p "$headers_dir"
    run_command cp "$build_dir/swift/$module_name.h" "$headers_dir/"
    # The XCFramework needs the modulemap to be called module.modulemap.
    run_command cp "$build_dir/swift/$module_name.modulemap" "$headers_dir/module.modulemap"

    if builds_platform ios; then
        # Merge simulator architectures into one fat library (no-op with a single target).
        sim_libs=()
        for target in "${SIM_TARGETS[@]}"; do
            sim_libs+=("target/$target/$profile_dir/$lib_name.a")
        done
        run_command mkdir -p "$build_dir/sim"
        run_command lipo -create "${sim_libs[@]}" -output "$build_dir/sim/$lib_name.a"
        library_args+=(
            -library "target/$DEVICE_TARGET/$profile_dir/$lib_name.a" -headers "$headers_dir"
            -library "$build_dir/sim/$lib_name.a" -headers "$headers_dir"
        )
    fi
    if builds_platform macos; then
        macos_libs=()
        for target in "${MACOS_TARGETS[@]}"; do
            macos_libs+=("target/$target/$profile_dir/$lib_name.a")
        done
        run_command mkdir -p "$build_dir/macos"
        run_command lipo -create "${macos_libs[@]}" -output "$build_dir/macos/$lib_name.a"
        library_args+=(-library "$build_dir/macos/$lib_name.a" -headers "$headers_dir")
    fi

    print_magenta "Creating XCFramework..."
    run_command rm -f "$profile_file"
    run_command rm -rf "$xcframework"
    run_xcodebuild -create-xcframework "${library_args[@]}" -output "$xcframework"

    # Xcode compiles the entire generated directory.
    # Don't leave bindings from previous builds there.
    run_command rm -rf "$swift_out"
    run_command mkdir -p "$swift_out"
    run_command cp "$build_dir/swift/fieldlog_core.swift" "$swift_out/"

    if [ "${DRY_RUN:-}" != true ]; then
        write_profile_record "$xcframework" "$profile" > "$profile_file"

        settings=""
        for platform in "${platforms[@]}"; do
            settings+="$(native_client_settings "$platform" "$profile")"$'\n'
        done
        settings="$(printf '%s' "$settings" | sed '/^$/d')"
        if [ -n "$settings" ]; then
            printf '%s\n' "$settings" > "$xcconfig"
        fi
    fi

    # The spec lists the bindings and framework above, so generate the project last.
    print_magenta "Generating the Xcode project..."
    run_command xcodegen generate --spec ios/project.yml --project ios
    print_green "Done: $xcframework"
}

# Print the profile and the checksums of the slice libraries present in the given XCFramework.
write_profile_record() {
    local lib
    (
        cd "$1"
        printf '%s\n' "$2"
        for lib in "${SLICE_LIBS[@]}"; do
            if [ -f "$lib" ]; then
                shasum -a 256 "$lib"
            fi
        done
    )
}

parse_args "$@"
build_apple_core "$PROFILE"
if [ "$OPEN_PROJECT" = true ]; then
    open_xcode_project
fi
