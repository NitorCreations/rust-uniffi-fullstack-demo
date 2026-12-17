#!/usr/bin/env bash
# List or remove obsolete local Compose Postgres volumes without touching the active schema.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

List obsolete local Compose database volumes. The current schema's volume is never removed.
Start the current database before applying cleanup. Deleting a volume permanently deletes its notes.

OPTIONS:
    -h | --help       Display these instructions.
    -d | --dryrun     List candidates without deleting them (default).
    -a | --apply      Permanently delete the listed obsolete volumes.
    -v | --verbose    Display commands being executed."

# Require an explicit --apply before removing any volume.
parse_args() {
    DRY_RUN=true
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -h | --help) print_usage_and_exit 0 ;;
            -d | --dryrun) DRY_RUN=true ;;
            -a | --apply) DRY_RUN=false ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'" ;;
        esac
        shift
    done
}

# Remove only unused legacy or revisioned database volumes belonging to the selected Compose project.
prune_db() {
    local config project current legacy volumes volume revision
    local found=false
    cd "$REPO_ROOT"
    config=$(compose_db_identity bash ./infra/compose.sh)
    IFS=$'\t' read -r project current <<< "${config%$'\r'}"
    if [ -z "$project" ] || [[ "$current" != "${project}_db-data-"* ]]; then
        print_error_and_exit "Could not identify the current Compose database volume."
    fi
    legacy=$(docker volume ls --quiet --filter "label=com.docker.compose.project=$project" \
        --filter 'label=com.docker.compose.volume=db-data' --filter dangling=true)
    volumes=$(docker volume ls --quiet --filter "label=dev.fieldlog.database-project=$project" --filter dangling=true)
    volumes=$(printf '%s\n%s\n' "$legacy" "$volumes" | tr -d '\r' | sort -u)
    while IFS= read -r volume; do
        if [ "$volume" = "$current" ]; then
            continue
        fi
        case "$volume" in
            "${project}_db-data") ;;
            "${project}_db-data-"*)
                revision=${volume#"${project}_db-data-"}
                [[ "$revision" =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]] || continue
                ;;
            *) continue ;;
        esac
        if [ "$found" = false ] && [ "$DRY_RUN" = false ]; then
            docker volume inspect "$current" > /dev/null 2>&1 ||
                print_error_and_exit "Start the current database first: ./run-backend.sh --wait"
        fi
        found=true
        run_command docker volume rm "$volume"
    done <<< "$volumes"
    if [ "$found" = false ]; then
        printf 'No unused obsolete database volumes found.\n'
    fi
}

parse_args "$@"
prune_db
