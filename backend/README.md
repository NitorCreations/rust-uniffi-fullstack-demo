# Backend

Axum HTTP API and server-rendered web companion backed by Postgres 18.
It uses the same request and response types and validation rules as the mobile core
through [`api-types`](../crates/api-types/README.md), so the apps and the server agree on every limit.
During the proof of concept, [`schema.sql`](schema.sql) defines the whole database,
and schema changes edit it directly instead of adding migrations.
At startup the backend still applies any SQLx migrations embedded from [`migrations/`](migrations/),
which is empty for now, then verifies the schema.
The library's [`Server`](src/server.rs) owns database initialization and both HTTP listeners.
`Server::bind(config)` prepares the backend.
`Server::run(shutdown)` serves requests, drains connections when the supplied future resolves, and shuts down telemetry.
The `fieldlog-backend` binary ([`src/main.rs`](src/main.rs)) handles logging setup, configuration loading,
optional `--run-maintenance` execution, and Ctrl+C/SIGTERM handling.

## Run and test

Run `./scripts/setup-local-env.sh` once to create the `.env` file with the local database passwords.
Run `./run-backend.sh --wait` from the repository root for Docker Compose.
To run the backend natively:

```shell
./infra/compose.sh up --wait db
. ./.env
export DATABASE_URL="postgres://fieldlog:${FIELDLOG_POSTGRES_PASSWORD}@127.0.0.1:5432/fieldlog"
AUTH_DEV_ANONYMOUS=true cargo run -p backend --bin fieldlog-backend
```

The native backend defaults to `127.0.0.1:8080`.
Override with `HOST` and `PORT`.
Anonymous native runs require a loopback `HOST`.
Compose sets `FIELDLOG_LOOPBACK_PUBLICATION=true` to listen on its container interface
while publishing the host port on `127.0.0.1`.
Do not set `FIELDLOG_LOOPBACK_PUBLICATION` for native runs or expose the anonymous port on a LAN.
For non-Compose setups, load [`schema.sql`](schema.sql) into an empty development database.

## Configuration

The backend reads its settings from environment variables and refuses to start on invalid values.

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | required | Postgres connection string. Production requires `fieldlog_runtime` on the `fieldlog` database over TCP, `sslmode=verify-full`, an absolute `sslrootcert` path, and optional IP-literal `hostaddr`. |
| `DATABASE_MAX_CONNECTIONS` | `10` | Postgres pool size. |
| `HOST`, `PORT` | `127.0.0.1`, `8080` | Public API and web listener. |
| `ADMIN_ADDRESS` | `127.0.0.1:9090` | Private listener for `/metrics`, `/ready`, and `/live`. Never expose it publicly. |
| `API_ENV` | `development` | `production` hides OpenAPI docs and the anonymous web preview, enables `Strict-Transport-Security`, forbids `AUTH_DEV_ANONYMOUS`, and requires S3-compatible photo storage. |
| `PHOTOS_S3_ENDPOINT`, `PHOTOS_S3_BUCKET`, `PHOTOS_S3_REGION`, `PHOTOS_S3_ACCESS_KEY_ID`, `PHOTOS_S3_SECRET_ACCESS_KEY_FILE` | unset | S3-compatible object storage backend signed with AWS SigV4 (HTTPS endpoint required in production; works with AWS S3, Cloudflare R2, MinIO, etc.). |
| `PHOTOS_LOCAL_DIR` | temp dir in dev | Development-only local directory for entry JPEGs and audio clips (forbidden in production; used by local Docker Compose). |
| `OIDC_ISSUER`, `OIDC_AUDIENCE` | unset | Verify bearer access tokens from any standard OpenID Connect issuer. Set both or neither. |
| `OIDC_JWKS_URL` | discovered | Override the signing-key URL when the issuer host differs on a private network. |
| `OIDC_ALLOWED_CLIENTS` | unset | Optional comma-separated list of permitted `azp`/`client_id` values for bearer tokens. |
| `OIDC_DEVELOPMENT_CA`, `WEB_OIDC_DEVELOPMENT_CA` | unset | Development-only PEM trust roots for API and web OIDC HTTP clients. |
| `AUTH_DEV_ANONYMOUS` | `false` | Development only: treat requests without a token as the seeded development account. |
| `WEB_ORIGIN`, `WEB_OIDC_CLIENT_ID`, `WEB_OIDC_CLIENT_SECRET` | unset | Enable the authenticated Askama/htmx web notebook using a confidential OIDC client. |
| `WEB_OIDC_PROFILE_URL`, `WEB_OIDC_TIMEOUT_SECONDS` | optional | Account-management URL, which must be on the issuer's origin, and provider timeout (default 5 s). |
| `CORS_ALLOWED_ORIGINS` | unset | Comma-separated browser origins allowed to call the API. Unset disables CORS. |
| `LOG_FORMAT` | `text` | `json` for structured logs. |
| `SERVICE_INSTANCE_ID` | unset | Optional instance identifier attached to OpenTelemetry resource attributes. |
| `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT`, `OTEL_EXPORTER_OTLP_ENDPOINT` | unset | Optional OTLP/gRPC metrics export endpoint (with optional `*_HEADERS`). |
| `REQUEST_TIMEOUT_SECONDS` | `5` | Processing deadline after authentication and after the request body arrives. Token verification has its own 10-second bound. |
| `UPLOAD_TIMEOUT_SECONDS`, `UPLOAD_IDLE_TIMEOUT_SECONDS` | `120`, `15` | Total and idle deadlines for receiving a multipart entry write. |

