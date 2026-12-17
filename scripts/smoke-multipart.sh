#!/usr/bin/env bash
# Smoke-test creating, retrying, editing, and deleting a multipart note against a development backend.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=../common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../common.sh"

USAGE="Usage: $0 [OPTIONS]

Create, retry, edit, and delete a temporary note using the multipart API.
Use only with a trusted development backend.

OPTIONS:
    -h | --help          Display these instructions.
    -u | --base-url URL  Backend URL (default: http://127.0.0.1:8080).
    -v | --verbose       Display commands being executed."

# Read the optional backend URL, stripping a trailing slash before joining paths.
parse_args() {
    BASE_URL=http://127.0.0.1:8080
    while [ $# -gt 0 ]; do
        case "$1" in
            -h | --help)
                print_usage_and_exit 0
                ;;
            -u | --base-url)
                [ $# -gt 1 ] && [ -n "$2" ] || print_usage_and_exit 1 "Missing backend URL"
                BASE_URL=${2%/}
                shift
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

# Remove the acknowledged temporary note and downloaded attachment.
cleanup_smoke() {
    local status
    if [ -n "$ENTRY_URL" ]; then
        status=$(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' -X DELETE "$ENTRY_URL") || status=000
        case "$status" in
            204 | 404) ;;
            *) printf 'Could not clean up temporary note at %s (HTTP %s)\n' "$ENTRY_URL" "$status" >&2 ;;
        esac
    fi
    rm -f -- "$DOWNLOADED_PHOTO"
}

# Create a UUIDv7 operation key with the current Unix time and random suffix.
smoke_request_id() {
    local hex stamp
    printf -v stamp '%012x' "$(($(date +%s) * 1000))"
    hex=$(od -An -N16 -tx1 /dev/urandom | tr -d '[:space:]') || return 1
    [ "${#hex}" -eq 32 ] || return 1
    printf '%s-%s-7%s-8%s-%s\n' "${stamp:0:8}" "${stamp:8:4}" "${hex:13:3}" "${hex:17:3}" "${hex:20:12}"
}

# Upload both part orders, replay a create, and verify byte-for-byte keep, replace, and remove.
run_smoke() {
    check_command curl
    check_command jq
    check_command cmp
    cd "$REPO_ROOT"

    local red=backend/tests/fixtures/photos/red.jpg blue=backend/tests/fixtures/photos/blue-progressive.jpg
    local entry retry metadata id status photo_id replaced_id
    id=$(smoke_request_id) || print_error_and_exit 'Could not generate a temporary entry ID'
    metadata=$(jq -cn --arg id "$id" '{title: "Multipart smoke test", request_id: $id}')
    ENTRY_URL=''
    DOWNLOADED_PHOTO=$(mktemp)
    trap cleanup_smoke EXIT

    entry=$(curl -fsS --max-time 150 "$BASE_URL/entries" \
        -F "photo=@$red;type=image/jpeg" \
        -F "metadata=$metadata;type=application/json")
    ENTRY_URL="$BASE_URL/entries/$(jq -er '.id' <<< "$entry")"
    jq -e --arg id "$id" '.id != $id and .title == "Multipart smoke test" and (.photos | length) == 1' \
        <<< "$entry" > /dev/null
    retry=$(curl -fsS --max-time 150 "$BASE_URL/entries" \
        -F "metadata=$metadata;type=application/json" \
        -F "photo=@$red;type=image/jpeg")
    jq -e --argjson first "$entry" '. == $first' <<< "$retry" > /dev/null

    photo_id=$(jq -er '.photos[0].id' <<< "$entry")
    curl -fsS --max-time 10 -o "$DOWNLOADED_PHOTO" "$ENTRY_URL/photos/$photo_id"
    cmp "$red" "$DOWNLOADED_PHOTO"

    # An edit that names no photos to keep leaves the saved ones in place.
    entry=$(curl -fsS --max-time 10 -X PUT "$ENTRY_URL" -H 'If-Match: *' \
        -F 'metadata={"title":"Kept smoke photo"};type=application/json')
    jq -e --arg photo "$photo_id" '.title == "Kept smoke photo" and [.photos[].id] == [$photo]' \
        <<< "$entry" > /dev/null
    curl -fsS --max-time 10 -o "$DOWNLOADED_PHOTO" "$ENTRY_URL/photos/$photo_id"
    cmp "$red" "$DOWNLOADED_PHOTO"

    # Keeping none of the saved photos and adding one replaces the photo.
    entry=$(curl -fsS --max-time 150 -X PUT "$ENTRY_URL" -H 'If-Match: *' \
        -F 'metadata={"title":"Replaced smoke photo","keep_photo_ids":[]};type=application/json' \
        -F "photo=@$blue;type=image/jpeg")
    jq -e --arg photo "$photo_id" \
        '.title == "Replaced smoke photo" and (.photos | length) == 1 and .photos[0].id != $photo' \
        <<< "$entry" > /dev/null
    replaced_id=$(jq -er '.photos[0].id' <<< "$entry")
    curl -fsS --max-time 10 -o "$DOWNLOADED_PHOTO" "$ENTRY_URL/photos/$replaced_id"
    cmp "$blue" "$DOWNLOADED_PHOTO"
    status=$(curl -sS --max-time 10 -o /dev/null -w '%{http_code}' "$ENTRY_URL/photos/$photo_id")
    [ "$status" = 404 ] || print_error_and_exit "Expected 404 for the replaced photo, got $status"

    entry=$(curl -fsS --max-time 10 -X PUT "$ENTRY_URL" -H 'If-Match: *' \
        -F 'metadata={"title":"Removed smoke photo","keep_photo_ids":[]};type=application/json')
    jq -e '.title == "Removed smoke photo" and (.photos | length) == 0' <<< "$entry" > /dev/null
    status=$(curl -sS --max-time 10 -o /dev/null -w '%{http_code}' "$ENTRY_URL/photos/$replaced_id")
    [ "$status" = 404 ] || print_error_and_exit "Expected 404 after photo removal, got $status"

    curl -fsS --max-time 10 -X DELETE "$ENTRY_URL"
    ENTRY_URL=''
    print_green "Multipart smoke test passed."
}

parse_args "$@"
run_smoke
