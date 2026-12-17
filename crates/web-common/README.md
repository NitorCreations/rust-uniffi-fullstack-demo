# fieldlog-web-common

Shared HTTP primitives for `backend` and `fieldlog-web`.

Provides:

- English and Finnish language negotiation (`Language`, `LANGUAGE_COOKIE`).
- Strict `Cookie` header parsing, `Set-Cookie` formatting (`session_cookie_header`, `language_cookie_header`),
  and `Origin` header checks (`matches_origin_header`).
- File downloads and private media with single byte ranges (`attachment`, `private_media`).
- Conditional-request and htmx helpers (`if_none_match_holds`, `is_htmx_request`, `is_list_poll`).
- Compile-time-hashed embedded `StaticAsset` responses (`THEME_ASSET`, `ICON_ASSET`).
- Optional `reqwest` feature for bounded upstream response body reading (`read_bounded_bytes`).
- Optional `tokens` feature for 256-bit URL-safe base64 random token generation (`random_token`).

## Commands

```shell
cargo test -p fieldlog-web-common --all-features
cargo clippy -p fieldlog-web-common --all-targets --all-features -- -Dwarnings
```
