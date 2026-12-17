#!/usr/bin/env bash
# Verify local environment creation and non-destructive completion without Docker.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Test local environment setup using temporary files.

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

# Run setup against an isolated environment file.
setup_env() {
    FIELDLOG_COMPOSE_ENV_FILE="$1" bash "$REPO_ROOT/scripts/setup-local-env.sh"
}

# Verify the field list contains only new names and the output does not disclose passwords.
check_reported_fields() {
    local file="$1" output="$2" previous="${3:-$TEST_DIR/no-previous-fields}" value
    awk -F= '/^[A-Z_][A-Z_0-9]*=/ {print $1}' "$file" | sort > "$TEST_DIR/current-fields"
    comm -13 "$previous" "$TEST_DIR/current-fields" > "$TEST_DIR/expected-fields"
    awk '/^Fields written:$/ {report=1; next} /^Existing database passwords/ {report=0} report {sub(/^  /, ""); print}' \
        "$output" | sort > "$TEST_DIR/reported-fields"
    diff -u "$TEST_DIR/expected-fields" "$TEST_DIR/reported-fields"
    value=$(read_env_value "$file" FIELDLOG_POSTGRES_PASSWORD)
    if [ -n "$value" ] && grep -Fq -- "$value" "$output"; then
        print_error_and_exit "Output exposed the value of FIELDLOG_POSTGRES_PASSWORD."
    fi
}

# Verify new settings, private permissions, and idempotence.
test_new_env() {
    local file postgres_password permissions
    file="$TEST_DIR/new.env"
    setup_env "$file" > "$TEST_DIR/output"
    check_reported_fields "$file" "$TEST_DIR/output"
    postgres_password=$(read_env_value "$file" FIELDLOG_POSTGRES_PASSWORD)
    [[ "$postgres_password" =~ ^[0-9a-f]{64}$ ]]
    if [ "$BASH_PLATFORM" = mac ]; then
        permissions=$(stat -f %Lp "$file")
    else
        permissions=$(stat -c %a "$file")
    fi
    if [ "$BASH_PLATFORM" != windows ]; then
        [ "$permissions" = 600 ]
    fi
    cp "$file" "$TEST_DIR/first.env"
    setup_env "$file" > "$TEST_DIR/output"
    cmp -s "$file" "$TEST_DIR/first.env"
    if grep -q '^Fields written:' "$TEST_DIR/output"; then
        print_error_and_exit "An unchanged environment reported fields as written."
    fi
}

# Verify existing settings are preserved when the file already has a password and custom keys.
test_existing_env() {
    local file
    file="$TEST_DIR/existing.env"
    printf 'FIELDLOG_POSTGRES_PASSWORD=preserved-test-password\nFIELDLOG_API_PORT=8081\n' > "$file"
    awk -F= '{print $1}' "$file" | sort > "$TEST_DIR/previous-fields"
    setup_env "$file" > "$TEST_DIR/output"
    check_reported_fields "$file" "$TEST_DIR/output" "$TEST_DIR/previous-fields"
    [ "$(read_env_value "$file" FIELDLOG_POSTGRES_PASSWORD)" = preserved-test-password ]
    [ "$(read_env_value "$file" FIELDLOG_API_PORT)" = 8081 ]
}

# Verify invalid existing settings fail without modifying the file.
test_invalid_env() {
    local file
    file="$TEST_DIR/empty.env"
    printf 'FIELDLOG_POSTGRES_PASSWORD=\n' > "$file"
    cp "$file" "$TEST_DIR/before.env"
    if setup_env "$file" 2> "$TEST_DIR/error"; then
        print_error_and_exit "An empty existing password was accepted."
    fi
    grep -q FIELDLOG_POSTGRES_PASSWORD "$TEST_DIR/error"
    cmp -s "$file" "$TEST_DIR/before.env"
    if FIELDLOG_COMPOSE_ENV_FILE="$file" bash "$REPO_ROOT/scripts/setup-local-env.sh" --verbose > /dev/null 2>&1; then
        print_error_and_exit "An empty existing password was accepted with --verbose."
    fi
    cmp -s "$file" "$TEST_DIR/before.env"
}

