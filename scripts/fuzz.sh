#!/usr/bin/env bash
# Fuzz the libFuzzer targets in fuzz/ for a bounded time each and report every target that crashed.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Lint and build the fuzz targets in fuzz/, then fuzz each one for a bounded time.
New inputs collect in fuzz/corpus/<target> and crashing inputs in fuzz/artifacts/<target>.
Needs cargo-fuzz and a nightly Rust toolchain.

OPTIONS:
    -t | --target NAME    Fuzz only this target. Repeat the option for several targets.
    -s | --seconds N      Fuzz each target for N seconds (default: 60).
    -j | --jobs N         Fuzz N targets at the same time (default: 4).
    -l | --list           List the targets and exit.
    -d | --dryrun         Print the commands without running them.
    -h | --help           Display these instructions.
    -v | --verbose        Display commands being executed."

# Longest time one input may take before libFuzzer reports it as a hang, in seconds.
INPUT_TIMEOUT_SECONDS=20
# Memory one target may use before libFuzzer reports it, in megabytes.
# Photo validation alone may hold 80 MiB of decoded coefficients.
MEMORY_LIMIT_MB=4096
LOG_DIR="$REPO_ROOT/target/fuzz-logs"

# Read the options into TARGETS, SECONDS_PER_TARGET, JOBS, LIST_ONLY, and DRY_RUN.
parse_args() {
    TARGETS=()
    SECONDS_PER_TARGET=60
    JOBS=4
    LIST_ONLY=false
    DRY_RUN=false
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -t | --target)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a target name"
                TARGETS+=("$2")
                shift
                ;;
            -s | --seconds)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a number of seconds"
                SECONDS_PER_TARGET="$2"
                shift
                ;;
            -j | --jobs)
                [ "$#" -ge 2 ] || print_usage_and_exit 1 "Option '$1' needs a number of jobs"
                JOBS="$2"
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
    [[ "$SECONDS_PER_TARGET" =~ ^[1-9][0-9]*$ ]] || print_usage_and_exit 1 "Seconds must be a positive number"
    [[ "$JOBS" =~ ^[1-9][0-9]*$ ]] || print_usage_and_exit 1 "Jobs must be a positive number"
}

# Print the name of every fuzz target, one per line, from the files in fuzz/fuzz_targets.
list_targets() {
    local file
    for file in "$REPO_ROOT"/fuzz/fuzz_targets/*.rs; do
        basename "$file" .rs
    done
}

# Print the checked-in input directories that seed a target, one per line.
# Targets that read media reuse the test fixtures of the crate they exercise.
seed_dirs() {
    local target="$1"
    if [ -d "$REPO_ROOT/fuzz/seeds/$target" ]; then
        printf '%s\n' "fuzz/seeds/$target"
    fi
    case "$target" in
        m4a_inspect) printf '%s\n' "crates/api-types/tests/fixtures/audio" ;;
        backend_jpeg_strip | backend_jpeg_validate) printf '%s\n' "backend/tests/fixtures/photos" ;;
        *) ;;
    esac
}

# Fuzz one target for the configured time, writing libFuzzer's output to the target's log.
fuzz_target() {
    local target="$1" seed
    local corpora=("fuzz/corpus/$target")
    while IFS= read -r seed; do
        corpora+=("$seed")
    done < <(seed_dirs "$target")
    if [ "$DRY_RUN" != true ]; then
        mkdir -p "fuzz/corpus/$target"
    fi
    run_command cargo +nightly fuzz run "$target" "${corpora[@]}" -- \
        "-max_total_time=$SECONDS_PER_TARGET" "-timeout=$INPUT_TIMEOUT_SECONDS" "-rss_limit_mb=$MEMORY_LIMIT_MB" \
        > "$LOG_DIR/$target.log" 2>&1
}

# Fuzz the selected targets in batches of JOBS and print the ones that failed.
# Every target runs for the same time, so a batch finishes together.
fuzz_targets() {
    local failed=() pids=() batch=() index position target
    mkdir -p "$LOG_DIR"
    index=0
    while [ "$index" -lt "${#TARGETS[@]}" ]; do
        batch=("${TARGETS[@]:$index:$JOBS}")
        pids=()
        print_magenta "Fuzzing ${batch[*]} for ${SECONDS_PER_TARGET}s..."
        for target in "${batch[@]}"; do
            fuzz_target "$target" &
            pids+=("$!")
        done
        for position in "${!pids[@]}"; do
            if ! wait "${pids[$position]}"; then
                failed+=("${batch[$position]}")
            fi
        done
        index=$((index + JOBS))
    done
    if [ "${#failed[@]}" -gt 0 ]; then
        for target in "${failed[@]}"; do
            print_color 31 "FAILED: $target (log: target/fuzz-logs/$target.log, inputs: fuzz/artifacts/$target)" >&2
        done
        print_error_and_exit "${#failed[@]} of ${#TARGETS[@]} fuzz targets failed."
    fi
    print_green "All ${#TARGETS[@]} fuzz targets ran for ${SECONDS_PER_TARGET}s without a failure."
}

parse_args "$@"

cd "$REPO_ROOT"
if [ "${#TARGETS[@]}" -eq 0 ]; then
    while IFS= read -r target; do
        TARGETS+=("$target")
    done < <(list_targets)
fi
if [ "$LIST_ONLY" = true ]; then
    printf '%s\n' "${TARGETS[@]}"
    exit 0
fi
for target in "${TARGETS[@]}"; do
    [ -f "fuzz/fuzz_targets/$target.rs" ] || print_error_and_exit "Unknown fuzz target '$target'. Run $0 --list."
done

check_command cargo-fuzz "cargo-fuzz not found. Install it with: cargo install cargo-fuzz --locked"
if ! grep -q '^nightly' < <(rustup toolchain list); then
    print_error_and_exit "A nightly Rust toolchain is required. Install it with: rustup toolchain install nightly"
fi

run_command cargo fmt --manifest-path fuzz/Cargo.toml --check
run_command cargo clippy --manifest-path fuzz/Cargo.toml --locked -- -Dwarnings
# Build every target once, so the parallel runs below only start the binaries.
run_command cargo +nightly fuzz build
fuzz_targets
