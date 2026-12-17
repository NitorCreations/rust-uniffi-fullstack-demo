#!/usr/bin/env bash
# Run cargo-mutants over the workspace in parallel shards, each against its own disposable Postgres database.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Mutation-test the Rust workspace with cargo-mutants and report the mutants no test caught.
The mutants are split over parallel shards. Each shard tests a private copy of the source tree
against its own database in one disposable Postgres container, including the tests that need Postgres.
A whole-workspace run takes hours. Narrow it with --package, --file, --re, or --in-diff.
Needs cargo-mutants, cargo-nextest, jq, and a running Docker daemon.

OPTIONS:
    -s | --shards N       Split the mutants over N parallel shards (default: 4).
    -p | --package NAME   Mutate only this package. Repeat the option for several packages.
    -f | --file GLOB      Mutate only files matching the glob. Repeat the option for several globs.
    -r | --re REGEX       Mutate only mutants whose description matches REGEX, such as a function name.
                          Repeat the option for several patterns.
    -i | --in-diff REF    Mutate only code changed since the Git revision REF.
    -o | --output DIR     Write the reports under DIR (default: target/mutants).
    -l | --list           List the selected mutants without testing them.
    -d | --dryrun         Print the commands without running them.
    -h | --help           Display these instructions.
    -v | --verbose        Display commands being executed."

# Needs a development CA and server that only tests/test-production-db.sh provides.
TLS_ONLY_TEST='server::database::tests::isolated_production_tls'

# Read the options into SHARDS, SELECTION, FILTERS, IN_DIFF, OUTPUT, LIST_ONLY, and DRY_RUN.
parse_args() {
    SHARDS=4
    SELECTION=()
    FILTERS=()
    IN_DIFF=''
    OUTPUT='target/mutants'
    LIST_ONLY=false
    DRY_RUN=false
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -s | --shards)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a number of shards"
                SHARDS="$2"
                shift
                ;;
            -p | --package)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a package name"
                SELECTION+=(--package "$2")
                shift
                ;;
            -f | --file)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a file glob"
                SELECTION+=(--file "$2")
                shift
                ;;
            -r | --re)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a regular expression"
                FILTERS+=(--re "$2")
                shift
                ;;
            -i | --in-diff)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a Git revision"
                IN_DIFF="$2"
                shift
                ;;
            -o | --output)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a directory"
                OUTPUT="$2"
                shift
                ;;
            -l | --list) LIST_ONLY=true ;;
            -d | --dryrun) DRY_RUN=true ;;
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'" ;;
        esac
        shift
    done
    [[ "$SHARDS" =~ ^[1-9][0-9]*$ ]] || print_usage_and_exit 1 "Shards must be a positive number"
    if [ "${#SELECTION[@]}" -eq 0 ]; then
        SELECTION=(--workspace)
    fi
    if [ "${#FILTERS[@]}" -gt 0 ]; then
        SELECTION+=("${FILTERS[@]}")
    fi
}

# Stop the disposable Postgres container if it was started.
# Docker removes it automatically.
stop_postgres() {
    if [ -n "${CONTAINER_ID:-}" ]; then
        docker stop "$CONTAINER_ID" > /dev/null || true
    fi
}

# Write the Rust changes since IN_DIFF to a patch file and select only the mutants inside it.
select_changed_code() {
    local patch="$OUTPUT/in-diff.patch"
    git rev-parse --verify --quiet "$IN_DIFF^{commit}" > /dev/null ||
        print_error_and_exit "Unknown Git revision '$IN_DIFF'."
    mkdir -p "$OUTPUT"
    git diff "$IN_DIFF" -- '*.rs' > "$patch"
    if [ ! -s "$patch" ]; then
        print_green "No Rust code changed since $IN_DIFF, so there is nothing to mutate."
        exit 0
    fi
    SELECTION+=(--in-diff "$patch")
}

# Start the disposable Postgres container and create one database per shard from backend/schema.sql.
# Sets CONTAINER_ID, DATABASE_PASSWORD, and DATABASE_ADDRESS.
prepare_databases() {
    local shard
    DATABASE_PASSWORD=$(random_password)
    print_magenta "Starting temporary Postgres with $SHARDS databases..."
    CONTAINER_ID=$(start_disposable_postgres "$DATABASE_PASSWORD")
    wait_for_postgres "$CONTAINER_ID"
    for ((shard = 1; shard <= SHARDS; shard++)); do
        docker exec "$CONTAINER_ID" psql -X -q -v ON_ERROR_STOP=1 -U fieldlog -d fieldlog \
            -c "CREATE DATABASE fieldlog_shard_$shard"
        docker exec -i "$CONTAINER_ID" psql -X -q -v ON_ERROR_STOP=1 -U fieldlog -d "fieldlog_shard_$shard" -f - \
            < backend/schema.sql
    done
    DATABASE_ADDRESS=$(docker port "$CONTAINER_ID" 5432/tcp | tr -d '\r')
}