Pass `--run-maintenance` to `fieldlog-backend` to run one bounded maintenance pass without binding HTTP listeners:
it prunes expired idempotency receipts and web sessions,
removes deleted notes past their undo window and old deletion-log rows,
queues photos and audio clips from expired `pending_uploads` reservations (uploads whose write never committed) for deletion,
and drains due `photo_deletions` objects from object storage
(suitable for an AWS ECS Scheduled Task, Kubernetes CronJob, or systemd timer).

At least one authentication mode is required: configure OIDC, enable `AUTH_DEV_ANONYMOUS`, or both.
Local Compose enables `AUTH_DEV_ANONYMOUS=true` on loopback for quick demos.

- `cargo test -p backend`: database-independent unit tests.
- `./test.sh --e2e`: isolated seed and TLS database checks, plus direct Postgres, startup,
  and mobile-client round trips using disposable Postgres containers and test-owned loopback servers.
- `./scripts/smoke-multipart.sh`: smoke-test multipart uploads and downloads against a running backend.
- `cargo test -p backend --test client_e2e -- --include-ignored`:
  round trip with a test-owned server using `DATABASE_URL` (leave `FIELDLOG_TEST_BASE_URL` unset).
- `cargo test -p backend --test postgres -- --ignored`:
  direct Postgres checks using `DATABASE_URL` against a database initialized from `schema.sql`.

## HTTP API

