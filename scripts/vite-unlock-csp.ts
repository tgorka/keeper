/**
 * Strict Content-Security-Policy for the standalone unlock window (`unlock.html`, Story 2.5,
 * `E02-REQ-23..25`, `INV-3`, `INV-7`).
 *
 * Written as a `<meta>` into the BUILT `unlock.html` only (matching `scripts/vite-journey-csp.ts`):
 * - scripts: `'self'` plus the sha256 of the page's inline `prefers-color-scheme` script only;
 * - styles: `'self'` and inline styles only;
 * - connect: `'self'`, `ipc:`, `http://ipc.localhost` — zero external network origins;
 * - zero frames, objects, workers, media, forms, or `<base>`.
 */
import { createHash } from "node:crypto";
import { basename } from "node:path";

/** The built document this applies to. */
export const UNLOCK_HTML = "unlock.html";

/** The sha256 (base64) of every inline `<script>` of `html` (without a `src`). */
function inlineScriptHashes(html: string): string[] {
  const hashes: string[] = [];
  for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)) {
    const attributes = match[1] ?? "";
    if (/\bsrc\s*=/i.test(attributes)) continue;
    hashes.push(
      createHash("sha256")
        .update(match[2] ?? "", "utf8")
        .digest("base64"),
    );
  }
  return hashes;
}

/** The policy for `unlock.html`, given the sha256 hashes of its inline scripts. */
export function unlockCsp(scriptHashes: readonly string[]): string {
  const hashes = scriptHashes.map((hash) => `'sha256-${hash}'`);
  return [
    "default-src 'none'",
    ["script-src", "'self'", ...hashes].join(" "),
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self'",
    "font-src 'self' data:",
    "connect-src 'self' ipc: http://ipc.localhost",
    "object-src 'none'",
    "frame-src 'none'",
    "worker-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
  ].join("; ");
}

/** `html` with the unlock CSP `<meta>` injected immediately after `<meta charset>`. */
export function withUnlockCsp(html: string): string {
  const policy = unlockCsp(inlineScriptHashes(html)).replace(/"/g, "&quot;");
  const meta = `<meta http-equiv="Content-Security-Policy" content="${policy}" />`;
  const charset = /<meta\s+charset=[^>]*>/i;
  if (charset.test(html)) return html.replace(charset, (tag) => `${tag}\n    ${meta}`);
  return html.replace(/<head(\s[^>]*)?>/i, (head) => `${head}\n    ${meta}`);
}

/** Vite plugin: production build of `unlock.html` only. */
export function unlockCspPlugin() {
  return {
    name: "keeper-unlock-csp",
    apply: "build" as const,
    transformIndexHtml: {
      order: "post" as const,
      handler: (html: string, context: { filename: string }) =>
        basename(context.filename) === UNLOCK_HTML ? withUnlockCsp(html) : html,
    },
  };
}
