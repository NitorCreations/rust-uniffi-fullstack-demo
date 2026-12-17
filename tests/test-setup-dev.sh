#!/usr/bin/env bash
# Verify Android JDK validation without installing development tools.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Verify Android JDK validation without installing development tools.

OPTIONS:
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Accept help before creating temporary JDK fixtures.
parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'." ;;
        esac
        shift
    done
}

# Remove only the JDK fixtures owned by this test.
cleanup() {
    rm -rf "$TEST_DIR"
}

# Create an executable placeholder for each tool needed by Android setup.
create_jdk() {
    local directory="$1" version="$2" tool
    mkdir -p "$directory/bin"
    printf 'JAVA_VERSION="%s"\n' "$version" > "$directory/release"
    for tool in java javac jlink; do
        printf '#!/bin/sh\n# Placeholder JDK tool for setup validation.\nexit 0\n' > "$directory/bin/$tool"
        chmod +x "$directory/bin/$tool"
    done
}

# Reject incomplete runtimes and other major versions even when javac is present.
test_jdk_validation() {
    local jdk="$TEST_DIR/jdk with spaces"
    create_jdk "$jdk" 25.0.4.1
    test_jdk_version "$jdk" 25
    rm "$jdk/bin/jlink"
    if test_jdk_version "$jdk" 25; then
        print_error_and_exit "An incomplete runtime without jlink was accepted."
    fi
    for version in 17.0.13 250.0.1; do
        create_jdk "$jdk" "$version"
        if test_jdk_version "$jdk" 25; then
            print_error_and_exit "A JDK with major version $version was accepted as Java 25."
        fi
    done
}

parse_args "$@"
TEST_DIR=$(mktemp -d)
trap cleanup EXIT
test_jdk_validation
print_green "Development JDK setup tests passed."
