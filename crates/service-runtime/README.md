# fieldlog-service-runtime

Shared HTTP service bootstrap and observability primitives for `fieldlog-backend`.

Provides:

- Environment and log-format parsing (`ServiceEnvironment`, `LogFormat`, `parse_optional_socket_addr`).
- Tracing subscriber initialization (`init_tracing`) with first-party-only production filters and text/JSON output.
- Graceful `Ctrl+C` / `SIGTERM` shutdown (`shutdown_signal`)
  and optional dual-listener admin serving (`serve_with_optional_admin`).
- Prometheus text exposition and loopback `/metrics` admin router (`encode_prometheus_text`, `prometheus_admin_router`).

## Commands

```shell
cargo test -p fieldlog-service-runtime
cargo clippy -p fieldlog-service-runtime --all-targets -- -Dwarnings
```
