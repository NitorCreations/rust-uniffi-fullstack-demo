// Fast, Docker-free Bun + Playwright browser test suite for static pages, live preview,
// authenticated notebook flows, htmx error handling, accessibility, and mobile viewports.
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { spawn, spawnSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { Browser, Page } from "playwright-core";
import { launchBrowser } from "./browser.ts";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const firstEntryId = "01990000-0000-7000-8000-000000000001";

interface FixtureHandle {
    origin: string;
    stop: () => void;
}

function buildFixture(): void {
    const result = spawnSync("cargo", ["build", "--quiet", "-p", "fieldlog-web", "--example", "playwright_fixture"], {
        cwd: repoRoot,
        stdio: "inherit",
    });
    expect(result.status).toBe(0);
}

function startFixture(mode: "preview" | "owned"): Promise<FixtureHandle> {
    const binary = resolve(repoRoot, "target/debug/examples/playwright_fixture");
    const child = spawn(binary, ["--mode", mode], {
        cwd: repoRoot,
        stdio: ["ignore", "pipe", "pipe"],
    });
    let stderr = "";
    child.stderr.on("data", (chunk: Buffer) => {
        stderr += chunk.toString();
    });

    return new Promise<string>((resolveReady, rejectReady) => {
        let buffer = "";
        const timeout = setTimeout(() => {
            rejectReady(new Error(`Timed out waiting for ${mode} fixture to start: ${stderr}`));
        }, 10_000);
        child.on("exit", (code) => {
            clearTimeout(timeout);
            rejectReady(new Error(`${mode} fixture exited early (${code}): ${stderr}`));
        });
        child.stdout.on("data", (chunk: Buffer) => {
            buffer += chunk.toString();
            const match = buffer.match(/^READY (http:\/\/localhost:\d+)$/m);
            if (match?.[1]) {
                clearTimeout(timeout);
                resolveReady(match[1]);
            }
        });
    }).then((origin) => ({
        origin,
        stop() {
            child.kill("SIGTERM");
        },
    }));
}

/** The note titles the list shows, in order. */
function titles(page: Page): Promise<string[]> {
    return page.locator(".note-title").allTextContents();
}

/** The sources of a note page's photos, in display order. */
function photoSources(page: Page): Promise<(string | null)[]> {
    return page.locator(".attachment img").evaluateAll((images) => images.map((img) => img.getAttribute("src")));
}

/** The date section headings the list shows, in order. */
function headings(page: Page): Promise<string[]> {
    return page.locator(".note-section h2").allTextContents();
}

/** Starts the list refresh that the page otherwise runs on a timer. */
async function triggerPoll(page: Page): Promise<void> {
    await page.evaluate(() => {
        const search = document.querySelector("#note-search");
        const htmx = (window as unknown as { htmx: { trigger: (element: Element, name: string) => void } }).htmx;
        if (search) htmx.trigger(search, "notebook:poll");
    });
}

async function control(origin: string, path: string, body: Record<string, string> = {}): Promise<string> {
    const response = await fetch(`${origin}${path}`, {
        method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded" },
        body: new URLSearchParams(body).toString(),
    });
    expect(response.ok).toBe(true);
    return response.text();
}

describe("fieldlog-web browser UI", () => {
    let preview: FixtureHandle;
    let owned: FixtureHandle;
    let browser: Browser;

    beforeAll(async () => {
        buildFixture();
        [preview, owned, browser] = await Promise.all([
            startFixture("preview"),
            startFixture("owned"),
            launchBrowser(),
        ]);
    }, 60_000);

    afterAll(async () => {
        await browser?.close();
        preview?.stop();
        owned?.stop();
    });

    test("static marketing and legal site shares shell, redirects cleanly, and gates preview link", async () => {
        const context = await browser.newContext();
        const page = await context.newPage();
        const errors: string[] = [];
        page.on("console", (msg) => {
            if (msg.type() === "error") errors.push(msg.text());
        });
        page.on("pageerror", (err) => errors.push(err.message));
        page.on("response", (res) => {
            if (res.status() >= 400) errors.push(`${res.status()} ${res.url()}`);
        });

        try {
            for (const redirectPath of ["/privacy", "/terms", "/support"]) {
                const response = await page.goto(`${preview.origin}${redirectPath}`);
                expect(response?.status()).toBe(200);
                expect(new URL(page.url()).pathname).toBe(`${redirectPath}/`);
            }

            for (const path of ["/", "/privacy/", "/terms/", "/support/"]) {
                await page.goto(`${preview.origin}${path}`);
                await page.locator('a.skip-link[href="#main"]').waitFor({ state: "attached" });
                await page.locator("header.masthead nav.site-nav").waitFor();
                await page.locator('main#main[tabindex="-1"]').waitFor();
                await page.locator("footer.site-footer nav.footer-nav").waitFor();
            }

            await page.goto(`${preview.origin}/`);
            await page.locator('a[href="/notes"]').waitFor();

            await control(owned.origin, "/__test/restore-session");
            await page.goto(`${owned.origin}/`);
            await page.locator('nav.site-nav a[href="/notes"]', { hasText: "Notes" }).waitFor();
            await page.locator('nav.site-nav a[href="/account"]', { hasText: "Account" }).waitFor();
            await page.goto(`${owned.origin}/fi/`);
            await page.locator('nav.site-nav a[href="/notes"]', { hasText: "Merkinnät" }).waitFor();
            await page.locator('nav.site-nav a[href="/account"]', { hasText: "Tili" }).waitFor();

            await control(owned.origin, "/__test/expire-session");
            await page.goto(`${owned.origin}/`);
            expect(await page.locator('a[href="/notes"]').count()).toBe(0);
            await page.locator('nav.site-nav a[href="/account"]', { hasText: "Account" }).waitFor();
            await page.locator('nav.site-nav a[href="/account"]').click();
            await page.waitForURL(`${owned.origin}/auth/login`);
            await page.goto(`${owned.origin}/fi/`);
            expect(await page.locator('a[href="/notes"]').count()).toBe(0);
            await page.locator('nav.site-nav a[href="/account"]', { hasText: "Tili" }).waitFor();
            await page.goto(`${owned.origin}/account/delete`);
            await page.locator('.app-nav a[href="/account"]', { hasText: "Account" }).waitFor();
            await page.locator('.app-nav a[href="/account"]').click();
            await page.waitForURL(`${owned.origin}/auth/login`);
            await control(owned.origin, "/__test/restore-session");
            expect(errors).toEqual([]);
        } finally {
            await context.close();
        }
    });

    test("anonymous live preview strips query params, polls in place, keeps focus, and works without JS", async () => {
        for (const reducedMotion of ["no-preference", "reduce"] as const) {
            await control(preview.origin, "/__test/reset");
            const context = await browser.newContext({ reducedMotion });
            const page = await context.newPage();
            try {
                await page.goto(`${preview.origin}/notes?q=secret`);
                expect(new URL(page.url()).search).toBe("");
                await page.locator(".preview-label", { hasText: "Local development" }).waitFor();
                expect(await page.locator("#results").getAttribute("aria-live")).toBeNull();
                expect(await page.locator("[data-notes-summary]").getAttribute("aria-live")).toBe("polite");

                expect(await page.locator("#searching").textContent()).toBe("");
                await page.evaluate(() => {
                    const announced: string[] = [];
                    (window as unknown as { announced: string[] }).announced = announced;
                    const status = document.querySelector("#searching");
                    if (status) {
                        new MutationObserver(() => announced.push(status.textContent ?? "")).observe(status, {
                            childList: true,
                            characterData: true,
                            subtree: true,
                        });
                    }
                });
                const announced = () => page.evaluate(() => (window as unknown as { announced: string[] }).announced);

                const firstCard = page.locator(`#note-${firstEntryId} a.note-card`);
                await firstCard.focus();
                const addedId = await control(preview.origin, "/__test/add", {
                    title: "Live polled lichen note",
                    note: "Appeared while viewing preview.",
                });
                const pollDone = page.waitForResponse(
                    (res) => res.url() === `${preview.origin}/notes` && res.status() === 200,
                );
                await page.evaluate(() => {
                    const htmx = (window as unknown as { htmx: { trigger: (el: Element | null, evt: string) => void } })
                        .htmx;
                    htmx.trigger(document.querySelector("#note-search"), "notebook:poll");
                });
                await pollDone;

                await page.locator(`#note-${addedId}`).waitFor();
                const stillFocused = await firstCard.evaluate((el) => document.activeElement === el);
                expect(stillFocused).toBe(true);
                // Polls stay silent, and a search announces itself and then clears the status.
                expect(await announced()).not.toContain("Searching…");
                const searchDone = page.waitForResponse((res) => res.url() === `${preview.origin}/notes`);
                await page.getByRole("searchbox").fill("lichen");
                await page.getByRole("button", { name: "Search", exact: true }).click();
                await searchDone;
                await page.waitForFunction(() => document.querySelector("#searching")?.textContent === "");
                expect(await announced()).toContain("Searching…");
            } finally {
                await context.close();
            }
        }

        const noJs = await browser.newContext({ javaScriptEnabled: false });
        const page = await noJs.newPage();
        try {
            await control(preview.origin, "/__test/reset");
            await page.goto(`${preview.origin}/notes`);
            await page.getByRole("searchbox").fill("absent-term");
            await page.getByRole("button", { name: "Search", exact: true }).click();
            await page.getByText("No notes match your search.").waitFor();
            await page.getByRole("link", { name: "clear the search" }).click();
            expect(await page.locator(".note-card").count()).toBe(2);

            // The language switch is a plain form post, which the preview accepts only with its own Origin.
            await page.locator("form.lang-switch button.lang-option[value='fi']").click();
            await page.waitForURL(`${preview.origin}/notes`);
            expect(await page.locator("html").getAttribute("lang")).toBe("fi");
        } finally {
            await noJs.close();
        }
    });

    test("authenticated notebook renders empty state, refreshes notes, and updates singular/plural counts", async () => {
        for (const javaScriptEnabled of [true, false]) {
            const context = await browser.newContext({ javaScriptEnabled });
            const page = await context.newPage();
            try {
                await control(owned.origin, "/__test/empty");
                await page.goto(`${owned.origin}/notes`);
                await page.getByText("0 notes", { exact: true }).waitFor();
                await page.getByText("No notes have been saved yet.").waitFor();
                await control(owned.origin, "/__test/add", { title: "Single observation" });
                await page.getByRole("button", { name: "Refresh", exact: true }).click();
                await page.getByText("1 note", { exact: true }).waitFor();
                await page.getByText("Single observation", { exact: true }).waitFor();
                await control(owned.origin, "/__test/add", { title: "Second observation" });
                await page.getByRole("button", { name: "Refresh", exact: true }).click();
                await page.getByText("2 notes", { exact: true }).waitFor();
                await page.getByText("Second observation", { exact: true }).waitFor();

                await page.getByRole("searchbox").fill("Second");
                await page.getByRole("button", { name: "Refresh", exact: true }).click();
                await page.getByText("1 note", { exact: true }).waitFor();
                await page.getByText("Second observation", { exact: true }).waitFor();
            } finally {
                await context.close();
            }
        }
    });

    test("the web app manifest's New note shortcut opens the note form", async () => {
        const page = await browser.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            const href = await page.locator('link[rel="manifest"]').getAttribute("href");
            expect(href).toBe("/static/manifest.webmanifest");
            const response = await page.request.get(new URL(href ?? "", page.url()).href);
            expect(response.headers()["content-type"]).toBe("application/manifest+json");
            const manifest = (await response.json()) as { shortcuts: { name: string; url: string }[] };
            const shortcut = manifest.shortcuts.find((item) => item.name === "New note");
            expect(shortcut?.url).toBe("/notes/new");
            await page.goto(new URL(shortcut?.url ?? "", page.url()).href);
            await page.getByLabel("Title").waitFor();
            await page.locator("button[data-submit-note]").waitFor();
        } finally {
            await page.close();
        }
    });

    test("notes filter, sort, and fall into date sections, with and without JavaScript", async () => {
        const day = 24 * 60 * 60 * 1000;
        const now = Date.now();
        const monthAgo = new Date(now - 40 * day);
        const monthHeading = monthAgo.toLocaleString("en-US", { month: "long", year: "numeric", timeZone: "UTC" });
        await control(owned.origin, "/__test/empty");
        await control(owned.origin, "/__test/add", {
            title: "Älv",
            observed_at: monthAgo.toISOString(),
            located: "true",
        });
        await control(owned.origin, "/__test/add", {
            title: "Site 2",
            observed_at: new Date(now - day).toISOString(),
        });
        await control(owned.origin, "/__test/add", { title: "Site 10", photo: "true" });

        const context = await browser.newContext({ timezoneId: "UTC" });
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            expect(await headings(page)).toEqual(["Today", "Yesterday", monthHeading]);
            expect(await titles(page)).toEqual(["Site 10", "Site 2", "Älv"]);

            const listed = () =>
                page.waitForResponse((res) => res.url() === `${owned.origin}/notes` && res.status() === 200);
            let response = listed();
            await page.getByLabel("Sort").selectOption("title");
            await response;
            await page.locator(".note-section").first().waitFor({ state: "detached" });
            expect(await titles(page)).toEqual(["Site 2", "Site 10", "Älv"]);

            response = listed();
            await page.getByLabel("Sort").selectOption("oldest");
            await response;
            await page.getByRole("heading", { name: monthHeading }).waitFor();
            expect(await titles(page)).toEqual(["Älv", "Site 2", "Site 10"]);

            response = listed();
            await page.getByLabel("Show").selectOption("photo");
            await response;
            await page.getByText("1 note", { exact: true }).waitFor();
            expect(await titles(page)).toEqual(["Site 10"]);

            response = listed();
            await page.getByLabel("Show").selectOption("location");
            await response;
            await page.getByText("1 note", { exact: true }).waitFor();
            expect(await titles(page)).toEqual(["Älv"]);
        } finally {
            await context.close();
        }

        const noScript = await browser.newContext({ javaScriptEnabled: false, timezoneId: "UTC" });
        const plain = await noScript.newPage();
        try {
            await plain.goto(`${owned.origin}/notes`);
            await plain.getByLabel("Sort").selectOption("title");
            await plain.getByRole("button", { name: "Search", exact: true }).click();
            await plain.waitForLoadState();
            expect(await titles(plain)).toEqual(["Site 2", "Site 10", "Älv"]);
            expect(await plain.getByLabel("Sort").inputValue()).toBe("title");
        } finally {
            await noScript.close();
        }
    });

    test("note details share their text and copy coordinates with a decimal point in every language", async () => {
        await control(owned.origin, "/__test/empty");
        const observed = "2026-10-04T09:15:00Z";
        const id = await control(owned.origin, "/__test/add", {
            title: "Heron",
            note: "Grey heron at the shore.",
            observed_at: observed,
            located: "true",
        });
        const context = await browser.newContext({
            timezoneId: "UTC",
            permissions: ["clipboard-read", "clipboard-write"],
        });
        // Without a share sheet the button copies the note text.
        await context.addInitScript(() => {
            Object.defineProperty(Navigator.prototype, "share", { value: undefined, configurable: true });
        });
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes/${id}`);
            await page.getByRole("button", { name: "Share" }).click();
            await page.getByRole("button", { name: "Copied note" }).waitFor();
            expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
                "Heron\n\n4 Oct 2026\n\nGrey heron at the shore.\n\n61.50000, 23.75000",
            );

            await page.evaluate(() => (document.cookie = "fieldlog-lang=fi; path=/"));
            await page.reload();
            await page.getByRole("button", { name: "Kopioi koordinaatit" }).click();
            expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("61.50000, 23.75000");
            await page.getByRole("button", { name: "Jaa" }).click();
            await page.getByRole("button", { name: "Merkintä kopioitu" }).waitFor();
            expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
                "Heron\n\n4.10.2026\n\nGrey heron at the shore.\n\n61.50000, 23.75000",
            );
        } finally {
            await context.close();
        }

        const sharing = await browser.newContext({ timezoneId: "UTC" });
        await sharing.addInitScript(() => {
            const shared: ShareData[] = [];
            Object.defineProperty(window, "sharedNotes", { value: shared });
            Object.defineProperty(Navigator.prototype, "share", {
                value: async (data: ShareData) => {
                    shared.push(data);
                },
                configurable: true,
            });
        });
        const sharePage = await sharing.newPage();
        try {
            await sharePage.goto(`${owned.origin}/notes/${id}`);
            await sharePage.getByRole("button", { name: "Share" }).click();
            const shared = await sharePage.evaluate(
                () => (window as unknown as { sharedNotes: ShareData[] }).sharedNotes,
            );
            expect(shared).toEqual([
                { title: "Heron", text: "Heron\n\n4 Oct 2026\n\nGrey heron at the shore.\n\n61.50000, 23.75000" },
            ]);
        } finally {
            await sharing.close();
        }
    });

    test("authenticated edit enforces validation, preserves photo and coordinates, and resolves 409 conflicts", async () => {
        for (const javaScriptEnabled of [false, true]) {
            // The page's script takes the marker of a finished save out of the address.
            const savedUrl = `${owned.origin}/notes/${firstEntryId}${javaScriptEnabled ? "" : "#saved"}`;
            await control(owned.origin, "/__test/reset");
            const context = await browser.newContext({ javaScriptEnabled });
            const page = await context.newPage();
            try {
                await page.goto(`${owned.origin}/notes/${firstEntryId}`);
                expect(await page.locator(".preview-label").count()).toBe(0);
                await page.getByText("60.12500°, 24.93750°").waitFor();
                const imgLoaded = await page
                    .locator(".attachment img")
                    .evaluate((el) => (el as HTMLImageElement).complete && (el as HTMLImageElement).naturalWidth === 1);
                expect(imgLoaded).toBe(true);

                await page.getByRole("link", { name: "Edit", exact: true }).click();
                expect(await page.locator("#title").getAttribute("maxlength")).toBe("120");
                expect(await page.locator("#note").getAttribute("maxlength")).toBe("2000");

                await page.locator("#title").fill("   ");
                await page.locator("#note").fill("Preserved validation draft");
                if (javaScriptEnabled) {
                    expect(await page.locator("#title-count").textContent()).toBe("3 / 120 characters");
                    expect(await page.locator("#note-count").textContent()).toBe("26 / 2000 characters");
                }
                const validationRes = page.waitForResponse(
                    (res) => res.url().endsWith("/edit") && res.request().method() === "POST",
                );
                await page.getByRole("button", { name: "Save changes" }).click();
                expect((await validationRes).status()).toBe(422);
                await page.locator('#edit-error.form-error[role="alert"]').waitFor();
                expect(await page.locator("#edit-error").textContent()).toBe("Title is required.");
                expect(await page.locator("#title").getAttribute("aria-describedby")).toBe("edit-error title-count");
                expect(await page.locator("#note").inputValue()).toBe("Preserved validation draft");
                expect(await page.locator("#note-count").textContent()).toBe("26 / 2000 characters");

                const updatedTitle = `Updated title (${javaScriptEnabled ? "js" : "nojs"})`;
                await page.locator("#title").fill(updatedTitle);
                await page.locator("#note").fill("Updated note body");
                await page.getByRole("button", { name: "Save changes" }).click();
                await page.waitForURL(savedUrl);
                await page.getByRole("heading", { name: updatedTitle }).waitFor();
                await page.getByText("60.12500°, 24.93750°").waitFor();
                await page.locator(".attachment img").waitFor();

                await page.getByRole("link", { name: "Edit", exact: true }).click();
                await control(owned.origin, `/__test/update/${firstEntryId}`, {
                    title: "Edited on mobile first",
                    note: "Server body from phone",
                });
                await page.locator("#title").fill("My browser draft");
                await page.locator("#note").fill("My browser body");
                const conflictRes = page.waitForResponse(
                    (res) => res.url().endsWith("/edit") && res.request().method() === "POST",
                );
                await page.getByRole("button", { name: "Save changes" }).click();
                expect((await conflictRes).status()).toBe(409);
                await page.getByRole("heading", { name: "Latest saved version" }).waitFor();
                await page.getByText("Edited on mobile first").waitFor();
                await page.waitForFunction(() => document.activeElement?.hasAttribute("data-conflict-panel"));
                await page.locator('.conflict-panel [role="alert"]').waitFor();
                await page.getByRole("group", { name: "Language" }).getByRole("button", { name: "English" }).waitFor();
                expect(await page.locator("#searching").count()).toBe(0);
                expect(await page.locator("#title").inputValue()).toBe("My browser draft");
                expect(await page.locator("#note").inputValue()).toBe("My browser body");
                await page.getByRole("button", { name: "Save draft over the shown version" }).click();
                await page.waitForURL(savedUrl);
                await page.getByRole("heading", { name: "My browser draft" }).waitFor();
            } finally {
                await context.close();
            }
        }
    });

    test("authenticated notes play their audio clip and the edit form removes it", async () => {
        await control(owned.origin, "/__test/reset");
        const page = await browser.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            const card = page.locator(`#note-${firstEntryId}`);
            await card.getByText("Audio", { exact: true }).waitFor();
            await page.goto(`${owned.origin}/notes/${firstEntryId}`);
            await page.getByText("Audio clip", { exact: true }).waitFor();
            await page.getByText("0:02").waitFor();
            // The browser reads the clip's header through a range request, as players do before playback.
            const duration = await page.locator("audio").evaluate(
                (audio: HTMLAudioElement) =>
                    new Promise<number>((resolveDuration, rejectDuration) => {
                        if (audio.readyState >= HTMLMediaElement.HAVE_METADATA) {
                            resolveDuration(audio.duration);
                            return;
                        }
                        audio.addEventListener("loadedmetadata", () => resolveDuration(audio.duration));
                        audio.addEventListener("error", () => rejectDuration(new Error("audio failed to load")));
                    }),
            );
            expect(duration).toBeGreaterThan(1.9);
            expect(duration).toBeLessThan(2.2);
            const download = page.getByRole("link", { name: "Download audio" });
            expect(await download.getAttribute("download")).toBe(`fieldlog-${firstEntryId}.m4a`);

            await page.getByRole("link", { name: "Edit", exact: true }).click();
            await page.getByLabel("Remove the audio clip").check();
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
            expect(await page.locator("audio").count()).toBe(0);
            await page.getByRole("link", { name: "Edit", exact: true }).click();
            expect(await page.getByLabel("Remove the audio clip").count()).toBe(0);
        } finally {
            await page.close();
        }
    });

    test("authenticated edit keeps, adds, or removes photos and changes or clears the location", async () => {
        // Minimal 1x1 PNG, which the page converts to a JPEG before upload.
        const samplePng = Buffer.from(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
            "base64",
        );
        const pngs = (count: number) =>
            Array.from({ length: count }, (_, index) => ({
                name: `sample-${index}.png`,
                mimeType: "image/png",
                buffer: samplePng,
            }));
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext({
            geolocation: { latitude: 61.4978, longitude: 23.761 },
            permissions: ["geolocation"],
        });
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes/${firstEntryId}/edit`);
            await page.getByText("Current photos", { exact: true }).waitFor();
            await page.getByText("60.12500°, 24.93750°").waitFor();
            await page.getByLabel("Keep this photo").uncheck();
            await page.getByRole("button", { name: "Remove location", exact: true }).click();
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
            expect(await page.locator(".attachment img").count()).toBe(0);
            expect(await page.getByText("60.12500°, 24.93750°").count()).toBe(0);

            // Three picked photos show as previews, and one of them can be dropped before saving.
            await page.getByRole("link", { name: "Edit", exact: true }).click();
            expect(await page.getByText("Current photos", { exact: true }).count()).toBe(0);
            await page.getByLabel("Add photos (optional)").setInputFiles(pngs(3));
            await page.getByText("Photos ready to upload.").waitFor();
            const previews = page.locator("[data-photo-previews] li");
            expect(await previews.count()).toBe(3);
            await previews.first().getByRole("button", { name: "Remove photo" }).click();
            expect(await previews.count()).toBe(2);
            await page.getByRole("button", { name: "Add current location", exact: true }).click();
            await page.getByText("61.49780°, 23.76100°").waitFor();
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
            await page.getByText("61.49780°, 23.76100°").waitFor();
            const saved = await photoSources(page);
            expect(saved).toHaveLength(2);
            for (const source of saved) {
                const photo = await page.request.get(`${owned.origin}${source}`);
                expect(photo.status()).toBe(200);
                expect([...(await photo.body()).subarray(0, 2)]).toEqual([0xff, 0xd8]);
            }

            // The lightbox opens the photo whose button was pressed.
            await page.getByRole("button", { name: "View full-size photo" }).nth(1).click();
            expect(await page.locator("[data-lightbox-img]").getAttribute("src")).toBe(saved[1]);
            await page.getByRole("button", { name: "Close", exact: true }).click();

            // Kept photos count against the limit, and new ones follow them.
            await page.getByRole("link", { name: "Edit", exact: true }).click();
            await page.getByText("Current photos", { exact: true }).waitFor();
            expect(await page.getByLabel("Keep this photo").count()).toBe(2);
            await page.getByLabel("Add photos (optional)").setInputFiles(pngs(3));
            await page.getByText("A note holds at most 4 different photos.").waitFor();
            expect(await previews.count()).toBe(0);
            await page.getByLabel("Add photos (optional)").setInputFiles(pngs(1));
            await page.getByText("Photos ready to upload.").waitFor();
            await page.locator("#note").fill("Moved to the lake shore.");
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
            await page.getByText("Moved to the lake shore.").waitFor();
            await page.getByText("61.49780°, 23.76100°").waitFor();
            const extended = await photoSources(page);
            expect(extended).toHaveLength(3);
            expect(extended.slice(0, 2)).toEqual(saved);
        } finally {
            await context.close();
        }
    });

    test("authenticated notes take tags as chips, show them, and filter the list by tag", async () => {
        await control(owned.origin, "/__test/reset");
        const page = await browser.newPage();
        try {
            await page.goto(`${owned.origin}/notes/new`);
            await page.locator("#title").fill("Heron at dawn");
            await page.getByLabel("Tags (optional)").fill("Birds, lake, birds");
            const chips = page.locator("[data-tag-chips] .tag");
            expect(await chips.allTextContents()).toEqual(["birds×", "lake×"]);
            await page.getByRole("button", { name: "Remove tag lake" }).click();
            expect(await page.getByLabel("Tags (optional)").inputValue()).toBe("birds");
            await page.getByLabel("Tags (optional)").fill("birds, shore");
            await page.getByRole("button", { name: "Save note", exact: true }).click();
            await page.waitForURL(new RegExp(`^${owned.origin}/notes/[0-9a-f-]+$`));
            expect(await page.locator("ul.tag-list > li.tag").allTextContents()).toEqual(["birds", "shore"]);

            // The edit form shows the saved tags as text and accepts too many tags only as an error.
            await page.getByRole("link", { name: "Edit", exact: true }).click();
            expect(await page.getByLabel("Tags (optional)").inputValue()).toBe("birds, shore");
            await page
                .getByLabel("Tags (optional)")
                .fill(Array.from({ length: 11 }, (_, index) => `tag${index}`).join(", "));
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.getByText("A note holds at most 10 tags.").waitFor();

            // The list offers the tags in use and narrows the notes to one of them.
            await page.goto(`${owned.origin}/notes`);
            await page.locator('select[name="tag"]').selectOption("shore");
            await page.waitForFunction(() => document.querySelectorAll(".note-title").length === 1);
            expect(await titles(page)).toEqual(["Heron at dawn"]);
            await page.locator('select[name="tag"]').selectOption("");
            await page.waitForFunction(() => document.querySelectorAll(".note-title").length > 1);
        } finally {
            await page.close();
        }
    });

    test("the Export menu downloads the notes as GeoJSON, GPX, and CSV", async () => {
        await control(owned.origin, "/__test/reset");
        const page = await browser.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            await page.getByText("Export", { exact: true }).click();
            for (const [name, file] of [
                ["GeoJSON for maps", "fieldlog-notes.geojson"],
                ["GPX for GPS devices", "fieldlog-notes.gpx"],
                ["CSV for spreadsheets", "fieldlog-notes.csv"],
            ]) {
                const [download] = await Promise.all([
                    page.waitForEvent("download"),
                    page.getByRole("link", { name }).click(),
                ]);
                expect(download.suggestedFilename()).toBe(file);
            }
            const csv = await page.evaluate(async () => (await fetch("/notes/export?format=csv")).text());
            expect(csv.split("\r\n")[0]).toBe(
                "id,observed_at,created_at,title,note,latitude,longitude,tags,photos,audio",
            );
            const geojson = await page.evaluate(async () => (await fetch("/notes/export?format=geojson")).json());
            expect(geojson.type).toBe("FeatureCollection");
            expect(geojson.features.length).toBeGreaterThan(0);
        } finally {
            await page.close();
        }
    });

    test("editing a note corrects its observation time and keeps it when untouched", async () => {
        await control(owned.origin, "/__test/reset");
        const page = await browser.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            await page.locator(".note-title").first().click();
            await page.waitForURL(new RegExp(`^${owned.origin}/notes/[0-9a-f-]+$`));
            const notePath = new URL(page.url()).pathname;
            await page.getByRole("link", { name: "Edit", exact: true }).click();
            const observed = page.getByLabel("Observed");
            const shown = await observed.inputValue();
            expect(shown).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/);
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}${notePath}`);
            await page.getByRole("link", { name: "Edit", exact: true }).click();
            expect(await observed.inputValue()).toBe(shown);

            await observed.fill("2020-05-06T07:08");
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}${notePath}`);
            await page.getByText("6 May 2020").first().waitFor();

            await page.getByRole("link", { name: "Edit", exact: true }).click();
            expect(await observed.inputValue()).toBe("2020-05-06T07:08");
            await observed.fill("1890-01-01T00:00");
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.getByText("The observation time must be after 1900 and not in the future.").waitFor();
            expect(await observed.getAttribute("aria-invalid")).toBe("true");
        } finally {
            await page.close();
        }
    });

    test("note dates follow the browser's time zone", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext({ timezoneId: "Pacific/Pago_Pago" });
        const page = await context.newPage();
        try {
            // The first page stores the zone. Later pages render 09:15 UTC as the previous evening.
            await page.goto(`${owned.origin}/notes`);
            const cookies = await context.cookies(owned.origin);
            expect(cookies.find((cookie) => cookie.name === "fieldlog-tz")?.value).toBe("Pacific/Pago_Pago");
            await page.reload();
            await page.locator('time[datetime="2026-10-03"]', { hasText: "3 Oct 2026" }).first().waitFor();
            await page.goto(`${owned.origin}/notes/${firstEntryId}`);
            await page.locator('time[datetime="2026-10-03"]', { hasText: "3 Oct 2026" }).waitFor();
        } finally {
            await context.close();
        }
    });

    test("note text survives an expired session and a stale form, and a saved note forgets it", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        const makeFormStale = () =>
            page.locator('input[name="csrf"]').evaluate((input) => {
                (input as HTMLInputElement).value = "stale";
            });
        const stalePost = (path: string) =>
            page.waitForResponse((res) => res.url().endsWith(path) && res.request().method() === "POST");
        try {
            const editPath = `/notes/${firstEntryId}/edit`;
            await page.goto(`${owned.origin}${editPath}`);
            await page.locator("#title").fill("Kept after sign-in");
            await page.locator("#note").fill("Typed before the session expired");
            await control(owned.origin, "/__test/expire-session");
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}/auth/login?return_to=${editPath}`);
            await control(owned.origin, "/__test/restore-session");
            await page.goto(`${owned.origin}${editPath}`);
            expect(await page.locator("#title").inputValue()).toBe("Kept after sign-in");
            expect(await page.locator("#note").inputValue()).toBe("Typed before the session expired");
            expect(await page.locator("#title-count").textContent()).toBe("18 / 120 characters");

            await makeFormStale();
            const staleEdit = stalePost("/edit");
            await page.getByRole("button", { name: "Save changes" }).click();
            expect((await staleEdit).status()).toBe(403);
            await page.locator('#edit-error[role="alert"]').waitFor();
            expect(await page.locator("#edit-error").textContent()).toBe(
                "This form expired. Check your text and submit it again.",
            );
            expect(await page.locator("#title").inputValue()).toBe("Kept after sign-in");

            await page.goto(`${owned.origin}/notes/new`);
            await page.locator("#title").fill("New after a stale form");
            await makeFormStale();
            const staleNew = stalePost("/notes/new");
            await page.getByRole("button", { name: "Save note", exact: true }).click();
            expect((await staleNew).status()).toBe(403);
            await page.locator('#new-note-error[role="alert"]').waitFor();
            expect(await page.locator("#title").inputValue()).toBe("New after a stale form");

            await page.getByRole("button", { name: "Save note", exact: true }).click();
            await page.waitForURL(/\/notes\/[0-9a-f-]{36}$/);
            await page.goto(`${owned.origin}/notes/new`);
            expect(await page.locator("#title").inputValue()).toBe("");
        } finally {
            await context.close();
        }
    });

    test("a note that could not be saved keeps its text on the form and in the browser", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        const notice = page.locator("[data-draft-notice]");
        const text = async () => [await page.locator("#title").inputValue(), await page.locator("#note").inputValue()];
        try {
            for (const [path, save] of [
                ["/notes/new", "Save note"],
                [`/notes/${firstEntryId}/edit`, "Save changes"],
            ] as const) {
                const typed = [`Typed on ${save}`, "Kept after a failed save"] as const;
                await page.goto(`${owned.origin}${path}`);
                await page.locator("#title").fill(typed[0]);
                await page.locator("#note").fill(typed[1]);
                await control(owned.origin, "/__test/fail-next-save", { kind: "quota" });
                await page.getByRole("button", { name: save, exact: true }).click();
                await page.getByRole("alert").getByText("Your account has reached its storage limit.").waitFor();
                expect(await text()).toEqual([...typed]);

                // Deleting another note frees space, and the text is still there afterwards.
                await page.goto(`${owned.origin}/notes`);
                await page.goto(`${owned.origin}${path}`);
                expect(await text()).toEqual([...typed]);
                expect(await notice.isVisible()).toBe(true);

                // A status page in place of the form does not count as saved either.
                await control(owned.origin, "/__test/fail-next-save", { kind: "unavailable" });
                await page.getByRole("button", { name: save, exact: true }).click();
                await page.getByRole("heading", { name: "Notebook unavailable" }).waitFor();
                await page.goto(`${owned.origin}/notes`);
                await page.goto(`${owned.origin}${path}`);
                expect(await text()).toEqual([...typed]);

                await page.getByRole("button", { name: save, exact: true }).click();
                await page.getByRole("heading", { name: typed[0] }).waitFor();
                expect(new URL(page.url()).hash).toBe("");
                expect(await page.evaluate(() => localStorage.length)).toBe(0);
            }
        } finally {
            await context.close();
        }
    });

    test("text written against an older version of a note is offered instead of put over the newer one", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        const offer = page.locator("[data-draft-offer]");
        const title = page.locator("#title");
        const editPath = `/notes/${firstEntryId}/edit`;
        const stored = () => page.evaluate(() => localStorage.length);
        try {
            await page.goto(`${owned.origin}${editPath}`);
            await title.fill("Typed before the session expired");
            await control(owned.origin, "/__test/expire-session");
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.waitForURL(`${owned.origin}/auth/login?return_to=${editPath}`);
            await control(owned.origin, `/__test/update/${firstEntryId}`, { title: "Edited on the phone" });
            await control(owned.origin, "/__test/restore-session");

            // The newer note stays in the form until the writer picks a version, also on a later visit.
            for (let visit = 0; visit < 2; visit += 1) {
                await page.goto(`${owned.origin}${editPath}`);
                expect(await title.inputValue()).toBe("Edited on the phone");
                expect(await offer.isVisible()).toBe(true);
                expect(await offer.getAttribute("role")).toBe("status");
            }
            await page.getByRole("button", { name: "Use my text" }).click();
            expect(await title.inputValue()).toBe("Typed before the session expired");
            expect(await offer.isHidden()).toBe(true);
            await page.getByRole("button", { name: "Discard them" }).click();
            expect(await title.inputValue()).toBe("Edited on the phone");
            expect(await stored()).toBe(0);

            // A draft that was never submitted is offered the same way, and can be dropped right there.
            await title.fill("Typed and left");
            await page.waitForFunction(() => localStorage.length > 0);
            await control(owned.origin, `/__test/update/${firstEntryId}`, { title: "Edited on the phone again" });
            await page.goto(`${owned.origin}${editPath}`);
            expect(await title.inputValue()).toBe("Edited on the phone again");
            await offer.getByRole("button", { name: "Discard it" }).click();
            expect(await offer.isHidden()).toBe(true);
            expect(await stored()).toBe(0);

            // The chosen text saves over the version it was compared with.
            await title.fill("Typed once more");
            await page.waitForFunction(() => localStorage.length > 0);
            await control(owned.origin, `/__test/update/${firstEntryId}`, { title: "Edited a third time" });
            await page.goto(`${owned.origin}${editPath}`);
            await page.getByRole("button", { name: "Use my text" }).click();
            await page.getByRole("button", { name: "Save changes" }).click();
            await page.getByRole("heading", { name: "Typed once more" }).waitFor();
            expect(await stored()).toBe(0);
        } finally {
            await context.close();
        }
    });

    test("authenticated note deletion confirms, supports cancel, removes the note, and stays off preview", async () => {
        const previewContext = await browser.newContext();
        const previewPage = await previewContext.newPage();
        try {
            await control(preview.origin, "/__test/reset");
            await previewPage.goto(`${preview.origin}/notes/${firstEntryId}`);
            expect(await previewPage.getByRole("link", { name: "Delete note" }).count()).toBe(0);
        } finally {
            await previewContext.close();
        }

        for (const javaScriptEnabled of [false, true]) {
            await control(owned.origin, "/__test/reset");
            const context = await browser.newContext({ javaScriptEnabled });
            const page = await context.newPage();
            try {
                await page.goto(`${owned.origin}/notes/${firstEntryId}`);
                await page.getByRole("link", { name: "Delete note" }).click();
                await page.waitForURL(`${owned.origin}/notes/${firstEntryId}/delete`);
                await page.getByRole("heading", { name: "Delete note" }).waitFor();
                await page.getByText("Moss after the rain").waitFor();
                await page.locator("button.button.danger").waitFor();

                await page.getByRole("link", { name: "Cancel" }).click();
                await page.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
                await page.getByRole("heading", { name: "Moss after the rain" }).waitFor();

                await page.getByRole("link", { name: "Delete note" }).click();
                await page.waitForURL(`${owned.origin}/notes/${firstEntryId}/delete`);
                await page.getByRole("button", { name: "Delete note" }).click();
                await page.waitForURL(`${owned.origin}/notes?deleted=${firstEntryId}`);
                await page.getByText("1 note", { exact: true }).waitFor();
                expect(await page.locator(`#note-${firstEntryId}`).count()).toBe(0);
                await page.getByText("Pine cone count").waitFor();

                // The banner names the deleted note and restores it.
                const banner = page.locator(".undo-banner");
                expect(await banner.getAttribute("role")).toBe("status");
                expect((await banner.textContent())?.replace(/\s+/g, " ").trim()).toBe(
                    "Deleted Moss after the rain Undo",
                );
                await banner.getByRole("button", { name: "Undo" }).click();
                await page.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
                await page.getByRole("heading", { name: "Moss after the rain" }).waitFor();

                // A reload of the banner page offers nothing once the note is back.
                await page.goto(`${owned.origin}/notes?deleted=${firstEntryId}`);
                await page.getByText("2 notes", { exact: true }).waitFor();
                expect(await page.locator(".undo-banner").count()).toBe(0);

                await page.goto(`${owned.origin}/notes/${firstEntryId}/delete`);
                await page.getByRole("button", { name: "Delete note" }).click();
                await page.waitForURL(`${owned.origin}/notes?deleted=${firstEntryId}`);
                // Other query strings still lead to the plain list.
                await page.goto(`${owned.origin}/notes?deleted=not-a-note`);
                await page.waitForURL(`${owned.origin}/notes`);

                const missingDetail = await page.goto(`${owned.origin}/notes/${firstEntryId}`);
                expect(missingDetail?.status()).toBe(404);
                await page.getByRole("heading", { name: "Note not found" }).waitFor();

                const missingDelete = await page.goto(`${owned.origin}/notes/${firstEntryId}/delete`);
                expect(missingDelete?.status()).toBe(404);
                await page.getByRole("heading", { name: "Note not found" }).waitFor();
            } finally {
                await context.close();
            }
        }
    });

    test("pagination surfaces htmx errors, recovers on retry, and deletion/session flows behave cleanly", async () => {
        await control(owned.origin, "/__test/reset", { count: "51" });
        const context = await browser.newContext();
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            expect(await page.locator(".note-card").count()).toBe(50);

            await control(owned.origin, "/__test/fail-next");
            const failedPage = page.waitForResponse(
                (res) => res.url() === `${owned.origin}/notes` && res.status() === 503,
            );
            await page.getByRole("button", { name: "Older notes" }).click();
            await failedPage;
            await page.locator("#search-error").waitFor({ state: "visible" });

            const okPage = page.waitForResponse((res) => res.url() === `${owned.origin}/notes` && res.status() === 200);
            await page.getByRole("button", { name: "Older notes" }).click();
            await okPage;
            // The older note is appended below the first page and takes keyboard focus.
            await page.getByText("51 notes", { exact: true }).waitFor();
            expect(await page.locator("#search-error").isVisible()).toBe(false);
            expect(await page.locator(".note-card").count()).toBe(51);
            await page.waitForFunction(
                () => document.activeElement?.textContent?.includes("Field observation 51") ?? false,
            );
            expect(await page.getByRole("button", { name: "Older notes" }).count()).toBe(0);
            expect(await page.getByRole("link", { name: "Back to newest" }).count()).toBe(0);
            // The month continues from the first page, so its heading appears once.
            expect(await page.locator(".note-section h2").count()).toBe(1);

            // A refresh keeps both pages.
            const refreshed = page.waitForResponse(
                (res) =>
                    res.url() === `${owned.origin}/notes` && res.request().postData()?.includes("count=51") === true,
            );
            await triggerPoll(page);
            expect((await refreshed).status()).toBe(204);
            expect(await page.locator(".note-card").count()).toBe(51);

            await page.getByRole("searchbox").fill("Field observation 01");
            await page.locator(".clear-search").waitFor();
            const cleared = page.waitForResponse(
                (res) => res.url() === `${owned.origin}/notes` && res.status() === 200,
            );
            await page.locator(".clear-search").click();
            await cleared;
            await page.locator(".clear-search").waitFor({ state: "detached" });
            expect(await page.getByRole("searchbox").inputValue()).toBe("");
            expect(await page.locator(".note-card").count()).toBe(50);

            await page.goto(`${owned.origin}/account`);
            expect(await page.locator('.app-nav a[href="/account"]').getAttribute("aria-current")).toBe("page");
            for (const deletionPath of ["/account/delete", "/account/delete/confirm", "/account/delete/status"]) {
                await page.goto(`${owned.origin}${deletionPath}`);
                expect(await page.locator(".preview-label").count()).toBe(0);
            }
            await page.goto(`${owned.origin}/account/delete/confirm`);
            await page.locator("button.button.danger").waitFor();

            await page.goto(`${owned.origin}/notes`);
            await control(owned.origin, "/__test/expire-session");
            await page.getByRole("searchbox").fill("Field");
            await page.waitForURL(`${owned.origin}/auth/login`);
            await page.goto(`${owned.origin}/notes`);
            expect(new URL(page.url()).pathname).toBe("/auth/login");
            await control(owned.origin, "/__test/restore-session");
        } finally {
            await context.close();
        }
    });

    test("older notes open as their own page without JavaScript", async () => {
        await control(owned.origin, "/__test/reset", { count: "51" });
        const context = await browser.newContext({ javaScriptEnabled: false });
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            await page.getByRole("button", { name: "Older notes" }).click();
            await page.getByText("Showing 1 older note", { exact: true }).waitFor();
            expect(await page.locator(".note-card").count()).toBe(1);
            expect(await page.locator(".note-section h2").count()).toBe(1);
            await page.getByRole("link", { name: "Back to newest" }).click();
            await page.waitForURL(`${owned.origin}/notes`);
            expect(await page.locator(".note-card").count()).toBe(50);
        } finally {
            await context.close();
        }
    });

    test("the signed-in list refreshes in place only when a note changed", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        const polled = () =>
            page.waitForResponse(
                (res) => res.url() === `${owned.origin}/notes` && res.request().postData()?.includes("since=") === true,
            );
        try {
            await page.goto(`${owned.origin}/notes`);
            expect(await page.locator("#note-search").getAttribute("data-poll-seconds")).toBe("30");
            await page.locator(".note-card").first().focus();

            let response = polled();
            await triggerPoll(page);
            expect((await response).status()).toBe(204);

            await control(owned.origin, "/__test/add", { title: "Arrived while open" });
            response = polled();
            await triggerPoll(page);
            expect((await response).status()).toBe(200);
            await page.getByText("Arrived while open", { exact: true }).waitFor();
            // The merge keeps focus on the card the reader was on.
            expect(await page.evaluate(() => document.activeElement?.classList.contains("note-card"))).toBe(true);

            response = polled();
            await triggerPoll(page);
            expect((await response).status()).toBe(204);
        } finally {
            await context.close();
        }
    });

    test("a list refresh that finds an expired session says so and stops, without leaving the page", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        const polls: (string | undefined)[] = [];
        page.on("request", (request) => {
            if (request.method() === "POST") polls.push(request.headers()["fieldlog-poll"]);
        });
        try {
            await page.clock.install();
            await page.goto(`${owned.origin}/notes`);
            await page.getByRole("searchbox").fill("Moss");
            await page.clock.runFor(1_000);
            await page.locator(".clear-search").waitFor();
            // Only refreshes carry the marker, so a search still counts as activity.
            expect(polls).toEqual([undefined]);

            await control(owned.origin, "/__test/expire-session");
            await page.clock.runFor(30_000);
            await page.getByText("Your session expired. Reload the page to sign in again.").waitFor();
            expect(new URL(page.url()).pathname).toBe("/notes");
            expect(await page.locator(".note-card").count()).toBe(1);
            expect(polls).toEqual([undefined, "1"]);

            await page.clock.runFor(90_000);
            await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
            await page.clock.runFor(1_000);
            expect(polls.length).toBe(2);
        } finally {
            await control(owned.origin, "/__test/restore-session");
            await context.close();
        }
    });

    test("skip link moves keyboard focus to #main and mobile viewports have no horizontal overflow", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            await page.keyboard.press("Tab");
            const skipFocused = await page.locator("a.skip-link").evaluate((el) => document.activeElement === el);
            expect(skipFocused).toBe(true);
            await page.keyboard.press("Enter");
            const mainFocused = await page.locator("main#main").evaluate((el) => document.activeElement === el);
            expect(mainFocused).toBe(true);

            for (const viewport of [
                { width: 390, height: 844 },
                { width: 320, height: 568 },
            ]) {
                await page.setViewportSize(viewport);
                for (const path of [
                    "/",
                    "/fi/",
                    "/terms/",
                    "/fi/terms/",
                    "/notes",
                    `/notes/${firstEntryId}`,
                    `/notes/${firstEntryId}/edit`,
                    `/notes/${firstEntryId}/delete`,
                    "/account",
                ]) {
                    await page.goto(`${owned.origin}${path}`);
                    const overflow = await page.evaluate(
                        () => document.documentElement.scrollWidth - window.innerWidth,
                    );
                    expect(overflow).toBeLessThanOrEqual(1);
                }
            }
        } finally {
            await context.close();
        }
    });

    test("Finnish localization covers static site, notebook auto-detection, fallback, switching, and error pages", async () => {
        await control(owned.origin, "/__test/reset");

        // Static site English <-> Finnish navigation and redirects.
        const siteContext = await browser.newContext();
        const sitePage = await siteContext.newPage();
        try {
            for (const redirectPath of ["/fi", "/fi/privacy", "/fi/terms", "/fi/support"]) {
                const response = await sitePage.goto(`${preview.origin}${redirectPath}`);
                expect(response?.status()).toBe(200);
                expect(new URL(sitePage.url()).pathname).toBe(`${redirectPath}/`);
                expect(await sitePage.locator("html").getAttribute("lang")).toBe("fi");
            }
            await sitePage.goto(`${preview.origin}/`);
            expect(await sitePage.locator("header.masthead .lang-picker .lang-option").allTextContents()).toEqual([
                "FI",
                "EN",
            ]);
            expect(await sitePage.locator("header.masthead .lang-picker [aria-current='true']").textContent()).toBe(
                "EN",
            );
            await sitePage.locator("header.masthead .lang-picker a.lang-option").click();
            await sitePage.waitForURL(`${preview.origin}/fi/`);
            expect(await sitePage.locator("html").getAttribute("lang")).toBe("fi");
            expect(await sitePage.locator("header.masthead .lang-picker [aria-current='true']").textContent()).toBe(
                "FI",
            );
            await sitePage.getByText("Paikallinen kehitystila").waitFor();
            await sitePage.locator("header.masthead .lang-picker a.lang-option").click();
            await sitePage.waitForURL(`${preview.origin}/`);
            expect(await sitePage.locator("html").getAttribute("lang")).toBe("en");
        } finally {
            await siteContext.close();
        }

        // Unsupported locale falls back to English.
        const fallbackContext = await browser.newContext({ locale: "de-DE" });
        const fallbackPage = await fallbackContext.newPage();
        try {
            await fallbackPage.goto(`${owned.origin}/notes`);
            expect(await fallbackPage.locator("html").getAttribute("lang")).toBe("en");
            await fallbackPage.getByRole("heading", { name: "Your notes" }).waitFor();
        } finally {
            await fallbackContext.close();
        }

        // Finnish browser locale renders Finnish UI, dates, decimal commas, plurals, and styled errors,
        // and explicit switching works with and without JavaScript without query parameters.
        for (const javaScriptEnabled of [false, true]) {
            await control(owned.origin, "/__test/reset");
            const fiContext = await browser.newContext({ locale: "fi-FI", javaScriptEnabled });
            const fiPage = await fiContext.newPage();
            try {
                await fiPage.goto(`${owned.origin}/notes`);
                expect(await fiPage.locator("html").getAttribute("lang")).toBe("fi");
                await fiPage.getByRole("heading", { name: "Merkintäsi" }).waitFor();
                await fiPage.getByText("2 merkintää", { exact: true }).waitFor();
                await fiPage.getByText("4.10.2026").first().waitFor();
                // User-entered note titles remain untranslated.
                await fiPage.getByText("Moss after the rain").waitFor();

                await fiPage.goto(`${owned.origin}/notes/${firstEntryId}`);
                await fiPage.getByText("60,12500°, 24,93750°").waitFor();
                await fiPage.getByText("Tallennetut koordinaatit").waitFor();

                // Localized validation error on edit page.
                await fiPage.getByRole("link", { name: "Muokkaa", exact: true }).click();
                await fiPage.locator("#title").fill("   ");
                await fiPage.getByRole("button", { name: "Tallenna muutokset" }).click();
                await fiPage.getByText("Anna otsikko.").waitFor();
                await fiPage.getByText("/ 120 merkkiä").waitFor();

                // Localized delete confirmation page.
                await fiPage.goto(`${owned.origin}/notes/${firstEntryId}`);
                await fiPage.getByRole("link", { name: "Poista merkintä" }).click();
                await fiPage.waitForURL(`${owned.origin}/notes/${firstEntryId}/delete`);
                await fiPage.getByRole("heading", { name: "Poista merkintä" }).waitFor();
                await fiPage.getByRole("button", { name: "Poista merkintä" }).waitFor();
                await fiPage.getByText("Voit perua poiston 10 minuutin ajan.", { exact: false }).waitFor();

                // Styled localized feedback pages preserve status codes and render Finnish copy.
                const notFound = await fiPage.goto(`${owned.origin}/notes/01990000-0000-7000-8000-000000000099`);
                expect(notFound?.status()).toBe(404);
                await fiPage.getByRole("heading", { name: "Merkintää ei löytynyt" }).waitFor();

                const missingStatus = await fiPage.goto(`${owned.origin}/account/delete/status-missing`);
                expect(missingStatus?.status()).toBe(404);
                await fiPage.getByRole("heading", { name: "Poiston tilaa ei löytynyt" }).waitFor();

                // Explicit language switch via POST /language keeps URLs query-free.
                await fiPage.goto(`${owned.origin}/notes/${firstEntryId}`);
                expect(await fiPage.locator("form.lang-switch button.lang-option").allTextContents()).toEqual([
                    "FI",
                    "EN",
                ]);
                expect(
                    await fiPage
                        .locator("form.lang-switch button.lang-option[value='fi']")
                        .getAttribute("aria-pressed"),
                ).toBe("true");
                await fiPage.locator("form.lang-switch button.lang-option[value='en']").click();
                await fiPage.waitForURL(`${owned.origin}/notes/${firstEntryId}`);
                expect(new URL(fiPage.url()).search).toBe("");
                expect(await fiPage.locator("html").getAttribute("lang")).toBe("en");
                expect(
                    await fiPage
                        .locator("form.lang-switch button.lang-option[value='en']")
                        .getAttribute("aria-pressed"),
                ).toBe("true");
                await fiPage.getByText("60.12500°, 24.93750°").waitFor();
            } finally {
                await fiContext.close();
            }
        }
    });

    test("dark mode applies dark theme tokens and Finnish mobile viewports avoid horizontal overflow", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext({
            locale: "fi-FI",
            colorScheme: "dark",
            viewport: { width: 320, height: 568 },
        });
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
            expect(bg).toBe("rgb(16, 28, 26)");
            expect(await page.locator("html").getAttribute("data-theme")).toBeNull();

            const toggle = page.locator("[data-theme-toggle]");
            await toggle.waitFor();
            expect(await toggle.getAttribute("aria-label")).toBe("Vaihda vaaleaan teemaan");

            // Toggle from system dark mode to explicit light mode and verify persistence across reload and pages.
            await toggle.click();
            expect(await page.locator("html").getAttribute("data-theme")).toBe("light");
            expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe(
                "rgb(248, 248, 239)",
            );
            expect(await toggle.getAttribute("aria-label")).toBe("Vaihda tummaan teemaan");
            expect(await page.evaluate(() => localStorage.getItem("fieldlog-theme"))).toBe("light");

            await page.reload();
            expect(await page.locator("html").getAttribute("data-theme")).toBe("light");
            expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe(
                "rgb(248, 248, 239)",
            );

            await page.goto(`${owned.origin}/`);
            expect(await page.locator("html").getAttribute("data-theme")).toBe("light");
            expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe(
                "rgb(248, 248, 239)",
            );
            expect(await page.locator("[data-theme-toggle]").getAttribute("aria-label")).toBe("Switch to dark theme");

            // Toggle back to dark mode and verify it persists on the app shell too.
            await page.locator("[data-theme-toggle]").click();
            expect(await page.locator("html").getAttribute("data-theme")).toBe("dark");
            expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe("rgb(16, 28, 26)");
            expect(await page.evaluate(() => localStorage.getItem("fieldlog-theme"))).toBe("dark");

            for (const path of [
                "/fi/",
                "/fi/privacy/",
                "/notes",
                "/notes/new",
                `/notes/${firstEntryId}`,
                `/notes/${firstEntryId}/edit`,
                `/notes/${firstEntryId}/delete`,
                "/account",
                "/account/delete",
            ]) {
                await page.goto(`${owned.origin}${path}`);
                const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
                expect(overflow).toBeLessThanOrEqual(1);
            }
        } finally {
            await context.close();
        }
    });

    test("mobile headers pair brand with controls on the first row and keep compact height", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext({
            viewport: { width: 430, height: 932 },
        });
        const page = await context.newPage();
        try {
            for (const [path, headerSelector, brandSelector, navSelector] of [
                ["/", "header.masthead", ".wordmark", "nav.site-nav"],
                ["/notes", "header.app-header", ".brand", "nav.app-nav"],
            ] as const) {
                await page.goto(`${owned.origin}${path}`);
                const layout = await page.evaluate(
                    ({ headerSel, brandSel, navSel }) => {
                        const header = document.querySelector(headerSel)?.getBoundingClientRect();
                        const brand = document.querySelector(brandSel)?.getBoundingClientRect();
                        const controls = document.querySelector(".nav-controls")?.getBoundingClientRect();
                        const nav = document.querySelector(navSel)?.getBoundingClientRect();
                        return {
                            headerHeight: header?.height ?? 0,
                            brandTop: brand?.top ?? 0,
                            brandBottom: brand?.bottom ?? 0,
                            controlsTop: controls?.top ?? 0,
                            controlsBottom: controls?.bottom ?? 0,
                            navTop: nav?.top ?? 0,
                            overflow: document.documentElement.scrollWidth - window.innerWidth,
                        };
                    },
                    { headerSel: headerSelector, brandSel: brandSelector, navSel: navSelector },
                );
                expect(layout.overflow).toBeLessThanOrEqual(1);
                // Brand and language/theme controls share row 1, above the nav links row.
                expect(Math.abs(layout.brandTop - layout.controlsTop)).toBeLessThan(12);
                expect(layout.navTop).toBeGreaterThanOrEqual(Math.min(layout.brandBottom, layout.controlsBottom) - 2);
                expect(layout.headerHeight).toBeLessThan(120);
            }
        } finally {
            await context.close();
        }
    });

    test("the notes map shows located notes, contacts the tile host only there, and lists them without JavaScript", async () => {
        await control(owned.origin, "/__test/reset");
        await control(owned.origin, "/__test/add", { title: "Heron <b>by</b> the lake", located: "true" });
        const context = await browser.newContext();
        const page = await context.newPage();
        const tileRequests: string[] = [];
        // Tiles come from a stand-in, so the test never reaches the real tile server.
        await context.route("https://tile.openstreetmap.org/**", async (route) => {
            tileRequests.push(route.request().url());
            await route.fulfill({ status: 404, body: "" });
        });
        try {
            await page.goto(`${owned.origin}/notes`);
            await page.goto(`${owned.origin}/notes/${firstEntryId}`);
            expect(tileRequests).toEqual([]);

            await page.getByRole("link", { name: "Show on map" }).click();
            await page.waitForURL(`${owned.origin}/notes/map?note=${firstEntryId}`);
            await page.locator("#notes-map[data-ready='true']").waitFor();
            const response = await page.goto(page.url());
            expect(response?.headers()["content-security-policy"]).toContain(
                "img-src 'self' blob: https://tile.openstreetmap.org",
            );
            await page.locator("#notes-map[data-ready='true']").waitFor();
            await page.getByRole("heading", { name: "Notes on the map" }).waitFor();
            expect(await page.getByRole("region", { name: "Map of notes" }).isVisible()).toBe(true);
            expect(await page.locator(".leaflet-interactive").count()).toBe(2);
            // The focused note's popup is open, and titles stay text.
            const popup = page.locator(".leaflet-popup-content");
            await popup.getByRole("link", { name: "Moss after the rain" }).waitFor();
            expect(await page.locator(".leaflet-popup-content b").count()).toBe(0);
            await page.locator(".leaflet-container a[href='https://www.openstreetmap.org/copyright']").waitFor();
            await page.waitForFunction(() => document.querySelectorAll(".leaflet-tile").length > 0);
            expect(tileRequests.length).toBeGreaterThan(0);
            expect(await page.locator(".map-list li").count()).toBe(2);
            expect(await page.locator(".map-list li").first().getByRole("link").textContent()).toBe(
                "Heron <b>by</b> the lake",
            );
            await page
                .locator(".map-list li")
                .filter({ hasText: "Moss after the rain" })
                .getByText("60.12500")
                .waitFor();
        } finally {
            await context.close();
        }

        const noScript = await browser.newContext({ javaScriptEnabled: false, locale: "fi-FI" });
        const fiPage = await noScript.newPage();
        try {
            await fiPage.goto(`${owned.origin}/notes`);
            await fiPage.getByRole("link", { name: "Kartta" }).click();
            await fiPage.getByRole("heading", { name: "Merkinnät kartalla" }).waitFor();
            expect(await fiPage.locator("#notes-map").isHidden()).toBe(true);
            expect(await fiPage.locator(".map-list li").count()).toBe(2);
            await control(owned.origin, "/__test/empty");
            await fiPage.reload();
            await fiPage.getByText("Yhdellekään merkinnälle ei ole vielä tallennettu sijaintia.").waitFor();
        } finally {
            await noScript.close();
        }

        const previewPage = await browser.newPage();
        try {
            await previewPage.route("https://tile.openstreetmap.org/**", (route) =>
                route.fulfill({ status: 404, body: "" }),
            );
            await previewPage.goto(`${preview.origin}/notes/map`);
            await previewPage.getByRole("heading", { name: "Notes on the map" }).waitFor();
            expect(await previewPage.getByRole("link", { name: "Account" }).count()).toBe(0);
        } finally {
            await previewPage.close();
        }
    });

    test("note forms keep unsaved text in the browser until it is saved or discarded", async () => {
        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext();
        const page = await context.newPage();
        const notice = page.locator("[data-draft-notice]");
        const stored = () =>
            page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith("fieldlog-draft:")));
        try {
            await page.goto(`${owned.origin}/notes/new`);
            expect(await notice.isHidden()).toBe(true);
            await page.locator("#title").fill("Unsent heron");
            await page.locator("#note").fill("Seen at dusk");
            await page.waitForFunction(() => localStorage.length > 0);
            expect(await stored()).toEqual(["fieldlog-draft:fixture:/notes/new"]);

            // Leaving and coming back restores the text, with a way to drop it.
            await page.goto(`${owned.origin}/notes`);
            await page.goto(`${owned.origin}/notes/new`);
            expect(await page.locator("#title").inputValue()).toBe("Unsent heron");
            expect(await page.locator("#note").inputValue()).toBe("Seen at dusk");
            expect(await notice.isVisible()).toBe(true);
            expect(await notice.getAttribute("role")).toBe("status");
            expect(await page.locator("#title-count").textContent()).toBe("12 / 120 characters");
            await page.getByRole("button", { name: "Discard them" }).click();
            expect(await page.locator("#title").inputValue()).toBe("");
            expect(await notice.isHidden()).toBe(true);
            expect(await page.evaluate(() => document.activeElement?.id)).toBe("title");
            expect(await stored()).toEqual([]);
            await page.reload();
            expect(await page.locator("#title").inputValue()).toBe("");

            // A saved note leaves no draft behind.
            await page.locator("#title").fill("Saved heron");
            await page.waitForFunction(() => localStorage.length > 0);
            await page.getByRole("button", { name: "Save note" }).click();
            await page.getByRole("heading", { name: "Saved heron" }).waitFor();
            expect(await stored()).toEqual([]);

            // An edit draft comes back by itself only while the note keeps the revision it was typed against.
            await page.goto(`${owned.origin}/notes/${firstEntryId}/edit`);
            await page.locator("#title").fill("Moss, edited offline");
            await page.waitForFunction(() => localStorage.length > 0);
            await page.goto(`${owned.origin}/notes/${firstEntryId}/edit`);
            expect(await page.locator("#title").inputValue()).toBe("Moss, edited offline");
            expect(await notice.isVisible()).toBe(true);
            await control(owned.origin, `/__test/update/${firstEntryId}`, { title: "Moss changed elsewhere" });
            await page.goto(`${owned.origin}/notes/${firstEntryId}/edit`);
            expect(await page.locator("#title").inputValue()).toBe("Moss changed elsewhere");
            expect(await notice.isHidden()).toBe(true);
            await page.getByRole("button", { name: "Discard it" }).click();
            expect(await stored()).toEqual([]);

            // Week-old drafts are forgotten when any note form opens.
            await page.evaluate(() =>
                localStorage.setItem(
                    "fieldlog-draft:fixture:/notes/new",
                    JSON.stringify({ revision: "", savedAt: Date.now() - 8 * 24 * 60 * 60 * 1000, title: "Stale" }),
                ),
            );
            await page.goto(`${owned.origin}/notes/new`);
            expect(await page.locator("#title").inputValue()).toBe("");
            expect(await stored()).toEqual([]);
        } finally {
            await context.close();
        }
    });

    test("authenticated new note supports photo preparation, browser geolocation, validation, and no-JS fallback", async () => {
        // Minimal 1x1 PNG to verify client-side canvas conversion to a clean JPEG.
        const samplePng = Buffer.from(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
            "base64",
        );

        await control(owned.origin, "/__test/reset");
        const context = await browser.newContext({
            geolocation: { latitude: 60.1699, longitude: 24.9384 },
            permissions: ["geolocation"],
        });
        const page = await context.newPage();
        try {
            await page.goto(`${owned.origin}/notes`);
            await page.getByRole("link", { name: "New note", exact: true }).click();
            await page.waitForURL(`${owned.origin}/notes/new`);
            // Each rendered form carries its own key, so a repeated submit saves one note.
            const requestId = page.locator('input[type="hidden"][name="request_id"]');
            expect(await requestId.inputValue()).toMatch(
                /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$/,
            );

            // Validation error preserves draft text and coordinates.
            await page.locator("#title").fill("   ");
            await page.locator("#note").fill("Wet trail after rain.");
            await page.getByRole("button", { name: "Add current location", exact: true }).click();
            await page.getByText("60.16990°, 24.93840°").waitFor();
            await page.getByRole("button", { name: "Save note", exact: true }).click();
            await page.getByText("Title is required.").waitFor();
            expect(await page.locator("#note").inputValue()).toBe("Wet trail after rain.");
            await page.getByText("60.16990°, 24.93840°").waitFor();

            expect(await page.locator("#photo").getAttribute("aria-describedby")).toBe("photo-status");
            expect(await page.locator("#photo-status").textContent()).toBe(
                await page.locator("#photo").getAttribute("data-hint-label"),
            );

            // The keyboard shortcut cannot submit while the photo is still being prepared.
            await page.evaluate(() => {
                const decode = window.createImageBitmap.bind(window);
                const held = new Promise<void>((release) => {
                    (window as unknown as { releasePhoto: () => void }).releasePhoto = release;
                });
                window.createImageBitmap = (async (...args: Parameters<typeof createImageBitmap>) => {
                    await held;
                    return decode(...args);
                }) as typeof createImageBitmap;
            });
            let posts = 0;
            page.on("request", (request) => {
                if (request.method() === "POST" && request.url().endsWith("/notes/new")) posts += 1;
            });
            await page.locator("#title").fill("Held until ready");
            await page.locator("#photo").setInputFiles({ name: "slow.png", mimeType: "image/png", buffer: samplePng });
            await page.getByText("Preparing photos").waitFor();
            await page.locator("#title").press("Control+Enter");
            await page.waitForTimeout(300);
            expect(posts).toBe(0);
            await page.evaluate(() => (window as unknown as { releasePhoto: () => void }).releasePhoto());
            await page.locator("[data-photo-previews] li").waitFor();
            await page.getByRole("button", { name: "Remove photo" }).click();
            await page.locator("#title").fill("   ");

            // Selecting a PNG converts it to JPEG in-browser and displays a preview.
            await page.locator("#photo").setInputFiles({
                name: "trail.png",
                mimeType: "image/png",
                buffer: samplePng,
            });
            await page.getByText("Photos ready to upload.").waitFor();
            await page.locator("[data-photo-previews]").waitFor({ state: "visible" });
            await page.locator("#title").fill("Birch grove");
            await page.getByRole("button", { name: "Save note", exact: true }).click();

            await page.waitForURL(new RegExp(`^${owned.origin}/notes/[0-9a-f-]+$`));
            await page.waitForLoadState("load");
            await page.getByRole("heading", { name: "Birch grove" }).waitFor();
            await page.getByText("Wet trail after rain.").waitFor();
            await page.getByText("60.16990°, 24.93840°").waitFor();
            const photoLoaded = await page
                .locator(".attachment img")
                .evaluate((el) => (el as HTMLImageElement).complete && (el as HTMLImageElement).naturalWidth === 1);
            expect(photoLoaded).toBe(true);
        } finally {
            await context.close();
        }

        // Preview mode must never offer a New note button.
        const previewCtx = await browser.newContext();
        const previewPage = await previewCtx.newPage();
        try {
            await previewPage.goto(`${preview.origin}/notes`);
            expect(await previewPage.locator('a[href="/notes/new"]').count()).toBe(0);
        } finally {
            await previewCtx.close();
        }

        // No-JS fallback still creates a text note cleanly.
        const noJs = await browser.newContext({ javaScriptEnabled: false });
        const noJsPage = await noJs.newPage();
        try {
            await noJsPage.goto(`${owned.origin}/notes/new`);
            expect(await noJsPage.locator("[data-location-control]").isVisible()).toBe(false);
            await noJsPage.locator("#title").fill("Plain fallback note");
            await noJsPage.locator("#note").fill("Saved without JavaScript.");
            await noJsPage.getByRole("button", { name: "Save note", exact: true }).click();
            await noJsPage.waitForURL(new RegExp(`^${owned.origin}/notes/[0-9a-f-]+#saved$`));
            await noJsPage.getByRole("heading", { name: "Plain fallback note" }).waitFor();
        } finally {
            await noJs.close();
        }
    });
});
