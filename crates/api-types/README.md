# api-types

Defines the shared request metadata, response types,
and validation rules for the [backend](../../backend/README.md) and [mobile core](../core/README.md).
Change those types and rules here so the client and server stay in sync.
The crate has no UniFFI dependency and no I/O,
so the backend and the server-rendered web notebook use it as directly as the mobile core does.
The `export` module formats notes as GeoJSON, GPX, or CSV for every client.
The `audio` module checks note audio clips, AAC in an MPEG-4 file of at most 30 seconds,
with the same rules on the device and on the server.

Run `cargo test -p api-types` from the workspace root to check validation and JSON serialization.
No database or mobile SDK is required.
