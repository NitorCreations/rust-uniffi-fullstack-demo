# fuzz

libFuzzer targets for Fieldlog's parsers, validators, and merge logic,
run with [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz).
Each target checks a property of its function, not only that it returns without panicking.

This crate is a workspace of its own, outside the main Cargo workspace,
because the targets need a nightly toolchain and `fuzz_target!` expands to `#[no_mangle]`,
which the main workspace's `unsafe_code` lint denies.
Functions that are private to `backend`, `fieldlog-core`, or `fieldlog-web` are reached
through each crate's `fuzzing` feature, which adds a `fuzzing` module of thin wrappers.

## Running

```shell
cargo install cargo-fuzz --locked
rustup toolchain install nightly

# Lint and build the targets, then fuzz each one for 60 seconds
./scripts/fuzz.sh

# Fuzz two targets for ten minutes each
./scripts/fuzz.sh --seconds 600 --target m4a_inspect --target backend_upload

# List the targets
./scripts/fuzz.sh --list
```

`./test.sh --fuzz` runs the same script as part of the local test runner.

New inputs collect in `fuzz/corpus/<target>/` and crashing inputs in `fuzz/artifacts/<target>/`.
Both directories are ignored by Git.
Checked-in starting inputs live in `fuzz/seeds/<target>/`,
and the media targets also read the test fixtures of the crate they exercise.

## Targets

| Target | Crate | Property |
| --- | --- | --- |
| `m4a_inspect` | `api-types` | An accepted audio clip respects the size and duration limits. |
| `title_order` | `api-types` | The natural title order is a total order, equal only for identical titles. |
| `export_escaping` | `api-types` | CSV keeps one record per note, GeoJSON stays valid JSON, GPX holds only XML 1.0 characters. |
| `tag_normalize` | `api-types` | Tag normalization is idempotent and respects the per-entry limits. |
| `entry_json` | `api-types` | Normalized entry metadata is stable and survives a JSON round trip. |
| `accept_language` | `web-common` | A language the site does not offer never changes the negotiated one. |
| `cookie_lookup` | `web-common` | A returned cookie value is non-empty and comes from a header. |
| `media_range` | `web-common` | A partial response carries exactly the bytes its `Content-Range` names. |
| `backend_jpeg_strip` | `backend` | Stripped photo output passes the marker check, and stripping it again changes nothing. |
| `backend_jpeg_validate` | `backend` | Full photo validation, including the decoder, never panics. |
| `backend_tokens` | `backend` | Change tokens, page cursors, object keys, and `If-Match` revisions are accepted only in canonical form. |
| `backend_config` | `backend` | Any environment yields a configuration or an error. |
| `backend_upload` | `backend` | A received multipart upload stays within the part limits. |
| `core_callback` | `core` | An accepted sign-in callback is the registered redirect, without a fragment. |
| `core_urls_and_tokens` | `core` | An accepted backend URL is a stable HTTP(S) directory URL without credentials. |
| `core_merge` | `core` | Merging cached, saved, and removed notes keeps each note once and drops the removed ones. |
| `core_stored_json` | `core` | The journal, entry cache, and change listing survive a JSON round trip. |
| `web_form_text` | `web` | Tag text yields no blank tags, and a return path cannot leave the site. |
| `web_time_zone` | `web` | Any cookie header resolves to a time zone. |
| `web_account_links` | `web` | Marker-free pages pass through unchanged, and no account link appears without sign-in. |

## After a crash

Reproduce it with `cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>`
and shrink the input with `cargo +nightly fuzz tmin <target> fuzz/artifacts/<target>/<file>`.
Turn the shrunk input into a unit test beside the code it breaks, fix the code,
and add the input to `fuzz/seeds/<target>/` so later runs start from it.

## Adding a target

Add `fuzz_targets/<name>.rs` and a matching `[[bin]]` entry in `Cargo.toml`.
For a private function, add a wrapper to the owning crate's `fuzzing` module instead of making the function public.
