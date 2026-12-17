// Bundles Fieldlog Theme Studio into a single zero-downgrade standalone HTML file
// (theme/preview/dist/fieldlog-theme-studio.html) that works offline without a server.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { loadTokensFile } from "./theme-tokens.ts";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

export function buildStaticThemeStudio(
    outPath = resolve(repoRoot, "theme/preview/dist/fieldlog-theme-studio.html"),
): string {
    const previewDir = resolve(repoRoot, "theme/preview");
    const html = readFileSync(resolve(previewDir, "index.html"), "utf8");
    const css = readFileSync(resolve(previewDir, "studio.css"), "utf8");
    const js = readFileSync(resolve(previewDir, "studio.js"), "utf8");
    const tokens = loadTokensFile(repoRoot);
    const safeTokensJson = JSON.stringify(tokens).replaceAll("<", "\\u003c");
    const safeJs = js.replaceAll("</script>", "<\\/script>");

    const bundled = html
        .replace('<link rel="stylesheet" href="./studio.css">', `<style>\n${css}\n</style>`)
        .replace(
            '<script id="fieldlog-initial-tokens" type="application/json">null</script>',
            `<script id="fieldlog-initial-tokens" type="application/json">${safeTokensJson}</script>`,
        )
        .replace('<script src="./studio.js"></script>', `<script>\n${safeJs}\n</script>`);

    mkdirSync(dirname(outPath), { recursive: true });
    writeFileSync(outPath, bundled, "utf8");
    return outPath;
}

if (import.meta.main) {
    const outPath = buildStaticThemeStudio();
    console.log(`Built standalone Theme Studio: ${outPath}`);
}
