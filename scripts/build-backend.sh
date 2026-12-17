#!/usr/bin/env bash
# Refresh or verify SQLx offline metadata against disposable Postgres and build the backend.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Refresh SQLx metadata against a temporary Postgres initialized from backend/schema.sql,
then build the backend. The existing development database is not used.

OPTIONS:
    -c | --check      Check SQLx metadata without updating it or building a binary.
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Select metadata verification instead of the default refresh and build.
parse_args() {
    CHECK=false
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -c | --check) CHECK=true ;;
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'" ;;
        esac
        shift
    done
}

# Stop the temporary container if it was started.
# Docker removes it automatically.
stop_postgres() {
    if [ -n "$container_id" ]; then
        docker stop "$container_id" > /dev/null || true
    fi
}

# Load the bootstrap schema into disposable Postgres and refresh or verify SQLx metadata.
prepare_queries() (
    local container_id='' password address
    local prepare_args=(--workspace)
    trap stop_postgres EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM

    password=$(random_password)
    print_magenta "Starting temporary Postgres for SQLx checks..."
    container_id=$(start_disposable_postgres "$password")
    wait_for_postgres "$container_id"
    docker exec -i "$container_id" psql -X -q -v ON_ERROR_STOP=1 -U fieldlog -d fieldlog -f - < backend/schema.sql
    address=$(docker port "$container_id" 5432/tcp | tr -d '\r')

    if [ "$CHECK" = true ]; then
        prepare_args+=(--check)
    fi
    SQLX_OFFLINE=false DATABASE_URL="postgres://fieldlog:$password@$address/fieldlog" \
        cargo sqlx prepare "${prepare_args[@]}" -- --all-targets --locked
)

# Check the prerequisites for refreshing or verifying SQLx metadata.
check_backend_prerequisites() {
    cd "$REPO_ROOT"
    check_command cargo-sqlx "Install sqlx-cli with ./scripts/setup-dev.sh or see backend/README.md."
    docker info > /dev/null 2>&1 || print_error_and_exit "Start Docker before running this command."
}

# Build the backend after updating the SQLx metadata.
build_prepared_backend() {
    if [ "$CHECK" = false ]; then
        SQLX_OFFLINE=true cargo build --locked -p backend
    fi
}

parse_args "$@"
check_backend_prerequisites
prepare_queries
build_prepared_backend
