#!/usr/bin/env bash
# Run Docker Compose for the local Fieldlog development stack.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

# Separate Compose global options from the subcommand so volume provisioning uses the same project.
parse_args() {
    COMPOSE=(
        docker compose
        --env-file "${FIELDLOG_COMPOSE_ENV_FILE:-.env}"
        -f infra/docker-compose.yml
        -f infra/docker-compose.local.yml
    )
    PROVISION=true
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -f | --file | -p | --project-name | --env-file | --project-directory | --profile | --parallel | --ansi | --progress)
                [ "$#" -gt 1 ] || print_error_and_exit "Missing value for Compose option $1."
                COMPOSE+=("$1" "$2")
                shift 2
                ;;
            --dry-run | --dry-run=true | -h | --help)
                PROVISION=false
                COMPOSE+=("$1")
                shift
                ;;
            -v | --verbose)
                set -x
                shift
                ;;
            -*)
                COMPOSE+=("$1")
                shift
                ;;
            *) break ;;
        esac
    done
    case "${1:-}" in
        up | create | run | scale | watch) ;;
        *) PROVISION=false ;;
    esac
    local arg
    for arg in "$@"; do
        case "$arg" in
            -h | --help) PROVISION=false ;;
            --) break ;;
        esac
    done
    COMPOSE_COMMAND=("${COMPOSE[@]}" "$@")
}

# Create the selected revision's volume if missing, without relabeling or deleting existing volumes.
ensure_database_volume() {
    local config project volume
    config=$(compose_db_identity "${COMPOSE[@]}")
    IFS=$'\t' read -r project volume <<< "${config%$'\r'}"
    if [ -z "$project" ] || [ "$volume" != "${project}_db-data-${FIELDLOG_SCHEMA_REVISION}" ]; then
        print_error_and_exit "Could not identify the current Compose database volume."
    fi
    if ! docker volume inspect "$volume" > /dev/null 2>&1; then
        docker volume create --label "dev.fieldlog.database-project=$project" "$volume" > /dev/null
    fi
}

# Select the database revision and provision its volume when needed.
prepare_compose() {
    cd "$REPO_ROOT"
    FIELDLOG_SCHEMA_REVISION=$(schema_revision)
    export FIELDLOG_SCHEMA_REVISION
    if [ "$PROVISION" = true ]; then
        ensure_database_volume
    fi
}

parse_args "$@"
prepare_compose
exec "${COMPOSE_COMMAND[@]}"
