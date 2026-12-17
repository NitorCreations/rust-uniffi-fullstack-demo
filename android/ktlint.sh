#!/usr/bin/env bash
# Format or check handwritten Android Kotlin sources and Gradle Kotlin scripts with ktlint.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS] [FILES...]

Format handwritten Android Kotlin sources and Gradle Kotlin scripts by default.
Explicit files are relative to the caller's working directory.

OPTIONS:
    -F | --format     Fix formatting violations (default).
    -c | --check      Check without editing. Exit 1 if violations are found.
    -V | --version    Show the ktlint version.
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Parse the mode and choose Android-wide discovery only when no files were supplied.
parse_args() {
    local format=true
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -F | --format) format=true ;;
            -c | --check) format=false ;;
            -V | --version)
                KTLINT_ARGS=(--version)
                return
                ;;
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            -*) print_usage_and_exit 1 "Unknown argument '$1'" ;;
            *) break ;;
        esac
        shift
    done
    if [ "$#" -eq 0 ]; then
        cd "$REPO_ROOT/android"
        set -- 'app/src/**/*.kt' '**/*.kts' '!app/src/main/java/uniffi/**' '!**/build/**' '!**/.gradle/**'
    fi
    if [ "$format" = true ]; then
        set -- --format "$@"
    fi
    KTLINT_ARGS=("$@")
}

# Scoop's JAR shim changes directory, which breaks relative paths and globs from the caller.
run_ktlint() {
    local ktlint_home
    if [ "$BASH_PLATFORM" = windows ] && command -v scoop > /dev/null &&
        ktlint_home=$(scoop prefix ktlint 2> /dev/null | tr -d '\r') &&
        [ -n "$ktlint_home" ] && [ -f "$ktlint_home/ktlint.jar" ]; then
        exec java -jar "$ktlint_home/ktlint.jar" "$@"
    fi
    exec ktlint "$@"
}

parse_args "$@"
run_ktlint "${KTLINT_ARGS[@]}"
