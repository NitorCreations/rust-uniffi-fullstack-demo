#!/usr/bin/env bash
# Verify that test.sh uses an installed runner only when it was built from the current sources.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Test how test.sh chooses between the installed fieldlog-xtask and cargo xtask,
using a temporary checkout and stand-ins for both commands.

OPTIONS:
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Accept help before creating the temporary directory.
parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 1 "Unknown argument '$1'." ;;
        esac
        shift
    done
}

# Remove only this test's temporary files.
cleanup() {
    rm -rf "$TEST_DIR"
}

# Copy the runner sources to a temporary checkout and put a stand-in for cargo first on PATH.
setup_checkout() {
    TEST_DIR=$(mktemp -d)
    trap cleanup EXIT
    CHECKOUT="$TEST_DIR/checkout"
    BIN_DIR="$TEST_DIR/bin"
    mkdir -p "$CHECKOUT/crates/xtask" "$BIN_DIR"
    cp "$REPO_ROOT"/{test.sh,common.sh,build.rs,Cargo.lock} "$CHECKOUT/"
    cp -R "$REPO_ROOT"/crates/xtask/{Cargo.toml,build.rs,README.md,src} "$CHECKOUT/crates/xtask/"
    write_command cargo "printf 'cargo %s\n' \"\$*\""
}

# Write an executable Bash script with the given name and body to the directory that is first on PATH.
write_command() {
    printf '#!/usr/bin/env bash\n%s\n' "$2" > "$BIN_DIR/$1"
    chmod +x "$BIN_DIR/$1"
}

# Install a stand-in runner that reports the given digest, or that fails for an empty one like an old binary.
install_runner() {
    write_command fieldlog-xtask "
if [ \"\$1\" = source-digest ]; then
    [ -n '$1' ] || exit 2
    echo '$1'
else
    printf 'installed %s\n' \"\$*\"
fi"
}

# Run test.sh in the temporary checkout and compare what it ran and whether it suggested an update.
expect_runner() {
    local expected="$1" notice="$2" case_name="$3" output
    output=$(PATH="$BIN_DIR:$SYSTEM_PATH" "$CHECKOUT/test.sh" --dryrun some-task 2> "$TEST_DIR/stderr")
    [ "$output" = "$expected --dryrun some-task" ] ||
        print_error_and_exit "$case_name: expected '$expected', got '$output'."
    if [ "$notice" = true ]; then
        grep -q 'cargo install --locked --path crates/xtask' "$TEST_DIR/stderr" ||
            print_error_and_exit "$case_name: no update command in the output."
    elif [ -s "$TEST_DIR/stderr" ]; then
        print_error_and_exit "$case_name: unexpected output: $(cat "$TEST_DIR/stderr")"
    fi
}

# Verify the choice for missing, old, stale, and current installed runners.
test_runner_choice() {
    expect_runner "cargo xtask" false "no installed runner"
    install_runner ""
    expect_runner "cargo xtask" true "runner without source-digest"
    install_runner "$(printf '%064d' 0)"
    expect_runner "cargo xtask" true "runner from other sources"
    install_runner "$(xtask_source_digest "$CHECKOUT")"
    expect_runner "installed" false "current runner"
}

# Verify which edits make the current runner stale.
test_source_edits() {
    local file
    install_runner "$(xtask_source_digest "$CHECKOUT")"
    printf '\nMore.\n' >> "$CHECKOUT/crates/xtask/README.md"
    touch "$CHECKOUT/crates/xtask/src/.DS_Store"
    expect_runner "installed" false "unrelated edits"
    for file in Cargo.lock build.rs crates/xtask/{Cargo.toml,build.rs,src/main.rs,src/added.rs}; do
        install_runner "$(xtask_source_digest "$CHECKOUT")"
        printf '\n' >> "$CHECKOUT/$file"
        expect_runner "cargo xtask" true "edited $file"
    done
}

# Verify that a real build embeds the digest that test.sh computes for the same checkout.
test_embedded_digest() {
    local embedded computed
    embedded=$(cd "$REPO_ROOT" && cargo run --quiet --package xtask -- source-digest | tr -d '\r')
    computed=$(xtask_source_digest "$REPO_ROOT")
    [[ "$computed" =~ ^[0-9a-f]{64}$ ]] || print_error_and_exit "Invalid digest '$computed'."
    [ "$embedded" = "$computed" ] ||
        print_error_and_exit "The build embedded digest '$embedded', but test.sh computes '$computed'."
}

parse_args "$@"
setup_checkout
# The stand-ins need only system tools, and a runner installed on this machine must not be found.
SYSTEM_PATH=/usr/bin:/bin
test_runner_choice
test_source_edits
test_embedded_digest
print_green "Test runner selection tests passed."
