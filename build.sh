#!/usr/bin/env bash
# Build the Rust workspace and mobile debug apps with their generated bindings.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=./common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

USAGE="Usage: $0 [OPTIONS]

By default, build the Rust workspace and Android debug APK, plus the iOS and Mac apps on macOS.
The iOS build requires macOS and Xcode. Also installs the fieldlog-xtask test runner binary with cargo.
Does not start services, install or launch apps, or run tests.

OPTIONS:
    -a | --android       Build only the Android debug APK and its bindings.
    -i | --ios           Build only the iOS and Mac apps and their bindings.
    -D | --debug-core    Use the debug Rust core (default).
    -r | --release-core  Use the release Rust core; the apps are still debug builds.
    -o | --open          Open the built projects in Xcode and Android Studio.
    -h | --help          Display these instructions.
    -d | --dryrun        Print commands without running them.
    -v | --verbose       Display commands being executed."

# Select a single platform when requested and handle help, dry-run, and verbose mode.
parse_args() {
    PLATFORM=all
    CORE_PROFILE=--debug
    OPEN_PROJECT=false
    VERBOSE_ARGS=()
    local selected_core_profile=""
    while [ $# -gt 0 ]; do
        case "$1" in
            -a | --android)
                [ "$PLATFORM" != ios ] || print_usage_and_exit 1 "Use either --android or --ios, not both."
                PLATFORM=android
                ;;
            -i | --ios)
                [ "$PLATFORM" != android ] || print_usage_and_exit 1 "Use either --android or --ios, not both."
                PLATFORM=ios
                ;;
            -D | --debug-core)
                [ "$selected_core_profile" != --release ] ||
                    print_usage_and_exit 1 "Use either --debug-core or --release-core, not both."
                CORE_PROFILE=--debug
                selected_core_profile="$CORE_PROFILE"
                ;;
            -r | --release-core)
                [ "$selected_core_profile" != --debug ] ||
                    print_usage_and_exit 1 "Use either --debug-core or --release-core, not both."
                CORE_PROFILE=--release
                selected_core_profile="$CORE_PROFILE"
                ;;
            -o | --open) OPEN_PROJECT=true ;;
            -h | --help) print_usage_and_exit 0 ;;
            -d | --dryrun) DRY_RUN=true ;;
            -v | --verbose)
                VERBOSE_ARGS=(--verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'" ;;
        esac
        shift
    done
}

# Select the public OIDC registration for this platform when one command builds two different clients.
# The ordinary per-platform scripts also accept the unprefixed settings for single-platform builds.
build_platform_core() (
    local platform="$1" prefix="$2" setting name
    for setting in CLIENT_ID AUDIENCE SCOPES CALLBACK PROFILE_URL; do
        name="FIELDLOG_${prefix}_OIDC_${setting}"
        if [ -n "${!name:-}" ]; then
            export "FIELDLOG_OIDC_${setting}=${!name}"
        fi
    done
    run_command bash "./scripts/build-${platform}.sh" "$CORE_PROFILE" ${VERBOSE_ARGS[@]+"${VERBOSE_ARGS[@]}"}
)

# Build both iOS destinations and the Mac app without requiring a connected device or signing team.
build_ios() {
    local xcode_args=(-project ios/Fieldlog.xcodeproj -configuration Debug -derivedDataPath target/ios/build)
    build_platform_core ios IOS
    run_xcodebuild "${xcode_args[@]}" -scheme Fieldlog -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO build
    run_xcodebuild "${xcode_args[@]}" -scheme Fieldlog -destination 'generic/platform=iOS Simulator' \
        CODE_SIGNING_ALLOWED=NO build
    run_xcodebuild "${xcode_args[@]}" -scheme FieldlogMac -destination 'generic/platform=macOS' \
        CODE_SIGNING_ALLOWED=NO build
}

# Select the supported platforms and check their build prerequisites.
prepare_build() {
    cd "$REPO_ROOT"
    WITH_IOS=false
    if [ "$PLATFORM" = ios ] && [ "$BASH_PLATFORM" != mac ]; then
        print_error_and_exit "Building iOS requires macOS and Xcode. Use --android for an Android-only build."
    fi
    if [ "$PLATFORM" != android ] && [ "$BASH_PLATFORM" = mac ]; then
        WITH_IOS=true
    fi
    if [ "${DRY_RUN:-}" != true ] && [ "${DRYRUN:-}" != true ]; then
        check_command cargo
        if [ "$WITH_IOS" = true ]; then
            check_command xcodebuild
            check_command xcodegen
            check_command xcbeautify "Install xcbeautify with ./scripts/setup-dev.sh or brew install xcbeautify."
        fi
        if [ "$PLATFORM" != ios ]; then
            check_command cargo-ndk
            configure_android_sdk
        fi
    fi

}

# Build the selected artifacts, using checked-in SQLx metadata for full builds.
# Installs the `fieldlog-xtask` test runner binary first so `./test.sh` can skip the `cargo run` overhead
# while the runner's sources stay unchanged.
build_selected() {
    print_magenta "Installing the fieldlog-xtask test runner..."
    run_command cargo install --locked --path crates/xtask
    if [ "$PLATFORM" = all ]; then
        print_magenta "Building the Rust workspace..."
        run_command env SQLX_OFFLINE=true cargo build --locked --workspace
    fi
    if [ "$WITH_IOS" = true ]; then
        print_magenta "Building the iOS apps..."
        build_ios
    fi
    if [ "$PLATFORM" != ios ]; then
        print_magenta "Building the Android APK..."
        build_platform_core android ANDROID
        run_command bash ./android/gradlew --project-dir android assembleDebug
    fi
}

# Open the projects of the platforms that were built.
open_projects() {
    if [ "$WITH_IOS" = true ]; then
        open_xcode_project
    fi
    if [ "$PLATFORM" != ios ]; then
        open_android_studio
    fi
}

parse_args "$@"
prepare_build
build_selected
if [ "$OPEN_PROJECT" = true ]; then
    open_projects
fi
