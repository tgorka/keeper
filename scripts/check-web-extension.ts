#!/usr/bin/env bun
/**
 * The keeper web extension's guard (KD/AD-6, E04-REQ-09, INV-5): reads a built `dist-web-extension/`
 * and fails when it is anything but a Manifest V3 extension that runs only its own bundled scripts,
 * asks for nothing but native messaging, carries the pinned key, and holds no agent surface.
 *
 * It fails when:
 * - the manifest is not `manifest_version: 3`;
 * - the extension pages' CSP lacks `script-src 'self'`, or its `default-src` is not exactly
 *   `'self'`, its `connect-src` and `object-src` not exactly `'none'`; a script directive
 *   (`default-src`, `script-src*`, `worker-src`) names anything but `'self'` or `'none'`; any other
 *   directive names a host or scheme (only `'self'`, `'none'`, `style-src 'unsafe-inline'` and
 *   `img-src data:`);
 * - the manifest has `externally_connectable`, `web_accessible_resources`, `sandbox` or
 *   `content_security_policy.sandbox`;
 * - `key` is not `web-extension/extension-key.txt`, or the id it derives is not
 *   `web-extension/extension-id`;
 * - `permissions` is not exactly `["nativeMessaging"]`, or `host_permissions`,
 *   `optional_permissions`, `optional_host_permissions` or `content_scripts` are present;
 * - the service worker is not the module `background.js`, or is missing;
 * - an HTML `<script>` has inline code, or an empty or non-relative `src`, or a `<link>` an `href`
 *   that is not relative;
 * - a stylesheet inlines a font as `data:` (refused by `font-src 'self'`);
 * - any built script names an agent-surface operation (every `a2ui.*` id of
 *   `catalogue/modules/*.json`, and `surface_upsert`): the a2ui renderer is not part of the extension;
 * - any built script names a Tauri command path (`__TAURI_INTERNALS__`, `frontend_error_report`):
 *   the page reaches keeper only through its native Core API client (INV-4).
 *
 * Run: bun run check:web-extension (builds first)
 */
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { extensionIdOfKey } from "./lib/extension-id";

/**
 * The agent-surface names a built script may never hold: every `a2ui.*` operation id of the
 * catalogue under `root`, read at check time, and `surface_upsert`.
 */
export function agentSurfaceMarkers(root: string): string[] {
  const modulesDir = path.join(root, "catalogue/modules");
  const ids = readdirSync(modulesDir)
    .filter((name) => name.endsWith(".json"))
    .sort()
    .flatMap((name) => {
      const doc = JSON.parse(readFileSync(path.join(modulesDir, name), "utf8")) as {
        operations: { id: string }[];
      };
      return doc.operations.map((op) => op.id);
    })
    .filter((id) => id.startsWith("a2ui."));
  if (ids.length === 0) {
    throw new Error("catalogue/modules/*.json names no a2ui.* operation: the guard would be blind");
  }
  return [...ids, "surface_upsert"];
}

/** The shell's command path, which the page must not carry. */
export const SHELL_MARKERS = ["__TAURI_INTERNALS__", "frontend_error_report"];

/**
 * The only sources a script directive may name. No `'wasm-unsafe-eval'`: nothing in the bundle uses
 * WebAssembly.
 */
const SCRIPT_SOURCES = new Set(["'self'", "'none'"]);

/** The sources any other directive may name: no host, scheme-less or not. */
const OTHER_SOURCES = new Set(["'self'", "'none'"]);

/**
 * The one more source a directive may name besides {@link OTHER_SOURCES}:
 * - `style-src 'unsafe-inline'`, because `sonner` inserts a `<style>` element at import;
 * - `img-src data:`, because a `data:` image is inert — it runs no script and reaches no network — so
 *   allowing it widens nothing an attacker could use.
 */
const EXTRA_SOURCES: Readonly<Record<string, string>> = {
  "style-src": "'unsafe-inline'",
  "img-src": "data:",
};

