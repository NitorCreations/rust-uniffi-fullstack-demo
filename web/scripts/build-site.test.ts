// Fast Docker-free checks that the static site links nowhere when served raw
// and links its Account pages to the configured notebook origin when built.
import { afterAll, describe, expect, test } from "bun:test";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { buildSite, notebookOrigin } from "./build-site.ts";

const siteRoot = resolve(fileURLToPath(new URL("../site", import.meta.url)));

function htmlPages(root: string): Map<string, string> {
    const pages = new Map<string, string>();
    for (const entry of readdirSync(root, { recursive: true, withFileTypes: true })) {
        if (entry.isFile() && entry.name.endsWith(".html")) {
            const path = join(entry.parentPath, entry.name);
            pages.set(path.slice(root.length), readFileSync(path, "utf8"));
        }
    }
    return pages;
}

describe("static site build", () => {
    const outDir = mkdtempSync(join(tmpdir(), "fieldlog-site-"));

    afterAll(() => {
        rmSync(outDir, { recursive: true, force: true });
    });

    test("raw pages contain no link to the notebook", () => {
        for (const [path, html] of htmlPages(siteRoot)) {
            expect(html, path).not.toMatch(/href="\/(account|notes)/);
        }
    });

    test("built pages link Account and account deletion to the notebook origin", () => {
        buildSite("https://app.example.com/", outDir);
        const pages = htmlPages(outDir);
        expect(pages.get("/index.html")).toContain('<a href="https://app.example.com/account">Account</a>');
        expect(pages.get("/fi/index.html")).toContain('<a href="https://app.example.com/account">Tili</a>');
        expect(pages.get("/privacy/index.html")).toContain(
            '<a href="https://app.example.com/account/delete">web deletion page</a>',
        );
        for (const [path, html] of pages) {
            expect(html, path).not.toContain("fieldlog:account");
        }
        expect(readdirSync(join(outDir, "assets"))).toContain("site.css");
    });

    test("only a bare HTTPS origin is accepted", () => {
        expect(notebookOrigin("https://app.example.com")).toBe("https://app.example.com");
        for (const invalid of [
            "http://app.example.com",
            "https://app.example.com/notes",
            "https://app.example.com/?a",
        ]) {
            expect(() => notebookOrigin(invalid)).toThrow();
        }
    });
});
