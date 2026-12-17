# Multi-stage backend images with digest-pinned bases.
# Build context is the repository root:
#   Local development (includes local-dev anonymous auth and local photo store):
#     docker build -f infra/backend.Dockerfile --target backend -t fieldlog-backend:local .
#   Generic cloud production (e.g., AWS ECS/Fargate, Kubernetes, Fly.io; disables local-dev):
#     docker build -f infra/backend.Dockerfile --target backend-cloud -t fieldlog-backend:cloud .
#   Multi-arch cloud build (Graviton + x86_64):
#     docker buildx build --platform linux/amd64,linux/arm64 -f infra/backend.Dockerfile --target backend-cloud -t fieldlog-backend:cloud .

FROM rust:1-slim-trixie@sha256:6f14b2b4b278ec0d50aa1d69541c304ce0f95e0f6268487aa9924af1c2e9aebe AS builder
WORKDIR /app

ARG BACKEND_CARGO_FLAGS=""

# Cache dependencies: build once with only the manifests and stub sources.
COPY Cargo.toml Cargo.lock build.rs ./
COPY backend/Cargo.toml backend/Cargo.toml
COPY crates/api-types/Cargo.toml crates/api-types/Cargo.toml
COPY crates/core/Cargo.toml crates/core/Cargo.toml
COPY crates/service-runtime/Cargo.toml crates/service-runtime/Cargo.toml
COPY crates/uniffi-bindgen/Cargo.toml crates/uniffi-bindgen/Cargo.toml
COPY crates/web-common/Cargo.toml crates/web-common/Cargo.toml
COPY crates/xtask/Cargo.toml crates/xtask/Cargo.toml
COPY web/Cargo.toml web/Cargo.toml
RUN mkdir -p backend/src crates/api-types/src crates/core/src crates/core/examples crates/service-runtime/src crates/uniffi-bindgen/src crates/web-common/src crates/xtask/src web/src web/examples && \
    echo "fn main() {}" > backend/src/main.rs && \
    touch backend/src/lib.rs crates/api-types/src/lib.rs crates/core/src/lib.rs crates/service-runtime/src/lib.rs crates/web-common/src/lib.rs web/src/lib.rs && \
    echo "fn main() {}" > crates/core/examples/check_release_configuration.rs && \
    echo "fn main() {}" > web/examples/playwright_fixture.rs && \
    echo "fn main() {}" > crates/uniffi-bindgen/src/main.rs && \
    echo "fn main() {}" > crates/xtask/src/main.rs && \
    cargo build --release --locked -p backend ${BACKEND_CARGO_FLAGS}

# Copy Git metadata after compiling dependencies so new commits don't invalidate that cache.
RUN apt-get update && \
    apt-get install -y --no-install-recommends git && \
    rm -rf /var/lib/apt/lists/*
COPY .git/ ./.git/
COPY backend backend
COPY crates/api-types crates/api-types
COPY crates/service-runtime crates/service-runtime
COPY crates/web-common crates/web-common
COPY web/src web/src
COPY web/templates web/templates
COPY web/site web/site
COPY web/static web/static
COPY .sqlx .sqlx
ARG DEPLOY_TAG
# Re-run the build script now that Git metadata is available.
RUN touch build.rs backend/src/main.rs backend/src/lib.rs crates/api-types/src/lib.rs crates/service-runtime/src/lib.rs crates/web-common/src/lib.rs web/src/lib.rs && \
    SQLX_OFFLINE=true cargo build --release --locked -p backend ${BACKEND_CARGO_FLAGS}

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2 AS runtime-base
RUN apt-get update && \
    apt-get install -y --no-install-recommends curl ca-certificates && \
    rm -rf /var/lib/apt/lists/*
ENV RUST_BACKTRACE=1

FROM runtime-base AS backend
RUN mkdir -p /var/lib/fieldlog/photos && \
    chown nobody:nogroup /var/lib/fieldlog/photos && \
    chmod 0700 /var/lib/fieldlog/photos
COPY --from=builder /app/target/release/fieldlog-backend /usr/local/bin/fieldlog-backend
USER nobody
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/fieldlog-backend"]

HEALTHCHECK --interval=30s --timeout=3s \
    CMD curl -fs http://127.0.0.1:8080/health || exit 1

# Generic cloud production build: disables local-dev (requires OIDC and S3-compatible object storage).
# Works with `docker buildx build --platform linux/amd64,linux/arm64` for AWS ECS/Fargate, Kubernetes, etc.
FROM rust:1-slim-trixie@sha256:6f14b2b4b278ec0d50aa1d69541c304ce0f95e0f6268487aa9924af1c2e9aebe AS builder-cloud
WORKDIR /app

ARG CLOUD_CARGO_FLAGS="--no-default-features"

COPY Cargo.toml Cargo.lock build.rs ./
COPY backend/Cargo.toml backend/Cargo.toml
COPY crates/api-types/Cargo.toml crates/api-types/Cargo.toml
COPY crates/core/Cargo.toml crates/core/Cargo.toml
COPY crates/service-runtime/Cargo.toml crates/service-runtime/Cargo.toml
COPY crates/uniffi-bindgen/Cargo.toml crates/uniffi-bindgen/Cargo.toml
COPY crates/web-common/Cargo.toml crates/web-common/Cargo.toml
COPY crates/xtask/Cargo.toml crates/xtask/Cargo.toml
COPY web/Cargo.toml web/Cargo.toml
RUN mkdir -p backend/src crates/api-types/src crates/core/src crates/core/examples crates/service-runtime/src crates/uniffi-bindgen/src crates/web-common/src crates/xtask/src web/src web/examples && \
    echo "fn main() {}" > backend/src/main.rs && \
    touch backend/src/lib.rs crates/api-types/src/lib.rs crates/core/src/lib.rs crates/service-runtime/src/lib.rs crates/web-common/src/lib.rs web/src/lib.rs && \
    echo "fn main() {}" > crates/core/examples/check_release_configuration.rs && \
    echo "fn main() {}" > web/examples/playwright_fixture.rs && \
    echo "fn main() {}" > crates/uniffi-bindgen/src/main.rs && \
    echo "fn main() {}" > crates/xtask/src/main.rs && \
    cargo build --release --locked -p backend ${CLOUD_CARGO_FLAGS}

COPY backend backend
COPY crates/api-types crates/api-types
COPY crates/service-runtime crates/service-runtime
COPY crates/web-common crates/web-common
COPY web/src web/src
COPY web/templates web/templates
COPY web/site web/site
COPY web/static web/static
COPY .sqlx .sqlx
ARG DEPLOY_TAG
ARG GIT_COMMIT
ARG GIT_BRANCH
RUN touch build.rs backend/src/main.rs backend/src/lib.rs crates/api-types/src/lib.rs crates/service-runtime/src/lib.rs crates/web-common/src/lib.rs web/src/lib.rs && \
    SQLX_OFFLINE=true cargo build --release --locked -p backend ${CLOUD_CARGO_FLAGS}

FROM runtime-base AS backend-cloud
LABEL org.opencontainers.image.title="fieldlog-backend" \
      org.opencontainers.image.description="Fieldlog API and server-rendered web notebook"
ENV HOST=0.0.0.0 \
    PORT=8080 \
    API_ENV=production \
    LOG_FORMAT=json
COPY --from=builder-cloud /app/target/release/fieldlog-backend /usr/local/bin/fieldlog-backend
USER nobody
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/fieldlog-backend"]

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1
