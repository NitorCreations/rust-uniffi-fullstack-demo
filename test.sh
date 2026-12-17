#!/usr/bin/env bash
# Run Fieldlog workspace tests and optional static, mobile, and E2E checks in parallel via cargo xtask.
# The task graph lives in xtask.toml, and task IDs given as arguments run only those tasks and their prerequisites.
set -euo pipefail

# shellcheck source-path=SCRIPTDIR
# shellcheck source=./common.sh
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

# Succeed when the installed runner was built from this checkout's runner sources.
installed_runner_is_current() {
    local installed
    # Binaries without the subcommand fail here, which also means they are stale.
    installed=$(fieldlog-xtask source-digest 2> /dev/null | tr -d '\r') || return 1
    [ "$installed" = "$(xtask_source_digest "$REPO_ROOT")" ]
}

cd "$REPO_ROOT"
# Prefer an up-to-date installed binary (see build.sh) to avoid the `cargo run` overhead.
if command -v fieldlog-xtask > /dev/null; then
    if installed_runner_is_current; then
        exec fieldlog-xtask "$@"
    fi
    print_magenta "The installed fieldlog-xtask is stale, using cargo xtask. Update it with: cargo install --locked --path crates/xtask" >&2
fi
exec cargo xtask "$@"
