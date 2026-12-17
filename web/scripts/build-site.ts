// Copies the static marketing site for standalone hosting and resolves its account markers
// to absolute links on a configured notebook origin, for example `https://app.example.com`.
// Usage: bun scripts/build-site.ts --notebook-url <https-origin> --out <directory>
import { cpSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const siteRoot = resolve(fileURLToPath(new URL("../site", import.meta.url)));
const accountNav = /<!-- fieldlog:account-nav (.+?) -->/g;
const accountDeleteStart = "<!-- fieldlog:account-delete -->";
const accountDeleteEnd = "<!-- /fieldlog:account-delete -->";

/** Returns the notebook origin without a trailing slash, rejecting anything but a bare HTTPS origin. */
export function notebookOrigin(value: string): string {
    const url = new URL(value);
    if (url.protocol !== "https:" || url.username || url.password || url.search || url.hash) {
        throw new Error(`notebook URL must be an HTTPS origin: ${value}`);
    }
    if (url.pathname !== "/") {
        throw new Error(`notebook URL must not have a path: ${value}`);
    }
    return url.origin;
}

/** Replaces the account markers in one page with absolute links to the notebook. */
export function resolveAccountLinks(html: string, origin: string): string {
    return html
        .replaceAll(accountNav, (_marker, text: string) => `<a href="${origin}/account">${text.trim()}</a>`)
        .replaceAll(accountDeleteStart, `<a href="${origin}/account/delete">`)
        .replaceAll(accountDeleteEnd, "</a>");
}

/** Copies `web/site` into `outDir`, replacing any earlier build, and resolves the account links in every page. */
export function buildSite(notebookUrl: string, outDir: string): string {
    const origin = notebookOrigin(notebookUrl);
    const out = resolve(outDir);
    rmSync(out, { recursive: true, force: true });
    mkdirSync(out, { recursive: true });
    cpSync(siteRoot, out, { recursive: true });
    for (const entry of readdirSync(out, { recursive: true, withFileTypes: true })) {
        if (entry.isFile() && entry.name.endsWith(".html")) {
            const path = join(entry.parentPath, entry.name);
            writeFileSync(path, resolveAccountLinks(readFileSync(path, "utf8"), origin), "utf8");
        }
    }
    return out;
}

if (import.meta.main) {
    const { values } = parseArgs({
        options: {
            "notebook-url": { type: "string", short: "n" },
            out: { type: "string", short: "o" },
            help: { type: "boolean", short: "h" },
        },
    });
    if (values.help || !values["notebook-url"] || !values.out) {
        console.log(
            "Usage: bun scripts/build-site.ts -n|--notebook-url <https-origin> -o|--out <directory>\n" +
                "Copies web/site and links its Account pages to the notebook origin.",
        );
        process.exit(values.help ? 0 : 1);
    }
    const out = buildSite(values["notebook-url"], values.out);
    console.log(`Built static site: ${out}`);
}
