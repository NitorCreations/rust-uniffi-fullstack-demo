#!/usr/bin/env bash
# Verify TLS SQLx transport and least-privilege database role grants against a disposable Postgres container.
set -euo pipefail
# shellcheck source-path=SCRIPTDIR
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"
USAGE="Usage: $0 [OPTIONS]

Test verified SQLx TLS transport and least-privilege database grants in a disposable Postgres 18 container.

OPTIONS:
    -h | --help       Display these instructions.
    -v | --verbose    Display commands being executed."

# Accept only help or verbose tracing so no caller can supply a live database or container.
parse_args() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -h | --help) print_usage_and_exit 0 ;;
            -v | --verbose)
                set -x
                ;;
            *) print_usage_and_exit 2 'Unexpected arguments' ;;
        esac
        shift
    done
}

# Dispose only of the newly assigned container ID and private test directory.
cleanup() {
    if [ -n "$db" ]; then docker rm -fv "$db" > /dev/null; fi
    rm -rf "$work"
}

# Run one SQL assertion inside the isolated cluster with a specified login and database.
query() {
    docker exec "$db" psql -Xqw -v ON_ERROR_STOP=1 -U "$1" -d "$2" -c "$3"
}

# Check the particular PostgreSQL error, not just a connection or command failure.
denied() {
    local result
    if result=$(query "$1" "$2" "$3" 2>&1); then print_error_and_exit 'Unexpected database privilege'; fi
    [[ "$result" == *"$4"* ]] || print_error_and_exit "Unexpected denial: $result"
}

# Generate separate trusted and untrusted CAs and a localhost database certificate.
generate_certificates() {
    for ca in good wrong; do
        MSYS2_ARG_CONV_EXCL='*' openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=Fieldlog $ca CA" -keyout "$work/$ca.key" -out "$work/$ca.pem" 2> /dev/null
    done
    MSYS2_ARG_CONV_EXCL='*' openssl req -newkey rsa:2048 -nodes -subj /CN=localhost -keyout "$work/db.key" -out "$work/db.csr" 2> /dev/null
    printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n' > "$work/ext"
    openssl x509 -req -days 1 -in "$work/db.csr" -CA "$work/good.pem" -CAkey "$work/good.key" -CAcreateserial -extfile "$work/ext" -out "$work/db.pem" 2> /dev/null
}

# Start an isolated TLS-enabled database and install the schema with separate schema and runtime roles.
start_test_database() {
    db=$(docker run -d --rm -e POSTGRES_PASSWORD -p 127.0.0.1::5432 postgres:18-alpine | tr -d '\r')
    wait_for_postgres "$db"
    MSYS2_ARG_CONV_EXCL='*' docker cp "$work/db.key" "$db:/tmp/server.key"
    MSYS2_ARG_CONV_EXCL='*' docker cp "$work/db.pem" "$db:/tmp/server.pem"
    MSYS2_ARG_CONV_EXCL='*' docker exec "$db" chown postgres:postgres /tmp/server.key /tmp/server.pem
    MSYS2_ARG_CONV_EXCL='*' docker exec "$db" chmod 600 /tmp/server.key
    for setting in "ssl_cert_file='/tmp/server.pem'" "ssl_key_file='/tmp/server.key'" 'ssl=on'; do
        query postgres postgres "ALTER SYSTEM SET $setting"
    done
    query postgres postgres 'SELECT pg_reload_conf()'

    MSYS2_ARG_CONV_EXCL='*' docker cp backend/schema.sql "$db:/tmp/schema.sql"
    docker exec -i "$db" psql -Xqw -v ON_ERROR_STOP=1 -v "runtime_password=$FIELDLOG_RUNTIME_PASSWORD" -U postgres -d postgres << 'SQL'
CREATE ROLE fieldlog_schema NOLOGIN;
CREATE ROLE fieldlog_runtime LOGIN PASSWORD :'runtime_password' NOINHERIT;
CREATE DATABASE fieldlog OWNER fieldlog_schema;
REVOKE ALL ON DATABASE fieldlog FROM PUBLIC;
GRANT CONNECT ON DATABASE fieldlog TO fieldlog_runtime;
\connect fieldlog
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO fieldlog_runtime;
SET ROLE fieldlog_schema;
\i /tmp/schema.sql
RESET ROLE;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO fieldlog_runtime;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO fieldlog_runtime;
SQL
}

# Verify role isolation, SQLx TLS verification, and account isolation against the disposable database.
check_production_database() {
    query fieldlog_runtime fieldlog 'BEGIN; INSERT INTO accounts(id) VALUES (gen_random_uuid()); SELECT id FROM accounts FOR UPDATE; ROLLBACK'
    denied fieldlog_runtime fieldlog 'CREATE TABLE forbidden(id integer)' 'permission denied for schema public'
    denied fieldlog_runtime fieldlog 'TRUNCATE entries' 'permission denied for table entries'
    denied fieldlog_runtime fieldlog 'SET ROLE fieldlog_schema' 'permission denied'
    port=$(docker port "$db" 5432/tcp | tr -d '\r')
    port=${port##*:}
    url="postgres://fieldlog_runtime:$FIELDLOG_RUNTIME_PASSWORD@localhost:$port/fieldlog?sslmode=verify-full"
    export FIELDLOG_TEST_TLS_GOOD="$url&sslrootcert=$work/good.pem" FIELDLOG_TEST_TLS_WRONG_CA="$url&sslrootcert=$work/wrong.pem"
    export FIELDLOG_TEST_TLS_WRONG_HOST="${url/@localhost:/@127.0.0.1:}&sslrootcert=$work/good.pem"
    export DATABASE_URL="$FIELDLOG_TEST_TLS_GOOD" SQLX_OFFLINE=false
    cargo test --locked -p backend --lib server::database::tests::isolated_production_tls -- --ignored --exact
    cargo test --locked -p backend --test postgres accounts_only_see_and_change_their_own_entries -- --ignored --exact
}

# Prepare private resources and credentials for the production database checks.
setup_production_database_test() {
    cd "$REPO_ROOT"
    umask 077
    work=$(mktemp -d "${TMPDIR:-/tmp}/production-db-test.XXXXXXXX")
    if [ "$BASH_PLATFORM" = windows ]; then
        work=$(cygpath -am "$work")
    fi
    db=''
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    export FIELDLOG_RUNTIME_PASSWORD POSTGRES_PASSWORD
    FIELDLOG_RUNTIME_PASSWORD=$(openssl rand -hex 24)
    POSTGRES_PASSWORD=$(openssl rand -hex 24)
}

parse_args "$@"
setup_production_database_test
generate_certificates
start_test_database
check_production_database
