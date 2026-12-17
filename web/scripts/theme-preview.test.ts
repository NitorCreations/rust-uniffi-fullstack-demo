// Playwright browser tests for Fieldlog Theme Studio in both live Bun server mode
// and zero-downgrade standalone static HTML mode.
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import type { Browser } from "playwright-core";
import { launchBrowser } from "./browser.ts";
import { buildStaticThemeStudio } from "./build-theme-preview.ts";
import { type PreviewServerHandle, startThemePreviewServer } from "./theme-preview.ts";

describe("Fieldlog Theme Studio", () => {
    let server: PreviewServerHandle;
    let browser: Browser;
    let tempDir: string;
    let staticFileUrl: string;

    beforeAll(async () => {
        server = startThemePreviewServer(0);
        tempDir = mkdtempSync(join(tmpdir(), "fieldlog-theme-studio-"));
        const staticHtmlPath = buildStaticThemeStudio(join(tempDir, "fieldlog-theme-studio.html"));
        staticFileUrl = pathToFileURL(staticHtmlPath).href;
        browser = await launchBrowser();
    }, 30_000);

    afterAll(async () => {
        await browser?.close();
        server?.stop();
        if (tempDir) {
            rmSync(tempDir, { recursive: true, force: true });
        }
    });

    test("renders Web, iOS, and Android previews and updates live CSS variables on edit", async () => {
        const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
        const page = await context.newPage();
        try {
            const errors: string[] = [];
            page.on("pageerror", (err) => errors.push(err.message));
            page.on("console", (msg) => {
                if (msg.type() === "error") errors.push(msg.text());
            });

            await page.goto(server.url, { waitUntil: "networkidle" });

            await expect(page.locator("#studio-mode-badge").textContent()).resolves.toContain("Live Bun Server");
            await expect(page.locator("#btn-save").isVisible()).resolves.toBe(true);
            expect(await page.locator(".preview-web").count()).toBe(1);
            expect(await page.locator('[data-preview-platform="ios"]').count()).toBe(1);
            expect(await page.locator('[data-preview-platform="android"]').count()).toBe(1);

            // Live color edit updates preview board CSS custom property immediately.
            const accentHex = page.locator('input[aria-label="Primary Accent hex value"]');
            await accentHex.fill("#2255aa");
            const liveGreen = await page
                .locator(".preview-board")
                .evaluate((el) => el.style.getPropertyValue("--green"));
            expect(liveGreen).toBe("#2255aa");

            // Switch to Side by Side mode renders both Light and Dark boards.
            await page.locator('[data-mode="both"]').click();
            expect(await page.locator(".preview-board").count()).toBe(2);

            // Switch iOS phone tab inside the first board.
            const firstBoard = page.locator(".preview-board").first();
            await firstBoard.locator('[data-ios-tab="welcome"]').click();
            await expect(firstBoard.locator('[data-ios-screen="welcome"]').isVisible()).resolves.toBe(true);

            // Switch to Contrast tab and verify WCAG badges render.
            await page.locator('[data-tab="contrast"]').click();
            expect(await page.locator(".contrast-item").count()).toBe(11);

            expect(errors).toEqual([]);
        } finally {
            await context.close();
        }
    }, 20_000);

    test("standalone static HTML build works offline with zero feature downgrade", async () => {
        const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
        const page = await context.newPage();
        try {
            const errors: string[] = [];
            page.on("pageerror", (err) => errors.push(err.message));
            page.on("console", (msg) => {
                if (msg.type() === "error") errors.push(msg.text());
            });

            await page.goto(staticFileUrl, { waitUntil: "load" });

            await expect(page.locator("#studio-mode-badge").textContent()).resolves.toContain(
                "Standalone Static Studio",
            );
            await expect(page.locator("#btn-save").isVisible()).resolves.toBe(false);
            await expect(page.locator("#btn-download").isVisible()).resolves.toBe(true);
            await expect(page.locator("#btn-import").isVisible()).resolves.toBe(true);

            const canvasHex = page.locator('input[aria-label="Canvas hex value"]');
            await canvasHex.fill("#f0f4ea");
            const liveCanvas = await page
                .locator(".preview-board")
                .evaluate((el) => el.style.getPropertyValue("--canvas"));
            expect(liveCanvas).toBe("#f0f4ea");

            expect(errors).toEqual([]);
        } finally {
            await context.close();
        }
    }, 20_000);
});
