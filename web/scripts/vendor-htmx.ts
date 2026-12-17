async function vendorHtmx(): Promise<void> {
    const web = new URL("../", import.meta.url);
    const packageRoot = new URL("node_modules/htmx.org/", web);

    const [script, license] = await Promise.all([
        Bun.file(new URL("dist/htmx.min.js", packageRoot)).bytes(),
        Bun.file(new URL("LICENSE", packageRoot)).bytes(),
    ]);

    await Promise.all([
        Bun.write(new URL("static/htmx.min.js", web), script),
        Bun.write(new URL("static/htmx-LICENSE.txt", web), license),
    ]);
}

await vendorHtmx();
