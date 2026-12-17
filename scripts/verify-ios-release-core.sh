#!/usr/bin/env bash
# Verify the release Rust core profile and library hashes before an iOS or macOS release build.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Verify the Rust core before an iOS or macOS release build.
Xcode supplies CONFIGURATION and PROJECT_DIR. Release builds also require FIELDLOG_PUBLIC_SITE_HOST.

OPTIONS:
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Handle help and reject unsupported arguments before validating the core.
parse_args() {
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'" ;;
        esac
        shift
    done
}

# Verify the profile and library hashes for non-debug Xcode configurations.
verify_release_core() {
    if [ -z "${CONFIGURATION:-}" ]; then
        printf 'error: Xcode must provide CONFIGURATION.\n' >&2
        return 1
    fi
    if [ "$CONFIGURATION" = Debug ]; then
        return
    fi
    local host="${FIELDLOG_PUBLIC_SITE_HOST:-}"
    local label='[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?'
    local pattern="^${label}(\\.${label})+$"
    if [[ ${#host} -gt 253 || ! $host =~ $pattern ]]; then
        printf 'error: Release builds require FIELDLOG_PUBLIC_SITE_HOST (lowercase DNS host only).\n' >&2
        return 1
    fi
    if [ -z "${PROJECT_DIR:-}" ]; then
        printf 'error: Xcode must provide PROJECT_DIR.\n' >&2
        return 1
    fi

    local profile_file="$PROJECT_DIR/Frameworks/.fieldlog-core-profile"
    local framework="$PROJECT_DIR/Frameworks/FieldlogCore.xcframework"
    local error="Release builds require a matching release core. Run ./scripts/build-ios.sh --release."
    local actual lib
    if [ ! -f "$profile_file" ]; then
        printf 'error: %s\n' "$error" >&2
        return 1
    fi
    if ! actual=$(
        cd "$framework" || exit 1
        printf '%s\n' release-mobile
        # build-ios.sh --platform records only the slices it built, in this order.
        for lib in ios-arm64/libfieldlog_core.a ios-arm64-simulator/libfieldlog_core.a \
            macos-arm64_x86_64/libfieldlog_core.a; do
            if [ -f "$lib" ]; then
                shasum -a 256 "$lib"
            fi
        done
    ); then
        printf 'error: %s\n' "$error" >&2
        return 1
    fi
    if [ "$(cat "$profile_file")" != "$actual" ]; then
        printf 'error: %s\n' "$error" >&2
        return 1
    fi
}

parse_args "$@"
verify_release_core
