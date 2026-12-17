// Shared Playwright browser launch and local TLS pin helpers for web UI and sign-in suites.
import { createHash, X509Certificate } from "node:crypto";
import { isIP } from "node:net";
import { connect } from "node:tls";
import { chromium, type Browser } from "playwright-core";

export function sanitizedBrowserEnv(env: Record<string, string | undefined> = process.env): Record<string, string> {
    const clean: Record<string, string> = {};
    for (const [key, value] of Object.entries(env)) {
        if (value !== undefined && !/^(FIELDLOG_|PG|OIDC_|WEB_OIDC_|WEB_SESSION_|DATABASE_URL$)/.test(key)) {
            clean[key] = value;
        }
    }
    return clean;
}

export async function certificatePin(
    host: string,
    port: number,
    servername: string,
    ca: Buffer | string,
): Promise<string> {
    const socket = connect(isIP(servername) ? { host, port, ca } : { host, port, servername, ca });
    try {
        await new Promise<void>((resolve, reject) => {
            socket.once("secureConnect", resolve).once("error", reject);
        });
        const key = new X509Certificate(socket.getPeerCertificate().raw).publicKey;
        return createHash("sha256")
            .update(key.export({ format: "der", type: "spki" }))
            .digest("base64");
    } finally {
        socket.destroy();
    }
}

export async function launchBrowser(pins: readonly string[] = []): Promise<Browser> {
    const args = pins.length > 0 ? [`--ignore-certificate-errors-spki-list=${pins.join(",")}`] : [];
    return chromium.launch({
        channel: "chrome",
        env: sanitizedBrowserEnv(),
        args,
    });
}
