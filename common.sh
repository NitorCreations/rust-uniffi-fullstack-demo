# shellcheck shell=bash
# Shared shell helpers for platform detection, colored logging, and command execution.

# Resolve the root from this file, not from the caller's working directory.
REPO_ROOT=$(
    unset CDPATH
    cd "$(dirname "${BASH_SOURCE[0]}")" && pwd
)
export REPO_ROOT

case "$(uname -s)" in
    Darwin) BASH_PLATFORM="mac" ;;
    MINGW* | MSYS* | CYGWIN* | Windows_NT*) BASH_PLATFORM="windows" ;;
    *) BASH_PLATFORM="linux" ;;
esac
export BASH_PLATFORM

# Print a message, using the given ANSI color only when stdout is a terminal and NO_COLOR is unset or empty.
print_color() {
    local color="$1" message="$2"
    if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
        printf '\033[1;%sm%s\033[0m\n' "$color" "$message"
    else
        printf '%s\n' "$message"
    fi
}

# Print a success message in green when color is enabled.
print_green() {
    print_color 32 "$1"
}

# Print a progress message in magenta when color is enabled.
print_magenta() {
    print_color 35 "$1"
}

# Print an error to stderr and exit with the given status, defaulting to 1.
print_error_and_exit() {
    print_color 31 "ERROR: $1" >&2
    exit "${2:-1}"
}

# Print the caller's usage text and exit.
# On error, include the message and write to stderr.
print_usage_and_exit() {
    if [ "$1" -ne 0 ]; then
        print_color 31 "ERROR: $2" >&2
        printf '%s\n' "$USAGE" >&2
    else
        printf '%s\n' "$USAGE"
    fi
    exit "$1"
}

# Require a command by name.
# Exit with an optional custom message if it is unavailable.
check_command() {
    local name="$1"
    command -v -- "$name" > /dev/null || print_error_and_exit "${2:-Required command $name not found.}"
}

# Find the default Android SDK when unconfigured, and pass native paths to tools on Windows.
configure_android_sdk() {
    local default_sdk=''
    case "$BASH_PLATFORM" in
        mac) default_sdk="$HOME/Library/Android/sdk" ;;
        windows)
            if [ -n "${LOCALAPPDATA:-}" ]; then
                default_sdk="$(cygpath -au "$LOCALAPPDATA")/Android/Sdk"
            fi
            ;;
        *) default_sdk="$HOME/Android/Sdk" ;;
    esac
    ANDROID_HOME="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
    if [ -z "$ANDROID_HOME" ] && [ -d "$default_sdk" ]; then
        ANDROID_HOME="$default_sdk"
    fi
    if [ "$BASH_PLATFORM" = windows ]; then
        if [ -n "${JAVA_HOME:-}" ]; then
            JAVA_HOME=$(cygpath -am "$JAVA_HOME")
            export JAVA_HOME
        fi
        if [ -n "$ANDROID_HOME" ]; then
            ANDROID_HOME=$(cygpath -am "$ANDROID_HOME")
        fi
        if [ -n "${ANDROID_SDK_ROOT:-}" ]; then
            ANDROID_SDK_ROOT=$(cygpath -am "$ANDROID_SDK_ROOT")
            export ANDROID_SDK_ROOT
        fi
        if [ -n "${ANDROID_NDK_HOME:-}" ]; then
            ANDROID_NDK_HOME=$(cygpath -am "$ANDROID_NDK_HOME")
            export ANDROID_NDK_HOME
        fi
    fi
    if [ -n "$ANDROID_HOME" ]; then
        export ANDROID_HOME
    fi
}

# Check the requested JDK major version and the tools required by Android builds.
test_jdk_version() {
    local java_home="$1" version="$2" tool
    [ -n "$java_home" ] || return 1
    for tool in java javac jlink; do
        [ -x "$java_home/bin/$tool" ] || return 1
    done
    [ -f "$java_home/release" ] &&
        grep -Eq "^JAVA_VERSION=\"${version}[.\"+-]" "$java_home/release"
}

# Identify the local database schema by its contents, including uncommitted changes.
schema_revision() {
    git -C "$REPO_ROOT" hash-object --no-filters backend/schema.sql
}

# Print the digest of the xtask runner's sources in the given checkout.
# It matches `fieldlog-xtask source-digest` from a binary built from the same sources, see crates/xtask/build.rs.
xtask_source_digest() {
    local root="$1" hash_command=(shasum -a 256)
    command -v shasum > /dev/null || hash_command=(sha256sum)
    (
        cd "$root"
        {
            printf '%s\n' Cargo.lock build.rs crates/xtask/Cargo.toml crates/xtask/build.rs
            find crates/xtask/src -type f -name '*.rs'
        } | LC_ALL=C sort | while IFS= read -r file; do
            # Hash stdin, because the name column differs between platforms.
            printf '%s  %s\n' "$("${hash_command[@]}" < "$file" | cut -d ' ' -f 1)" "$file"
        done | "${hash_command[@]}" | cut -d ' ' -f 1
    )
}

