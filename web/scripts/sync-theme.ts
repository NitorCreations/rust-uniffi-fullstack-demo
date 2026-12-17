// Syncs theme/tokens.json to Web CSS, Android Compose/XML, and iOS Asset Catalog + SwiftUI helpers.
// Pass --check to verify generated files are up to date without modifying them.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { computeGeneratedFiles, loadTokensFile } from "./theme-tokens.ts";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

export function syncTheme(checkOnly: boolean): { changed: string[] } {
    const tokens = loadTokensFile(repoRoot);
    const outputs = computeGeneratedFiles(repoRoot, tokens);
    const changed: string[] = [];

    for (const file of outputs) {
        const absPath = resolve(repoRoot, file.relativePath);
        const current = existsSync(absPath) ? readFileSync(absPath, "utf8") : null;
        if (current === file.content) {
            continue;
        }
        changed.push(file.relativePath);
        if (!checkOnly) {
            mkdirSync(dirname(absPath), { recursive: true });
            writeFileSync(absPath, file.content, "utf8");
        }
    }

    return { changed };
}

if (import.meta.main) {
    const args = new Set(process.argv.slice(2));
    if (args.has("-h") || args.has("--help")) {
        console.log("Usage: bun scripts/sync-theme.ts [--check]");
        console.log("  --check  Verify generated theme files match theme/tokens.json without writing.");
        process.exit(0);
    }

    const checkOnly = args.has("--check");
    const { changed } = syncTheme(checkOnly);

    if (checkOnly) {
        if (changed.length > 0) {
            console.error("Theme files are out of sync with theme/tokens.json:");
            for (const path of changed) {
                console.error(`  - ${path}`);
            }
            console.error("Run `bun run theme:sync` inside web/ to regenerate them.");
            process.exit(1);
        }
        console.log("All generated theme files are up to date.");
    } else if (changed.length === 0) {
        console.log("Theme files already up to date.");
    } else {
        console.log(`Updated ${changed.length} theme file(s):`);
        for (const path of changed) {
            console.log(`  - ${path}`);
        }
    }
}
