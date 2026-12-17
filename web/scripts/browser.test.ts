// Unit tests for shared Playwright browser launch and environment sanitization helpers.
import { describe, expect, test } from "bun:test";
import { sanitizedBrowserEnv } from "./browser.ts";

describe("sanitizedBrowserEnv", () => {
    test("strips Fieldlog, Postgres, and OIDC secrets while keeping standard runtime variables", () => {
        const cleaned = sanitizedBrowserEnv({
            PATH: "/usr/bin",
            HOME: "/tmp/home",
            LANG: "en_US.UTF-8",
            FIELDLOG_POSTGRES_PASSWORD: "secret",
            PGPASSWORD: "secret",
            PGHOST: "127.0.0.1",
            OIDC_ISSUER: "https://idp.example.com",
            WEB_OIDC_CLIENT_SECRET: "secret",
            WEB_SESSION_SECRET: "secret",
            DATABASE_URL: "postgres://fieldlog:secret@localhost/fieldlog",
            EMPTY_VALUE: undefined,
        });

        expect(cleaned).toEqual({
            PATH: "/usr/bin",
            HOME: "/tmp/home",
            LANG: "en_US.UTF-8",
        });
    });

    test("preserves variables that only contain sensitive prefixes later in the name", () => {
        const cleaned = sanitizedBrowserEnv({
            MY_FIELDLOG_NOTE: "keep",
            APP_DATABASE_URL: "keep",
            DATABASE_URL_EXTRA: "keep",
        });

        expect(cleaned).toEqual({
            MY_FIELDLOG_NOTE: "keep",
            APP_DATABASE_URL: "keep",
            DATABASE_URL_EXTRA: "keep",
        });
    });
});
