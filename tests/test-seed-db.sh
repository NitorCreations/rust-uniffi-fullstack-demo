#!/usr/bin/env bash
# Verify seed-script idempotence against an isolated disposable Compose Postgres database.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Check seed-script idempotence against an isolated, disposable Compose database.
Requires Docker. Does not read development credentials.
The test uses its own password and removes its database when it exits.

OPTIONS:
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Handle help before starting the isolated test database.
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

# Remove only this test's Compose project and preserve a failing test status.
cleanup_seed_test() {
    local status=$?
    trap - EXIT INT TERM
    if ! "${test_compose[@]}" down --volumes; then
        printf 'ERROR: Failed to remove disposable seed-test resources for %s.\n' "$COMPOSE_PROJECT_NAME" >&2
        status=1
    fi
    exit "$status"
}

# Run a single SQL statement inside the isolated database.
seed_test_sql() {
    "${test_compose[@]}" exec -T db \
        psql -X -A -t -q --set=ON_ERROR_STOP=1 -U fieldlog -d fieldlog -c "$1" | tr -d '\r'
}

# Seed twice and compare every entry after editing one of the first seed rows.
test_seed_idempotence() (
    local token project count edited before after
    token=$(od -An -N16 -tx1 /dev/urandom | tr -d '[:space:]')
    [ "${#token}" -eq 32 ] || print_error_and_exit "Could not generate an isolated Compose project name."
    project="fieldlog-seed-test-$token"
    local COMPOSE_PROJECT_NAME="$project"
    local FIELDLOG_POSTGRES_PASSWORD="fieldlog-seed-test-$token"
    local FIELDLOG_SCHEMA_REVISION
    FIELDLOG_SCHEMA_REVISION=$(schema_revision)
    export COMPOSE_PROJECT_NAME FIELDLOG_POSTGRES_PASSWORD FIELDLOG_SCHEMA_REVISION
    export FIELDLOG_COMPOSE_ENV_FILE=/dev/null
    local test_compose=(docker compose --env-file "$FIELDLOG_COMPOSE_ENV_FILE" -f infra/docker-compose.seed-test.yml -p "$project")

    if [ -n "$(docker ps -aq --filter "label=com.docker.compose.project=$project")" ] ||
        docker network inspect "${project}_default" > /dev/null 2>&1 ||
        docker volume inspect "${project}_test-db-data" > /dev/null 2>&1; then
        print_error_and_exit "The generated seed-test project already exists; no resources were changed."
    fi

    trap cleanup_seed_test EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    print_magenta "Starting an isolated Postgres for the seed test..."
    "${test_compose[@]}" up --wait --wait-timeout 60 db

    "${test_compose[@]}" exec -T db psql -Xq -v ON_ERROR_STOP=1 -U fieldlog -d fieldlog \
        -v seed_issuer=https://issuer.example.invalid -v seed_subject=1000001 -f - < scripts/seed-db.sql
    count=$(seed_test_sql 'SELECT count(*) FROM entries')
    [ "$count" = 6 ] || print_error_and_exit "Expected all six example notes."
    edited=$(seed_test_sql "UPDATE entries SET title = 'Edited seed entry', note = 'Keep this edit'
        WHERE id = (SELECT id FROM entries ORDER BY id LIMIT 1) RETURNING title")
    [ "$edited" = "Edited seed entry" ] || print_error_and_exit "Could not edit a seeded entry."
    before=$(seed_test_sql 'SELECT jsonb_agg(to_jsonb(entry) ORDER BY entry.id) FROM entries AS entry')

    "${test_compose[@]}" exec -T db psql -Xq -v ON_ERROR_STOP=1 -U fieldlog -d fieldlog \
        -v seed_issuer=https://issuer.example.invalid -v seed_subject=1000001 -f - < scripts/seed-db.sql
    after=$(seed_test_sql 'SELECT jsonb_agg(to_jsonb(entry) ORDER BY entry.id) FROM entries AS entry')
    [ "$before" = "$after" ] || print_error_and_exit "Reseeding changed or duplicated an existing entry."
    seed_test_sql "BEGIN;
        INSERT INTO deleted_identities (issuer, subject) SELECT issuer, subject FROM account_identities;
        DELETE FROM accounts WHERE id = 'f1e1d109-acc0-4000-8000-000000000001'; COMMIT;" > /dev/null
    "${test_compose[@]}" exec -T db psql -Xq -v ON_ERROR_STOP=1 -U fieldlog -d fieldlog \
        -v seed_issuer=https://issuer.example.invalid -v seed_subject=1000001 -f - < scripts/seed-db.sql
    count=$(seed_test_sql 'SELECT (SELECT count(*) FROM account_identities) + (SELECT count(*) FROM entries)')
    [ "$count" = 0 ] || print_error_and_exit "Reseeding restored a deleted identity or its notes."
    print_green "Seed script preserves existing notes and respects a deleted identity."
)

# Select the repository and verify Docker is available for the isolated seed test.
setup_seed_test() {
    cd "$REPO_ROOT"
    docker info > /dev/null 2>&1 || print_error_and_exit "Start Docker before running the seed test."
}

parse_args "$@"
setup_seed_test
test_seed_idempotence
