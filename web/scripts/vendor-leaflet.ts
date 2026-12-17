/**
 * Copies the pinned Leaflet build into `static/` for the notes map.
 * The map draws vector markers, so Leaflet's PNG icons stay out of the bundle.
 * The source map comment goes too, since the notebook serves no source maps.
 * Files get LF line endings, as the repository's line ending checks expect.
 */
async function vendorLeaflet(): Promise<void> {
    const web = new URL("../", import.meta.url);
    const packageRoot = new URL("node_modules/leaflet/", web);

    const [script, stylesheet, license] = await Promise.all([
        Bun.file(new URL("dist/leaflet.js", packageRoot)).text(),
        Bun.file(new URL("dist/leaflet.css", packageRoot)).text(),
        Bun.file(new URL("LICENSE", packageRoot)).text(),
    ]);

    await Promise.all([
        Bun.write(new URL("static/leaflet.js", web), withoutSourceMap(withLineFeeds(script))),
        Bun.write(new URL("static/leaflet.css", web), withLineFeeds(stylesheet)),
        Bun.write(new URL("static/leaflet-LICENSE.txt", web), withLineFeeds(license)),
    ]);
}

/** Drops a trailing `//# sourceMappingURL=` comment and ends the file with a newline. */
export function withoutSourceMap(script: string): string {
    return `${script.replace(/\n?\/\/# sourceMappingURL=\S+\s*$/u, "").trimEnd()}\n`;
}

/** Converts CRLF line endings to LF. */
export function withLineFeeds(text: string): string {
    return text.replaceAll("\r\n", "\n");
}

if (import.meta.main) {
    await vendorLeaflet();
}
