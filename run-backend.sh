#!/usr/bin/env bash
# Build and start the local Fieldlog backend and Postgres stack in Docker Compose.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=./common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

USAGE="Usage: $0 [OPTIONS] [--] [COMPOSE UP ARGS...]

Build and run the backend and Postgres in Docker.
Use a fresh database volume when the bootstrap schema changes, preserving older volumes.
Insert example notes before the backend starts if the database is empty.
Set FIELDLOG_SEED_DB=false to disable automatic seeding.

OPTIONS:
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed.
    -D | --down       Stop the Compose stack, including a collector started with --otel.
    -c | --clean      Before starting, delete all local Fieldlog Docker data: containers,
                      photo volumes, and every notebook database volume of the Compose project.
                      Keeps .env. Cannot be combined with --down.
    -o | --otel       Start a local OpenTelemetry Collector and export metrics to it.
    -i | --init       Create or complete the local .env file before starting.
    -f | --force      Rebuild the backend and recreate the containers, keeping database data.
    -d | --dryrun     Print the commands without running them.

Put script options first. Remaining arguments go to 'docker compose up' (or 'docker compose down' with --down).
Use --detach (or -- -d) to run in the background, or -- --help for Compose help.
--no-recreate is not supported because schema changes can require a new container."

# Parse script options first, then forward remaining arguments to Compose.
parse_args() {
    WITH_OTEL=false
    INIT_ENV=false
    FORCE_RECREATE=false
    STOP_STACK=false
    CLEAN_DATA=false
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                print_usage_and_exit 0
                ;;
            -v | --verbose)
                set -x
                ;;
            -D | --down)
                STOP_STACK=true
                ;;
            -c | --clean)
                CLEAN_DATA=true
                ;;
            -o | --otel)
                WITH_OTEL=true
                ;;
            -i | --init)
                INIT_ENV=true
                ;;
            -f | --force)
                FORCE_RECREATE=true
                ;;
            -d | --dryrun)
                DRY_RUN=true
                ;;
            --)
                shift
                break
                ;;
            *)
                break
                ;;
        esac
        shift
    done

    if [ "$STOP_STACK" = true ]; then
        [ "$INIT_ENV" = false ] || print_usage_and_exit 1 "Do not combine --down with --init."
        [ "$CLEAN_DATA" = false ] || print_usage_and_exit 1 "Do not combine --down with --clean."
        COMPOSE_ARGS=("$@")
        return
    fi

    local arg
    for arg in "$@"; do
        case "$arg" in
            --no-recreate | --no-recreate=true)
                print_usage_and_exit 1 "--no-recreate can keep Postgres on an outdated schema."
                ;;
        esac
    done

    COMPOSE_ARGS=(--build)
    if [ "$FORCE_RECREATE" = true ]; then
        COMPOSE_ARGS+=(--force-recreate)
    fi
    COMPOSE_ARGS+=("$@")
}

# Delete the Compose project's containers and volumes, including every notebook database revision.
# Keeps .env intact.
clean_local_data() {
    check_command jq
    local project volume
    project=$("${BACKEND_COMPOSE_COMMAND[@]}" config --format json | jq -er '.name' | tr -d '\r')
    [ -n "$project" ] || print_error_and_exit "Could not identify the Compose project."
    print_magenta "Deleting all local data for Compose project '${project}'..."
    run_command "${BACKEND_COMPOSE_COMMAND[@]}" down --remove-orphans --volumes
    while IFS= read -r volume; do
        [ -n "$volume" ] || continue
        run_command docker volume rm -f "$volume"
    done < <(docker volume ls --format '{{.Name}}' | tr -d '\r' | grep -E "^${project}_db-data(-[0-9a-f]+)?$" || true)
}

# Prepare the selected local Compose services and settings.
prepare_backend() {
    cd "$REPO_ROOT"
    export RUST_LOG="${RUST_LOG:-info}"

    BACKEND_COMPOSE_COMMAND=(bash ./infra/compose.sh)
    BACKEND_SERVICES="backend and Postgres"
    if [ "$WITH_OTEL" = true ]; then
        BACKEND_COMPOSE_COMMAND+=(-f infra/docker-compose.otel.yml)
        BACKEND_SERVICES+=", OpenTelemetry Collector"
    fi
    if [ "$STOP_STACK" = true ]; then
        return
    fi
    if [ "$INIT_ENV" = true ]; then
        run_command bash ./scripts/setup-local-env.sh
    fi
}

# Start or stop the prepared Compose services.
start_backend() {
    if [ "$STOP_STACK" = true ]; then
        print_magenta "Stopping Fieldlog services..."
        run_command exec "${BACKEND_COMPOSE_COMMAND[@]}" down --remove-orphans "$@"
        # A dry run only prints the command and continues here.
        return
    fi

    if [ "$CLEAN_DATA" = true ]; then
        clean_local_data
    fi

    print_magenta "Starting ${BACKEND_SERVICES}..."
    run_command exec "${BACKEND_COMPOSE_COMMAND[@]}" up "$@"
}

parse_args "$@"
prepare_backend
start_backend ${COMPOSE_ARGS[@]+"${COMPOSE_ARGS[@]}"}
