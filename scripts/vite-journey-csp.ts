/**
 * A strict Content-Security-Policy for the detached journey window's document (journey E02 S4
 * security review, M6). keeper's app sets no CSP (`tauri.conf.json` `security.csp: null`); the
 * journey window shows files from a drive, so its page gets one of its own, as a `<meta>` written
 * into the BUILT `journey.html` only — the dev server injects inline scripts of its own, and this
 * policy would refuse them.
 *
 * - scripts: the bundle's own (`'self'`) and the page's inline appearance script by its sha256,
 *   computed here from the built HTML, so editing that script cannot leave a stale hash behind;
 * - styles: `'self'` and inline (React's `style`, the HTML viewer's shadow-root sheet — which
 *   `html-view.ts` has already emptied of every request);
 * - images, media and the PDF `<embed>`: the bundle, `data:`/`blob:`, and the drive's cache
 *   scheme `keeper-hq-file:` (its Windows/Android `http(s)://keeper-hq-file.localhost` form too);
 * - connections: the bundle and Tauri's IPC (`ipc:`, `http://ipc.localhost`) — nothing remote;
 * - no `<base>`, no form submission, no frames but the cache's.
 *
 * Navigation away from the document is Rust's to refuse (`journey_window::navigation_allowed`).
 */
import { createHash } from "node:crypto";
import { basename } from "node:path";

/** The built document this applies to. */
export const JOURNEY_HTML = "journey.html";

const CACHE = [
  "keeper-hq-file:",
  "http://keeper-hq-file.localhost",
  "https://keeper-hq-file.localhost",
];

/** The policy, given the hashes of the page's inline scripts. */
export function journeyCsp(scriptHashes: readonly string[]): string {
  const hashes = scriptHashes.map((hash) => `'sha256-${hash}'`);
  return [
    "default-src 'self'",
    // `'wasm-unsafe-eval'` lets PDF.js instantiate its bundled JPX/JBIG2/ICC WebAssembly decoders
    // inside the worker on WebKitGTK/WKWebView without ever allowing JavaScript `eval` (0.14.2 M3).
    ["script-src", "'self'", "'wasm-unsafe-eval'", ...hashes].join(" "),
    "style-src 'self' 'unsafe-inline'",
    ["img-src", "'self'", "data:", "blob:", ...CACHE].join(" "),
    ["media-src", "'self'", "data:", "blob:", ...CACHE].join(" "),
    ["object-src", ...CACHE].join(" "),
    ["frame-src", ...CACHE].join(" "),
    "connect-src 'self' ipc: http://ipc.localhost",
    "font-src 'self' data:",
    "worker-src 'self' blob:",
    "base-uri 'none'",
    "form-action 'none'",
  ].join("; ");
}

/** The sha256 (base64) of every inline `<script>` of `html`: one without a `src`. */
export function inlineScriptHashes(html: string): string[] {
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

/**
 * `html` with the policy right after its `<meta charset>` (which must stay in the first 1024 bytes),
 * else first in its `<head>` — before any script either way.
 */
export function withJourneyCsp(html: string): string {
  const policy = journeyCsp(inlineScriptHashes(html)).replaceAll('"', "&quot;");
  const meta = `<meta http-equiv="Content-Security-Policy" content="${policy}" />`;
  const charset = /<meta\s+charset=[^>]*>/i;
  if (charset.test(html)) return html.replace(charset, (tag) => `${tag}\n    ${meta}`);
  return html.replace(/<head(\s[^>]*)?>/i, (head) => `${head}\n    ${meta}`);
}

/** The Vite plugin: the production build of `journey.html` only. */
export function journeyCspPlugin() {
  return {
    name: "keeper-journey-csp",
    apply: "build" as const,
    transformIndexHtml: {
      order: "post" as const,
      handler: (html: string, context: { filename: string }) =>
        basename(context.filename) === JOURNEY_HTML ? withJourneyCsp(html) : html,
    },
  };
}