# Test one shard's mutants against its own database, writing the report to OUTPUT/shard-N.
# cargo-mutants exits with 2 for missed mutants and 3 for timeouts, which are results, not failures to run.
run_shard() {
    local shard="$1" status=0
    local url="postgres://fieldlog:$DATABASE_PASSWORD@$DATABASE_ADDRESS/fieldlog_shard_$shard"
    # cargo-mutants numbers shards from zero.
    # Round-robin sharding spreads the slow database-backed mutants evenly.
    DATABASE_URL="$url" cargo mutants "${SELECTION[@]}" --shard "$((shard - 1))/$SHARDS" --sharding round-robin \
        --jobs 1 --colors never --output "$OUTPUT/shard-$shard" \
        --cargo-test-arg=--run-ignored --cargo-test-arg=all \
        --cargo-test-arg=-E --cargo-test-arg="not test(=$TLS_ONLY_TEST)" \
        > "$OUTPUT/shard-$shard.log" 2>&1 || status=$?
    case "$status" in
        0 | 2 | 3) return 0 ;;
        *) return "$status" ;;
    esac
}

# Run every shard at the same time and exit if any of them could not run.
run_shards() {
    local pids=() failed=() shard
    mkdir -p "$OUTPUT"
    print_magenta "Testing mutants in $SHARDS shards. Progress: $OUTPUT/shard-N.log"
    for ((shard = 1; shard <= SHARDS; shard++)); do
        run_shard "$shard" &
        pids+=("$!")
    done
    for ((shard = 1; shard <= SHARDS; shard++)); do
        if ! wait "${pids[$((shard - 1))]}"; then
            failed+=("$shard")
        fi
    done
    if [ "${#failed[@]}" -gt 0 ]; then
        for shard in "${failed[@]}"; do
            print_color 31 "Shard $shard could not run. Last lines of $OUTPUT/shard-$shard.log:" >&2
            tail -n 20 "$OUTPUT/shard-$shard.log" >&2 || true
        done
        print_error_and_exit "${#failed[@]} of $SHARDS mutation shards could not run."
    fi
}

# Count the lines of one outcome list across all shards.
count_outcomes() {
    local name="$1"
    cat "$OUTPUT"/shard-*/mutants.out/"$name".txt 2> /dev/null | wc -l | tr -d '[:space:]'
}

# Merge the shards' missed and timed-out mutants into OUTPUT and print the totals as JSON.
summarize() {
    local caught missed timeout unviable summary
    cat "$OUTPUT"/shard-*/mutants.out/missed.txt 2> /dev/null | sort > "$OUTPUT/missed.txt"
    cat "$OUTPUT"/shard-*/mutants.out/timeout.txt 2> /dev/null | sort > "$OUTPUT/timeout.txt"
    caught=$(count_outcomes caught)
    missed=$(count_outcomes missed)
    timeout=$(count_outcomes timeout)
    unviable=$(count_outcomes unviable)
    summary=$(jq -n --argjson caught "$caught" --argjson missed "$missed" \
        --argjson timeout "$timeout" --argjson unviable "$unviable" \
        '{caught: $caught, missed: $missed, timeout: $timeout, unviable: $unviable}
         | .score_percent = (if (.caught + .missed + .timeout) == 0 then null
                             else (.caught * 1000 / (.caught + .missed + .timeout) | round / 10) end)')
    jq . <<< "$summary"
    print_green "Missed mutants: $OUTPUT/missed.txt"
}

parse_args "$@"

cd "$REPO_ROOT"
check_command cargo-mutants "cargo-mutants not found. Install it with: cargo install cargo-mutants --locked"
if [ "$LIST_ONLY" = true ]; then
    if [ -n "$IN_DIFF" ]; then
        select_changed_code
    fi
    cargo mutants "${SELECTION[@]}" --list
    exit 0
fi
check_command cargo-nextest "cargo-nextest not found. Install it with: cargo install cargo-nextest --locked"
check_command jq
if [ "$DRY_RUN" = true ]; then
    run_command docker run --detach --rm postgres:18-alpine
    run_command cargo mutants "${SELECTION[@]}" ${IN_DIFF:+--in-diff "$OUTPUT/in-diff.patch"} \
        --shard "0/$SHARDS" --sharding round-robin --jobs 1 --output "$OUTPUT/shard-1" \
        --cargo-test-arg=--run-ignored --cargo-test-arg=all \
        --cargo-test-arg=-E --cargo-test-arg="not test(=$TLS_ONLY_TEST)"
    exit 0
fi
docker info > /dev/null 2>&1 || print_error_and_exit "Start Docker before running this command."
if [ -n "$IN_DIFF" ]; then
    select_changed_code
fi

trap stop_postgres EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
prepare_databases
run_shards
summarize