# Resolve the Compose project and database volume using the supplied Compose command and global options.
compose_db_identity() {
    check_command jq
    "$@" config --format json | jq -er '[.name, .volumes["schema-db"].name] | @tsv' | tr -d '\r'
}

# Run a function without command tracing, so --verbose does not print the secrets it handles.
# Pass secrets through variables or files, because the call itself and an assignment from its output are traced.
run_untraced() {
    local status
    case "$-" in
        *x*) ;;
        *)
            "$@"
            return
            ;;
    esac
    { set +x; } 2> /dev/null
    # Not `"$@" || status=$?`, which would turn off `set -e` inside the function.
    "$@"
    status=$?
    set -x
    return "$status"
}

# Read a KEY=VALUE (or export KEY=VALUE) entry from an env file, stripping optional matching quotes.
# The value may be a secret, so reading it is never traced.
read_env_value() {
    run_untraced parse_env_value "$@"
}

# Implement read_env_value.
parse_env_value() {
    local file="$1" key="$2" line value
    [ -f "$file" ] || return 1
    line=$(awk -F= -v key="$key" '{k = $1; sub(/^[[:space:]]*export[[:space:]]+/, "", k)} k == key {sub(/^[^=]*=/, ""); print; exit}' "$file")
    [ -n "$line" ] || return 1
    value="${line%$'\r'}"
    case "$value" in
        \"*\")
            value="${value#\"}"
            value="${value%\"}"
            ;;
        \'*\')
            value="${value#\'}"
            value="${value%\'}"
            ;;
    esac
    printf '%s\n' "$value"
}

# Print a random 48-character hexadecimal password for a disposable service.
random_password() {
    od -An -N24 -tx1 /dev/urandom | tr -d '[:space:]'
}

# Start a disposable Postgres container on a random loopback port and print its ID.
# The cluster has one `fieldlog` superuser with the given password and a `fieldlog` database.
# Docker removes the container when it stops.
start_disposable_postgres() {
    local password="$1"
    POSTGRES_PASSWORD="$password" docker run --detach --rm \
        --publish 127.0.0.1::5432 \
        --env POSTGRES_USER=fieldlog --env POSTGRES_DB=fieldlog --env POSTGRES_PASSWORD \
        --env POSTGRES_INITDB_ARGS=--auth-host=scram-sha-256 \
        postgres:18-alpine | tr -d '\r'
}

# Wait up to a minute for the Postgres in a container to accept TCP connections.
# On timeout, show the container's last log lines and exit.
wait_for_postgres() {
    local container_id="$1" _attempt
    for _attempt in {1..60}; do
        # Wait for TCP so this cannot mistake initdb's temporary Unix-socket server for Postgres.
        if docker exec "$container_id" pg_isready -q -h 127.0.0.1 -t 1 2> /dev/null; then
            return
        fi
        sleep 1
    done
    docker logs --tail 20 "$container_id" >&2 || true
    print_error_and_exit "Temporary Postgres did not become ready."
}

# Log a shell-quoted command and execute it unless DRY_RUN or DRYRUN is true.
run_command() {
    if [ "${DRY_RUN:-}" = true ] || [ "${DRYRUN:-}" = true ]; then
        printf 'DRYRUN:'
        printf ' %q' "$@"
        printf '\n'
    else
        printf 'Running:'
        printf ' %q' "$@"
        printf '\n'
        "$@"
    fi
}

# Format Xcode's combined output without masking failures.
# Callers enable pipefail.
run_xcodebuild() {
    if [ "${DRY_RUN:-}" = true ] || [ "${DRYRUN:-}" = true ]; then
        printf 'DRYRUN:'
        printf ' %q' xcodebuild "$@"
        printf ' 2>&1 | xcbeautify\n'
    else
        run_command xcodebuild "$@" 2>&1 | xcbeautify
    fi
}

# Open the generated Xcode project.
open_xcode_project() {
    run_command open "$REPO_ROOT/ios/Fieldlog.xcodeproj"
}

# Open the Android project in Android Studio, which keeps running after the script ends.
open_android_studio() {
    local project="$REPO_ROOT/android" studio="" candidate
    if [ "$BASH_PLATFORM" = mac ]; then
        run_command open -a "Android Studio" "$project"
        return
    fi
    for candidate in studio studio.sh android-studio studio64 \
        "${PROGRAMFILES:-}/Android/Android Studio/bin/studio64.exe" \
        "$HOME/scoop/apps/android-studio/current/bin/studio64.exe"; do
        if command -v "$candidate" > /dev/null; then
            studio="$candidate"
            break
        fi
    done
    [ -n "$studio" ] || print_error_and_exit "Android Studio not found. Open $project in it manually."
    if [ "$BASH_PLATFORM" = windows ]; then
        project=$(cygpath -aw "$project")
    fi
    if [ "${DRY_RUN:-}" = true ]; then
        run_command "$studio" "$project"
    else
        printf 'Running: %q %q\n' "$studio" "$project"
        nohup "$studio" "$project" > /dev/null 2>&1 &
    fi
}
