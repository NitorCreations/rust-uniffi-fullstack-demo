# Infrastructure

Run commands from the repository root.
The local Docker Compose stack runs Postgres 18 and `fieldlog-backend` on loopback with anonymous development access.
Never expose the anonymous development stack on a LAN or public internet.

## Configure Postgres

Create or complete the Git-ignored `.env` with a generated local Postgres password:

```sh
./scripts/setup-local-env.sh
```

The script preserves existing values and restricts file permissions to `0600`.
Use `./scripts/setup-local-env.sh --force` to regenerate `.env` from scratch
(existing database volumes keep their original password).
Set `FIELDLOG_COMPOSE_ENV_FILE` to target a different file.
Local Postgres binds only to `127.0.0.1` (`FIELDLOG_DB_PORT`, default `5432`);
containers reach it at `db:5432`.

## Start and check the local stack

```sh
./run-backend.sh --wait
curl -fsS http://localhost:8080/health
curl -fsS http://localhost:8080/version
```

Use `./run-backend.sh --help` for startup options (`--otel`, `--init`, `--force`, `--clean`, `--down`, `--dryrun`).
For Postgres alone, run `./infra/compose.sh up --wait db`.

## Cloud deployment

[`infra/backend.Dockerfile`](backend.Dockerfile) uses digest-pinned base images and provides two runtime targets:

- `backend`: local Compose image built with default features (`local-dev` anonymous auth and local photo storage).
- `backend-cloud`: generic cloud production image built with `--no-default-features`
  (compiles out OpenAPI UIs and `local-dev`), running as non-root `nobody` with `API_ENV=production`,
  `HOST=0.0.0.0`, `PORT=8080`, `LOG_FORMAT=json`, and a `/health` container health check.

Build for any cloud container runtime
(for example, AWS ECS/Fargate on Graviton `linux/arm64` or `linux/amd64`, Kubernetes, or Fly.io):

```sh
# Single-architecture build for the host platform
docker build -f infra/backend.Dockerfile --target backend-cloud -t fieldlog-backend:cloud .

# Multi-architecture build with buildx
docker buildx build --platform linux/amd64,linux/arm64 \
  -f infra/backend.Dockerfile --target backend-cloud \
  --build-arg DEPLOY_TAG=v0.1.0 \
  --build-arg GIT_COMMIT="$(git rev-parse HEAD)" \
  --build-arg GIT_BRANCH="$(git rev-parse --abbrev-ref HEAD)" \
  -t <registry>/fieldlog-backend:v0.1.0 .
```

### Example: AWS ECS / Fargate

A minimal single-task cloud deployment consists of:

1. **Managed Postgres 18** (e.g., Amazon RDS for PostgreSQL)
   initialized from `backend/schema.sql` with separate `fieldlog_schema`
   (DDL owner) and `fieldlog_runtime` (DML-only) roles, connected over TLS
   (`sslmode=verify-full&sslrootcert=/etc/ssl/certs/ca-certificates.crt` or the RDS CA bundle).
2. **Private S3 bucket** for validated entry JPEGs and audio clips, configured via `PHOTOS_S3_ENDPOINT`, `PHOTOS_S3_BUCKET`,
   `PHOTOS_S3_REGION`, `PHOTOS_S3_ACCESS_KEY_ID`, and `PHOTOS_S3_SECRET_ACCESS_KEY_FILE`.
3. **Standard OIDC identity provider** (Amazon Cognito, Auth0, Keycloak, Okta, etc.),
   configured via `OIDC_ISSUER`, `OIDC_AUDIENCE`, optional `OIDC_ALLOWED_CLIENTS`,
   and optional `WEB_ORIGIN` + `WEB_OIDC_*` for the authenticated web companion.
4. **HTTPS Application Load Balancer** terminating TLS and forwarding to container port `8080`,
   with target health checks on `GET /health`.
   Keep `ADMIN_ADDRESS` (`127.0.0.1:9090`) private.
5. **Scheduled maintenance task** (e.g., EventBridge Scheduler running the same image with `command: ["--run-maintenance"]`)
   to prune expired receipts/sessions, expire abandoned upload reservations, and drain `photo_deletions` from S3.

See [backend/README.md](../backend/README.md#configuration) for the full environment variable reference.

## Seed example notes

Local startup inserts six fictional field notes automatically when the database is empty.
Set `FIELDLOG_SEED_DB=false` to skip seeding, or run `./scripts/seed-db.sh` to add missing examples explicitly.
`./tests/test-seed-db.sh` verifies seed idempotence and tombstone protection in an isolated container.

## Optional OTLP export

Run `./run-backend.sh --otel --detach` to start a local OpenTelemetry Collector (`infra/otel-collector.yml`).
Inspect logs with `./infra/compose.sh -f infra/docker-compose.otel.yml logs -f otel-collector`.
Set `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` to export to any external OTLP/gRPC collector.

## Stop or reset the stack

`./run-backend.sh --down` stops every service, including a collector started with `--otel`, without deleting data.
`./infra/compose.sh` selects a Postgres volume keyed by Compose project and `backend/schema.sql` content hash,
so schema changes automatically start on a fresh volume without destroying older ones.

To reset all local containers and database volumes for this Compose project (keeping `.env`):

```sh
./run-backend.sh --clean --wait
```

Add `--dryrun` right after `--clean` to see what it would delete.

Preview obsolete local database volumes with `./scripts/prune-db.sh`, and pass `--apply` to delete them.
