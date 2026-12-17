#!/usr/bin/env bash
# Create or complete the local Compose .env file without replacing existing values.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Create or complete the local Compose environment without replacing existing values.
FIELDLOG_COMPOSE_ENV_FILE selects the file (default: .env in the repository root).
This does not change passwords in existing database volumes.

OPTIONS:
    -h | --help       Display these instructions.
    -f | --force      Replace the entire file with a new local Postgres password.
                      Existing databases are not reset.
    -v | --verbose    Display commands being executed."

# Parse replacement and help options before making any changes.
parse_args() {
    FORCE=false
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -h | --help) print_usage_and_exit 0 ;;
            -f | --force) FORCE=true ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'." ;;
        esac
        shift
    done
}

# Remove an unfinished replacement file without touching the original.
cleanup_temporary_env() {
    if [ -n "${TEMP_ENV:-}" ]; then
        rm -f "$TEMP_ENV"
    fi
}

# Read a simple Compose assignment, rejecting ambiguous, duplicate, or empty settings.
read_setting() {
    local key="$1" count value
    count=$(awk -v key="$key" '
        $0 ~ "^[[:space:]]*(export[[:space:]]+)?" key "[[:space:]]*=" { count++ }
        END { print count+0 }
    ' "$ENV_FILE")
    [ "$count" -le 1 ] || print_error_and_exit "Multiple $key assignments in $ENV_FILE; resolve them manually."
    if [ "$count" -eq 0 ]; then
        return 0
    fi
    if ! grep -q "^${key}=" "$ENV_FILE"; then
        print_error_and_exit "Use a simple $key=VALUE assignment in $ENV_FILE."
    fi
    value=$(read_env_value "$ENV_FILE" "$key") || print_error_and_exit "Set $key in $ENV_FILE or remove its empty assignment."
    [ -n "$value" ] || print_error_and_exit "Set $key in $ENV_FILE or remove its empty assignment."
    printf '%s' "$value"
}

# Prepare missing values before writing so validation failures leave the file unchanged.
# Call it untraced, because it handles the password.
prepare_settings() {
    local postgres_password
    postgres_password=$(read_setting FIELDLOG_POSTGRES_PASSWORD)
    if [ -z "$postgres_password" ]; then
        postgres_password=$(openssl rand -hex 32)
        SETTINGS+=("FIELDLOG_POSTGRES_PASSWORD=$postgres_password")
    fi
}

# Select and validate the target file before preparing local settings.
initialize_local_env() {
    cd "$REPO_ROOT"
    check_command openssl
    ENV_FILE=${FIELDLOG_COMPOSE_ENV_FILE:-.env}
    [ ! -L "$ENV_FILE" ] || print_error_and_exit "Refusing to modify a symlink: $ENV_FILE."
    if [ -e "$ENV_FILE" ] && [ ! -f "$ENV_FILE" ]; then
        print_error_and_exit "$ENV_FILE is not a regular file."
    fi
    TARGET_ENV=$ENV_FILE
    if [ "$FORCE" = true ]; then
        ENV_FILE=/dev/null
    elif [ ! -e "$ENV_FILE" ]; then
        (
            umask 077
            set -C
            : > "$ENV_FILE"
        )
    fi
    SETTINGS=()
}

# Print the prepared settings, one assignment per line.
# Call it untraced, because it prints the password.
print_settings() {
    printf '%s\n' "${SETTINGS[@]}"
}

# Print the names of the prepared settings.
# Call it untraced, because it expands their values.
print_setting_names() {
    local setting
    for setting in "${SETTINGS[@]}"; do
        printf '  %s\n' "${setting%%=*}"
    done
}

# Write the prepared settings without replacing existing values unless forced.
write_local_env() {
    if [ "$FORCE" = true ]; then
        TEMP_ENV=$(
            umask 077
            mktemp "${TARGET_ENV}.XXXXXX"
        )
        trap cleanup_temporary_env EXIT
        run_untraced print_settings > "$TEMP_ENV"
        mv -f "$TEMP_ENV" "$TARGET_ENV"
        TEMP_ENV=
        print_green "Replaced $TARGET_ENV with new local settings."
    elif [ "${#SETTINGS[@]}" -gt 0 ]; then
        chmod go-rwx "$ENV_FILE"
        {
            printf '\n'
            run_untraced print_settings
        } >> "$ENV_FILE"
        print_green "Added missing local settings to $ENV_FILE. Existing values were preserved."
    else
        print_green "Local settings are already present in $ENV_FILE."
    fi
}

# Report written field names without disclosing their values.
report_local_env() {
    if [ "${#SETTINGS[@]}" -gt 0 ]; then
        printf '%s\n' "Fields written:"
        run_untraced print_setting_names
    fi
    printf '%s\n' "Existing database passwords are not rotated."
}

parse_args "$@"
initialize_local_env
run_untraced prepare_settings
write_local_env
report_local_env