With the backend running on `http://localhost:8080`, open [Scalar](http://localhost:8080/docs)
(also `/scalar`), [ReDoc](http://localhost:8080/redoc), or [Swagger UI](http://localhost:8080/doc/).
All three use the same [OpenAPI document](http://localhost:8080/api-docs/openapi.json).
Set `API_ENV=production` to hide the UIs, JSON spec, and anonymous web preview.
Build production binaries with `--no-default-features` to compile out the optional `docs`
and `local-dev` features completely.

Entry responses distinguish `observed_at` (the original field observation) from `created_at`
(when the backend received the entry).
If omitted on create, `observed_at` defaults to `created_at`.
An edit may correct `observed_at` to a time from 1900 up to five minutes ahead of the server clock,
and keeps it when the field is left out.
`created_at` never changes, and pagination uses server creation order.
Each entry carries up to four photos, at most one audio clip, and up to ten tags,
which are trimmed, case-folded, deduplicated, and at most 32 characters each.

### Authentication and ownership

Entry routes and `GET /me` require `Authorization: Bearer <access token>`
(unless `AUTH_DEV_ANONYMOUS=true`).
`DELETE /account` always requires it.
The backend verifies the JWT signature (`RS256` or `ES256`) against the issuer's JWKS,
along with `iss`, `aud`, expiry, optional `OIDC_ALLOWED_CLIENTS`, and `email_verified: true`.
Discovered metadata must match the issuer and point to signing keys on the configured origin.
The JWKS cache refreshes after 15 minutes, throttles refresh attempts to one per 30 seconds,
and stops trusting cached keys one hour after the last successful refresh.
The first request from a new `(issuer, subject)` creates an account unless that identity was deleted (`401`).
Each account sees and modifies only its own entries.
Another account's entry returns `404`.

| Method and path | Behavior |
| --- | --- |
| `GET /health` | Checks Postgres connectivity and returns `ok`. |
| `GET /version` | Returns JSON build metadata without querying Postgres. |
| `GET /me` | Returns the signed-in account. |
| `GET /entries` | Returns `{entries, next_cursor}` in descending creation time and UUID order (`limit` 1–50, default 50). Filters by `q` text, `observed_from` and `observed_to`, `has_photo`, `has_location`, and `tag`. |
| `GET /entries/changes` | Returns the entries written and the IDs deleted since a `since` change token, with the `next_since` token. Without a token it lists every entry. A token older than the 30-day deletion log returns `410`, and the client lists everything again. |
| `GET /entries/export` | Downloads every entry as `format=geojson`, `gpx`, or `csv`. |
| `POST /entries` | Validates and creates an entry, or returns it on an identical idempotent retry. |
| `GET /entries/{id}` | Returns one entry with its revision as an `ETag`, or `304` when `If-None-Match` names the current revision. |
| `PUT /entries/{id}` | Replaces the draft of an existing entry if `If-Match` matches, returning the updated entry. |
| `GET /entries/{id}/photos/{photo_id}` | Returns one of the entry's JPEGs with `Cache-Control: no-store`, or `404` if the entry has no such photo. |
| `GET /entries/{id}/audio/{audio_id}` | Returns the entry's `audio/mp4` clip with `Cache-Control: no-store`, answering one `Range: bytes=` request with `206`, or `404` if the entry has no such clip. |
| `DELETE /entries/{id}` | Deletes an entry by UUID. An optional `If-Match` revision returns `412` if the entry changed. It stays restorable for 10 minutes, then maintenance removes it, its photos, and its clip. |
| `POST /entries/{id}/restore` | Restores an entry deleted within the last 10 minutes, with a new revision. |
| `DELETE /account` | Requires recent same-user reauthentication (`X-Fieldlog-Reauth`). Atomically deletes account data and records a tombstone. |
| `POST /account/deletion-status` | Checks a committed deletion request using only its secret receipt. |

A single backend instance admits at most 128 public requests at once and 8 concurrent multipart uploads.
Signed-in requests share a per-account limit across web and mobile: 8 concurrent reads, 2 concurrent writes,
and 240 admissions per 60-second window (`429` when exceeded).
Entry writes enforce per-account quotas of 500 notes,
32 MiB combined text, photo, and audio bytes, and 4096 mutation receipts (`507`).
A deleted note counts towards the byte quota until its ten-minute undo window ends
and the once-a-minute maintenance pass removes it.

Before `DELETE /account`, the client keeps the active access token
and reauthenticates via OIDC with `prompt=login` and `max_age=0`,
sending the fresh ID token in `X-Fieldlog-Reauth` (requiring `auth_time` within 5 minutes)
and a random UUIDv4 receipt in JSON `{"receipt":"<uuid>"}`.
The backend deletes the account, entries, photo and audio rows
(queueing object cleanup), sessions, and receipts in one transaction alongside the `deleted_identities` tombstone,
returning `200 {"provider_pending":false}`.

### Create and update requests

Creates and updates use `multipart/form-data`:
a JSON `metadata` part, up to four `image/jpeg` `photo` parts in display order,
and at most one `audio/mp4` `audio` part.
A clip must be AAC in an MPEG-4 file and at most 30 seconds long, or the write returns `422`.
A clip over 640,000 bytes returns `413`.
On update, send the full draft.
`keep_photo_ids` lists the saved photos to keep in their new order, and new `photo` parts follow them.
Leave it out to keep every saved photo, or send `[]` to drop them all.
An `audio` part replaces the saved clip, and `keep_audio: false` without one removes it.
Leave both out to keep the clip.
For retryable writes, generate a UUIDv7 `request_id` when queueing.
An identical retry returns the current entry without writing twice; a changed payload returns `409`;
an expired key (> 7 days) or deleted target returns `410`.
Every entry carries a monotonically increasing `revision`; updates require `If-Match: "<revision>"` (or `*`),
returning `412` with the current `ETag` on stale edits.

Try a photo upload against the local anonymous development stack from the repository root:

```shell
curl -fsS http://127.0.0.1:8080/entries \
  -F 'metadata={"title":"Field note"};type=application/json' \
  -F 'photo=@backend/tests/fixtures/photos/red.jpg;type=image/jpeg'
```

## Compile-time SQL checks

`sqlx::query!` and `sqlx::query_as!` use checked-in [`.sqlx/`](../.sqlx) metadata in plain Cargo and Docker builds.
After changing a query or `backend/schema.sql`, refresh metadata and build from the repository root with:

```shell
./scripts/build-backend.sh
```

This starts a temporary Postgres in Docker on a random loopback port, loads [`schema.sql`](schema.sql),
refreshes `.sqlx/` for all targets, removes the temporary database, and builds the backend.
Use `./scripts/build-backend.sh --check` to verify metadata without rewriting it.

## Observability

`GET /version` reports package version, Git branch and commit SHA, UTC build time, Rust version, and deploy tag.
The public router assigns a random UUID as `x-request-id` and keeps note content, coordinates, search terms,
cookies, and credentials out of structured logs and metrics.
Every failed API request logs its error `kind` next to that request ID,
as an error for a 5xx status and as a warning for a 4xx status.
The expected `401`, `404`, and `412` stay at the info level.
The admin listener (`ADMIN_ADDRESS`) serves `/live`, `/ready`, and `/metrics` (Prometheus text),
exporting HTTP counters/histograms, DB pool metrics (`fieldlog_db_pool_*`),
admission rejections (`fieldlog_admission_rejections_total`), and upload permit saturation (`fieldlog_upload_permits_*`).
Set `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` (or `OTEL_EXPORTER_OTLP_ENDPOINT`) for OTLP/gRPC export.
See [Compose collector setup](../infra/README.md#optional-otlp-export).
