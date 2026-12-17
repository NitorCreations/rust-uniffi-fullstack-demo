#!/usr/bin/env bash
# Insert example notes idempotently into the local Compose Postgres database.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Insert example notes into the local Compose database.
Start the current Compose database and wait until it is healthy. The backend is not required.
Rerunning this script leaves existing notes unchanged. Without an identity the notes are anonymous.
For a synthetic account set FIELDLOG_SEED_ISSUER and FIELDLOG_SEED_SUBJECT to the provisioned pair.

OPTIONS:
    -h | --help       Display these instructions.
    -d | --dryrun     Print the Compose command without running it.
    -v | --verbose    Display commands being executed."

# Handle help and enable dry-run mode when requested.
parse_args() {
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                print_usage_and_exit 0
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

# Load the example notes into the Compose database without overwriting existing rows.
seed_db() {
    cd "$REPO_ROOT"
    if [ "${DRY_RUN:-}" != true ] && [ "${DRYRUN:-}" != true ]; then
        local running_revision
        if ! running_revision=$(bash ./infra/compose.sh exec -T db printenv FIELDLOG_SCHEMA_REVISION) ||
            [ "${running_revision%$'\r'}" != "$(schema_revision)" ]; then
            print_error_and_exit "Start the current database first: ./run-backend.sh --wait (or ./infra/compose.sh up --wait db)."
        fi
    fi
    run_command bash ./infra/compose.sh exec -T db \
        psql -X --set=ON_ERROR_STOP=1 -v "seed_issuer=${FIELDLOG_SEED_ISSUER:-}" \
        -v "seed_subject=${FIELDLOG_SEED_SUBJECT:-}" -U fieldlog -d fieldlog --file=- < scripts/seed-db.sql
}

parse_args "$@"
seed_db
