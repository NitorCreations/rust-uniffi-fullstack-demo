// Local Bun HTTP + WebSocket server for Fieldlog Theme Studio with file-watch hot reload
// and one-click save & sync back to theme/tokens.json and all platform targets.
import type { ServerWebSocket } from "bun";
import { readFileSync, watch, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { syncTheme } from "./sync-theme.ts";
import { loadTokensFile, parseTokens } from "./theme-tokens.ts";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const previewDir = resolve(repoRoot, "theme/preview");
const tokensPath = resolve(repoRoot, "theme/tokens.json");

export interface PreviewServerHandle {
    url: string;
    stop: () => void;
}

export function startThemePreviewServer(port = 4173): PreviewServerHandle {
    const clients = new Set<ServerWebSocket<undefined>>();
    let suppressWatchUntil = 0;

    const server = Bun.serve<undefined>({
        port,
        hostname: "127.0.0.1",
        fetch(req, srv) {
            const url = new URL(req.url);

            if (url.pathname === "/ws") {
                if (srv.upgrade(req, { data: undefined })) {
                    return undefined;
                }
                return new Response("WebSocket upgrade failed", { status: 400 });
            }

            if (url.pathname === "/api/tokens" && req.method === "GET") {
                try {
                    const tokens = loadTokensFile(repoRoot);
                    return Response.json(tokens);
                } catch (err) {
                    return Response.json({ error: err instanceof Error ? err.message : String(err) }, { status: 500 });
                }
            }

            if (url.pathname === "/api/tokens" && req.method === "POST") {
                return req
                    .json()
                    .then((body) => {
                        const validated = parseTokens(body);
                        suppressWatchUntil = Date.now() + 500;
                        writeFileSync(tokensPath, `${JSON.stringify(validated, null, 2)}\n`, "utf8");
                        const { changed } = syncTheme(false);
                        return Response.json({ ok: true, changed });
                    })
                    .catch((err) =>
                        Response.json({ error: err instanceof Error ? err.message : String(err) }, { status: 400 }),
                    );
            }

            if (url.pathname === "/" || url.pathname === "/index.html") {
                return new Response(readFileSync(resolve(previewDir, "index.html"), "utf8"), {
                    headers: { "Content-Type": "text/html; charset=utf-8" },
                });
            }

            if (url.pathname === "/studio.css") {
                return new Response(readFileSync(resolve(previewDir, "studio.css"), "utf8"), {
                    headers: { "Content-Type": "text/css; charset=utf-8" },
                });
            }

            if (url.pathname === "/studio.js") {
                return new Response(readFileSync(resolve(previewDir, "studio.js"), "utf8"), {
                    headers: { "Content-Type": "text/javascript; charset=utf-8" },
                });
            }

            if (url.pathname === "/favicon.ico") {
                return new Response(null, { status: 204 });
            }

            return new Response("Not found", { status: 404 });
        },
        websocket: {
            open(ws) {
                clients.add(ws);
            },
            close(ws) {
                clients.delete(ws);
            },
            message() {
                // Client does not need to send WS frames.
            },
        },
    });

    const watcher = watch(tokensPath, () => {
        if (Date.now() < suppressWatchUntil) return;
        try {
            const tokens = loadTokensFile(repoRoot);
            const payload = JSON.stringify({ type: "tokens-updated", tokens });
            for (const ws of clients) {
                ws.send(payload);
            }
        } catch {
            // Wait until the file finishes saving valid JSON.
        }
    });

    return {
        url: `http://127.0.0.1:${server.port}`,
        stop() {
            watcher.close();
            void server.stop(true);
        },
    };
}

if (import.meta.main) {
    let port = 4173;
    const args = process.argv.slice(2);
    for (let i = 0; i < args.length; i += 1) {
        if (args[i] === "-p" || args[i] === "--port") {
            const next = Number.parseInt(args[i + 1] ?? "", 10);
            if (!Number.isNaN(next) && next >= 0) {
                port = next;
                i += 1;
            }
        } else if (args[i] === "-h" || args[i] === "--help") {
            console.log("Usage: bun scripts/theme-preview.ts [-p|--port <port>]");
            process.exit(0);
        }
    }

    const handle = startThemePreviewServer(port);
    console.log(`Fieldlog Theme Studio running at ${handle.url}`);
    console.log("Watching theme/tokens.json for hot-reload. Press Ctrl+C to stop.");
}
