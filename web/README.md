# Fieldlog web

`site/` is a standalone static demo site in English (`/`) and Finnish (`/fi/`)
that can be served without Rust or the backend.
Its privacy, terms, and support pages show how a real app would ship them, and Fieldlog runs no hosted service.
`src/`, `templates/`, and `static/` provide the Axum routes and Askama templates mounted by `fieldlog-backend`.
The notebook validates and exports notes with the same [`api-types`](../crates/api-types/README.md) code as the apps.
Both share the light/dark palette (`prefers-color-scheme`, with a button to switch)
and the [Fieldlog icon](site/assets/fieldlog-icon.svg).
The notebook detects English or Finnish from `Accept-Language` (falling back to English)
and provides a no-JS-compatible `POST /language` switcher backed by the `fieldlog-lang` cookie,
keeping notebook URLs and browser history free of query parameters.
Note dates use the browser's time zone, which `notes.js` stores in the `fieldlog-tz` cookie.
Without that cookie, including on the first page a browser loads, dates are rendered in UTC.

## Run the local development preview

[Configure Postgres](../infra/README.md#configure-postgres), then start the stack from the repository root:

```shell
./run-backend.sh --wait
```

Open <http://localhost:8080> for the demo landing page or <http://localhost:8080/notes> for the live notebook preview.
Run the [iOS simulator](../ios/README.md#run-on-a-simulator) (`http://localhost:8080`)
or [Android emulator](../android/README.md#run-on-an-emulator) (`http://10.0.2.2:8080`),
select **Developer settings → Use development mode without sign-in**, and save a note.
The notes list polls every 10 seconds via htmx while its tab is visible and updates in place without reloading.
Search and pagination submit POST forms so search terms never enter request URLs or browser history.
There is no JavaScript bundler or separate frontend server.

This read-only preview shows the shared development account and is mounted only
when `AUTH_DEV_ANONYMOUS=true` in `API_ENV=development`.
Keep the anonymous stack on loopback.

Run `bun install --cwd web --frozen-lockfile` once before the Bun commands below.
The browser tests use an installed Google Chrome.

Run `cargo test --locked -p fieldlog-web` for Rust route tests,
`cd web && bun run test:web` (or `./test.sh --web`) for the fast Docker-free Bun + Playwright suite
(covering the static site, live preview, authenticated editing, revision conflicts, htmx errors,
Finnish localization, dark mode, accessibility, and 320 px mobile viewports),
or `./test.sh --e2e` for the full mobile-core-to-browser round trip.
Check JS/TS formatting, linting, and types with `bun run --cwd web format:check`,
`bun run --cwd web lint`, and `bun check --cwd web`.

## Notebook features

The signed-in notebook shares the apps' note features, and the read-only development preview shows the same list.
`/notes` searches, filters by photo, location, and tag, sorts by time or title,
and groups notes into date sections.
Notes have up to four photos, up to ten tags entered as chips, a browser location,
and an observation time that an edit can correct.
A note's page plays its audio clip, recorded in the apps, and the edit form can remove it.
`/notes/map` shows located notes on OpenStreetMap tiles through vendored Leaflet, with a coordinate list without JavaScript.
The Export menu downloads every note as GeoJSON, GPX, or CSV from `/notes/export`.
A deleted note can be restored from the Undo banner for ten minutes.
The notebook pages link a web app manifest (`/static/manifest.webmanifest`)
whose New note shortcut opens `/notes/new` when the notebook is installed as an app.

## Host the static site

Copy `web/site/` to any static web server, CDN, or object storage bucket (such as S3 + CloudFront, Nginx, or Caddy).
Do not serve `web/` itself.
The static pages work without the backend and contain no link to the local preview or the notebook.
Served as they are, they also leave out the Account links.

To link Account and account deletion to a deployed notebook,
build a copy with the notebook's HTTPS origin and publish that directory instead:

```shell
bun run --cwd web site:build --notebook-url https://app.example.com --out dist/site
```

When web sign-in is configured,
the backend resolves the same `<!-- fieldlog:account-* -->` markers to same-origin links.

## Authenticated web notebook (generic OIDC)

To enable the signed-in web notebook (which supports creating, editing, searching, and deleting your own notes),
configure a confidential Authorization Code + `S256` PKCE client in any standard OIDC provider
(Keycloak, Auth0, Amazon Cognito, Okta, etc.), disable `AUTH_DEV_ANONYMOUS`, and set:

| Backend setting | Value |
| --- | --- |
| `OIDC_ISSUER`, `OIDC_AUDIENCE` | Exact HTTPS OIDC issuer URL and API audience |
| `WEB_ORIGIN` | Exact HTTPS web origin, e.g. `https://app.example.com`, without a path |
| `WEB_OIDC_CLIENT_ID` | Confidential OIDC client ID |
| `WEB_OIDC_CLIENT_SECRET` | Confidential OIDC client secret |
| `WEB_OIDC_PROFILE_URL` | Optional HTTPS URL on the issuer's origin for the provider's account-management page |
| `WEB_OIDC_TIMEOUT_SECONDS` | Timeout for provider requests (default `5`) |
| `WEB_OIDC_DEVELOPMENT_CA` | Optional development-only PEM trust root for local HTTPS testing |

Set these in the environment of a native backend run or of your deployment.
The local Compose stack does not pass the `WEB_*` variables to its container.

Register `<web origin>/auth/callback` as the login redirect URI and `<web origin>/` as the post-logout redirect URI
(and optionally `<web origin>/auth/backchannel-logout` for OIDC back-channel logout).
Browser sessions are stored hashed in Postgres (`web_sessions`), survive backend restarts,
expire after 30 minutes idle or 8 hours total, and store no provider tokens.
The list's own refreshes do not count as activity.
When authenticated web browsing is configured, the anonymous preview is disabled automatically.

## Web packages and theme tokens

Use [Bun](https://bun.sh/) to manage dev dependencies and run `web/` scripts.
The Rust build serves checked-in assets and never invokes Bun.

```shell
cd web
bun install --frozen-lockfile
bun run vendor:htmx   # refresh static/htmx.min.js from pinned htmx.org
bun run vendor:leaflet   # refresh static/leaflet.js and leaflet.css from pinned leaflet
bun run theme:check   # verify theme/tokens.json sync across web, iOS, and Android
```

## Artwork

[`site/assets/fieldlog-icon.svg`](site/assets/fieldlog-icon.svg) is the single source SVG for the Fieldlog logo.
Axum and static hosting both serve it as `/assets/fieldlog-icon.svg`.