# Verify forced initialization replaces all previous settings.
test_force_env() {
    local file
    file="$TEST_DIR/force.env"
    printf 'FIELDLOG_POSTGRES_PASSWORD=old\nCUSTOM_VALUE=discard\n' > "$file"
    FIELDLOG_COMPOSE_ENV_FILE="$file" bash "$REPO_ROOT/scripts/setup-local-env.sh" --force > "$TEST_DIR/output"
    check_reported_fields "$file" "$TEST_DIR/output"
    [[ "$(read_env_value "$file" FIELDLOG_POSTGRES_PASSWORD)" =~ ^[0-9a-f]{64}$ ]]
    if grep -q '^CUSTOM_VALUE=' "$file"; then
        print_error_and_exit "Force did not replace the entire file."
    fi
}

# Verify dry-run initialization does not create an environment file.
test_backend_init() {
    local file
    file="$TEST_DIR/dryrun.env"
    FIELDLOG_COMPOSE_ENV_FILE="$file" bash "$REPO_ROOT/run-backend.sh" --init --dryrun > "$TEST_DIR/output"
    grep -q 'setup-local-env.sh' "$TEST_DIR/output"
    [ ! -e "$file" ]
}

# Verify a dry-run stop prints only the command that stops the stack, including services from optional Compose files.
test_backend_down() {
    bash "$REPO_ROOT/run-backend.sh" --down --dryrun > "$TEST_DIR/output"
    grep -q 'compose.sh down --remove-orphans$' "$TEST_DIR/output"
    if grep -q 'compose.sh up' "$TEST_DIR/output"; then
        print_error_and_exit "A dry-run stop also printed the start command."
    fi
}

# Verify a dry-run cleanup prints every command that deletes data, using a stand-in for docker.
test_backend_clean() {
    local volume
    mkdir "$TEST_DIR/bin"
    cat > "$TEST_DIR/bin/docker" << 'EOF'
#!/usr/bin/env bash
case "$*" in
    "compose "*" config --format json") echo '{"name": "fieldlog-test"}' ;;
    "volume ls "*) printf '%s\n' fieldlog-test_db-data fieldlog-test_db-data-0123abcd other_db-data-0123abcd ;;
    *) echo "unexpected: docker $*" >&2 && exit 1 ;;
esac
EOF
    chmod +x "$TEST_DIR/bin/docker"
    PATH="$TEST_DIR/bin:$PATH" bash "$REPO_ROOT/run-backend.sh" --clean --dryrun > "$TEST_DIR/output"
    grep -q 'compose.sh down --remove-orphans --volumes$' "$TEST_DIR/output"
    for volume in fieldlog-test_db-data fieldlog-test_db-data-0123abcd; do
        grep -q "docker volume rm -f $volume\$" "$TEST_DIR/output" ||
            print_error_and_exit "A dry-run cleanup did not print the removal of $volume."
    done
    if grep -q other_db-data "$TEST_DIR/output"; then
        print_error_and_exit "A dry-run cleanup included another project's volume."
    fi
}

# Run setup with --verbose and any further options, and verify that its trace never shows the password.
check_verbose_output() {
    local file="$1" value
    shift
    if [ -f "$file" ]; then
        # A replaced password must stay hidden too.
        value=$(read_env_value "$file" FIELDLOG_POSTGRES_PASSWORD)
    else
        value=""
    fi
    FIELDLOG_COMPOSE_ENV_FILE="$file" bash "$REPO_ROOT/scripts/setup-local-env.sh" --verbose "$@" \
        > "$TEST_DIR/output" 2>&1
    for value in "$value" "$(read_env_value "$file" FIELDLOG_POSTGRES_PASSWORD)"; do
        if [ -n "$value" ] && grep -Fq -- "$value" "$TEST_DIR/output"; then
            print_error_and_exit "Verbose output exposed the Postgres password (options: --verbose $*)."
        fi
    done
    # Tracing must come back after the password is handled.
    grep -q '^+* report_local_env' "$TEST_DIR/output" ||
        print_error_and_exit "Verbose output stopped tracing commands (options: --verbose $*)."
}

# Verify --verbose hides generated, existing, and replaced passwords.
test_verbose_output() {
    local file="$TEST_DIR/verbose.env"
    check_verbose_output "$file"
    check_verbose_output "$file"
    check_verbose_output "$file" --force
}

# Create a disposable directory for the setup checks.
setup_test_directory() {
    TEST_DIR=$(mktemp -d)
    trap cleanup EXIT
    : > "$TEST_DIR/no-previous-fields"
}

parse_args "$@"
setup_test_directory
test_new_env
test_existing_env
test_invalid_env
test_force_env
test_backend_init
test_backend_down
test_backend_clean
test_verbose_output
print_green "Local environment setup tests passed."