/** Directives whose sources must be exactly these. */
const EXACT: Readonly<Record<string, string>> = {
  "default-src": "'self'",
  "connect-src": "'none'",
  "object-src": "'none'",
};

/** Manifest keys that open the extension to pages, other extensions or a looser policy. */
const OPENINGS = ["externally_connectable", "web_accessible_resources", "sandbox"];

/** The directives that govern scripts, `default-src` among them when no other is given. */
const SCRIPT_DIRECTIVES = new Set([
  "default-src",
  "script-src",
  "script-src-elem",
  "script-src-attr",
  "worker-src",
]);

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = path.join(dir, name);
    return statSync(full).isDirectory() ? files(full) : [full];
  });
}

/** The CSP's directives by name, each with its sources. */
export function parseCsp(policy: string): Map<string, string[]> {
  const directives = new Map<string, string[]>();
  for (const part of policy.split(";")) {
    const [name, ...sources] = part.trim().split(/\s+/).filter(Boolean);
    if (name !== undefined && !directives.has(name.toLowerCase())) {
      directives.set(name.toLowerCase(), sources);
    }
  }
  return directives;
}

/** What is wrong with an extension-pages CSP; empty when nothing is. */
export function cspProblems(policy: unknown): string[] {
  if (typeof policy !== "string") {
    return ["the manifest sets no content_security_policy.extension_pages"];
  }
  const problems: string[] = [];
  const directives = parseCsp(policy);
  if (!(directives.get("script-src") ?? []).includes("'self'")) {
    problems.push("the CSP has no script-src 'self'");
  }
  for (const [name, only] of Object.entries(EXACT)) {
    const sources = directives.get(name) ?? [];
    if (sources.length !== 1 || sources[0]?.toLowerCase() !== only) {
      problems.push(`the CSP's ${name} is not ${only}`);
    }
  }
  for (const [name, sources] of directives) {
    for (const source of sources) {
      const lower = source.toLowerCase();
      const allowed = SCRIPT_DIRECTIVES.has(name)
        ? SCRIPT_SOURCES.has(lower)
        : OTHER_SOURCES.has(lower) || EXTRA_SOURCES[name] === lower;
      if (!allowed) {
        problems.push(`the CSP's ${name} allows ${source}`);
      }
    }
  }
  return problems;
}

/**
 * The value of `attribute` in an element's attribute text, trimmed; `null` when absent. The name is
 * anchored at the start or after whitespace, so `data-src` or `data-href` never stands in for
 * `src` or `href`.
 */
function attributeOf(attributes: string, attribute: string): string | null {
  const found = new RegExp(
    `(?:^|\\s)${attribute}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`,
    "i",
  ).exec(attributes);
  return found === null ? null : (found[1] ?? found[2] ?? found[3] ?? "").trim();
}

/** Whether `url` is relative to the page: no scheme, not rooted, not protocol-relative. */
function relative(url: string): boolean {
  return !/^[a-z][a-z0-9+.-]*:/i.test(url) && !url.startsWith("/") && !url.startsWith("\\");
}

/** What is wrong with the `<script>` and `<link>` elements of one HTML file. */
export function htmlProblems(name: string, html: string): string[] {
  const problems: string[] = [];
  for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)) {
    const body = match[2] ?? "";
    const src = attributeOf(match[1] ?? "", "src");
    if (body.trim() !== "" || src === null) {
      problems.push(`${name} has an inline script`);
    } else if (src === "") {
      problems.push(`${name} has a script with an empty src`);
    } else if (!relative(src)) {
      problems.push(`${name} loads a script that is not relative: ${src}`);
    }
  }
  for (const match of html.matchAll(/<link\b([^>]*)>/gi)) {
    const href = attributeOf(match[1] ?? "", "href");
    if (href !== null && (href === "" || !relative(href))) {
      problems.push(`${name} links something that is not relative: ${href}`);
    }
  }
  return problems;
}

