// Unit tests for theme token parsing, platform code generation, and repository sync freshness.
import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
    computeGeneratedFiles,
    hexToSrgbComponents,
    loadTokensFile,
    parseTokens,
    renderAndroidColorsKt,
    renderAndroidColorsXml,
    renderIosColorset,
    renderThemeCssBlock,
} from "./theme-tokens.ts";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

describe("theme token generator", () => {
    test("converts hex colors to Xcode 3-decimal sRGB components", () => {
        expect(hexToSrgbComponents("#16574a")).toEqual({
            alpha: "1.000",
            blue: "0.290",
            green: "0.341",
            red: "0.086",
        });
        expect(hexToSrgbComponents("#7fd4aa")).toEqual({
            alpha: "1.000",
            blue: "0.667",
            green: "0.831",
            red: "0.498",
        });
    });

    test("rejects malformed hex colors", () => {
        const tokens = loadTokensFile(repoRoot);
        const broken = structuredClone(tokens) as unknown as {
            color: Record<string, { $value: { light: string; dark: string } }>;
        };
        broken.color.green.$value.light = "not-a-color";
        expect(() => parseTokens(broken)).toThrow(/Invalid hex color/);
    });

    test("renders CSS, Android Compose/XML, and iOS colorsets deterministically", () => {
        const tokens = loadTokensFile(repoRoot);

        const css = renderThemeCssBlock(tokens);
        expect(css).toContain("--green: #16574a;");
        expect(css).toContain("--surface-container-high: #ececd8;");
        expect(css).toContain(':root[data-theme="dark"]');
        expect(css).toContain("@media (prefers-color-scheme: dark)");

        const kt = renderAndroidColorsKt(tokens);
        expect(kt).toContain("internal val FieldlogLightColorScheme = lightColorScheme(");
        expect(kt).toContain("primary = Color(0xFF16574A)");
        expect(kt).toContain("primary = Color(0xFF7FD4AA)");

        const lightXml = renderAndroidColorsXml(tokens, "light");
        const darkXml = renderAndroidColorsXml(tokens, "dark");
        expect(lightXml).toContain('<color name="fieldlog_canvas">#F8F8EF</color>');
        expect(darkXml).toContain('<color name="fieldlog_canvas">#101C1A</color>');

        const colorset = JSON.parse(renderIosColorset("#16574a", "#7fd4aa")) as {
            colors: Array<{ color: { components: Record<string, string> } }>;
        };
        expect(colorset.colors).toHaveLength(2);
        expect(colorset.colors[0]?.color.components.green).toBe("0.341");
        expect(colorset.colors[1]?.color.components.green).toBe("0.831");
    });

    test("all generated repository theme files are in sync with theme/tokens.json", () => {
        const tokens = loadTokensFile(repoRoot);
        const expected = computeGeneratedFiles(repoRoot, tokens);
        for (const file of expected) {
            const absPath = resolve(repoRoot, file.relativePath);
            expect(existsSync(absPath)).toBe(true);
            expect(readFileSync(absPath, "utf8")).toBe(file.content);
        }
    });
});