/** Everything wrong with the built extension in `dir`, against the pins in `root`. */
export function checkWebExtension(dir: string, root: string): string[] {
  const manifestPath = path.join(dir, "manifest.json");
  if (!existsSync(manifestPath)) {
    return [`no manifest.json in ${dir}: run bun run build:web-extension`];
  }
  const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as Record<string, unknown>;
  const problems: string[] = [];
  if (manifest.manifest_version !== 3) {
    problems.push("the manifest is not Manifest V3");
  }
  const rawCsp = manifest.content_security_policy;
  const cspIsObject = typeof rawCsp === "object" && rawCsp !== null && !Array.isArray(rawCsp);
  if (rawCsp !== undefined && !cspIsObject) {
    problems.push("the manifest's content_security_policy is not an object (MV3 keys it by page)");
  }
  const csp = cspIsObject ? (rawCsp as Record<string, unknown>) : undefined;
  problems.push(...cspProblems(csp?.extension_pages));
  for (const field of OPENINGS) {
    if (field in manifest) {
      problems.push(`the manifest has ${field}`);
    }
  }
  if (csp !== undefined && "sandbox" in csp) {
    problems.push("the manifest has content_security_policy.sandbox");
  }

  const key = readFileSync(path.join(root, "web-extension/extension-key.txt"), "utf8").trim();
  const id = readFileSync(path.join(root, "web-extension/extension-id"), "utf8").trim();
  if (manifest.key !== key) {
    problems.push("the manifest's key is not web-extension/extension-key.txt");
  } else if (extensionIdOfKey(key) !== id) {
    problems.push(
      `web-extension/extension-key.txt derives ${extensionIdOfKey(key)}, not web-extension/extension-id ${id}`,
    );
  }

  const permissions = manifest.permissions;
  if (
    !Array.isArray(permissions) ||
    permissions.length !== 1 ||
    permissions[0] !== "nativeMessaging"
  ) {
    problems.push(`the manifest's permissions are not ["nativeMessaging"]`);
  }
  for (const field of [
    "host_permissions",
    "optional_permissions",
    "optional_host_permissions",
    "content_scripts",
  ]) {
    if (field in manifest) {
      problems.push(`the manifest has ${field}`);
    }
  }
  const background = manifest.background as Record<string, unknown> | undefined;
  if (background?.service_worker !== "background.js" || background.type !== "module") {
    problems.push("the service worker is not the module background.js");
  } else if (!existsSync(path.join(dir, "background.js"))) {
    problems.push("background.js is missing");
  }

  const markers = [...agentSurfaceMarkers(root), ...SHELL_MARKERS];
  const all = files(dir);
  if (!existsSync(path.join(dir, "index.html"))) {
    problems.push("index.html is missing");
  }
  for (const file of all) {
    const name = path.relative(dir, file);
    if (file.endsWith(".html")) {
      problems.push(...htmlProblems(name, readFileSync(file, "utf8")));
    }
    if (file.endsWith(".css") && /url\(\s*["']?data:font\//i.test(readFileSync(file, "utf8"))) {
      problems.push(`${name} inlines a font as data:, which font-src 'self' refuses`);
    }
    if (file.endsWith(".js") || file.endsWith(".mjs")) {
      const code = readFileSync(file, "utf8");
      for (const marker of markers) {
        if (code.includes(marker)) {
          problems.push(
            SHELL_MARKERS.includes(marker)
              ? `${name} names ${marker}: the page reaches keeper only through its Core API client`
              : `${name} names ${marker}: the extension carries no agent surface`,
          );
        }
      }
    }
  }
  return problems;
}

if (import.meta.main) {
  const root = path.resolve(import.meta.dirname, "..");
  const dir = process.argv[2] ?? path.join(root, "dist-web-extension");
  const problems = checkWebExtension(dir, root);
  if (problems.length > 0) {
    for (const problem of problems) {
      console.error(`check:web-extension: ${problem}`);
    }
    process.exit(1);
  }
  console.log(`check:web-extension: ${path.relative(root, dir) || dir} is a clean MV3 extension`);
}
