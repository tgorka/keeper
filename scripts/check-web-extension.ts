#!/usr/bin/env bun
/**
 * The keeper web extension's guard (KD/AD-6, E04-REQ-09, INV-5): reads a built `dist-web-extension/`
 * and fails when it is anything but a Manifest V3 extension that runs only its own bundled scripts,
 * asks for nothing but native messaging, carries the pinned key, and holds no agent surface.
 *
 * It fails when:
 * - the manifest is not `manifest_version: 3`;
 * - the extension pages' CSP lacks `script-src 'self'` or `object-src 'none'`, has any `http:`,
 *   `https:`, `ws:`/`wss:` or `*` source, or lets scripts (`default-src`, `script-src*`,
 *   `worker-src`) come from anything but `'self'`, `'none'` or `'wasm-unsafe-eval'`;
 * - `key` is not `web-extension/extension-key.txt`, or the id it derives is not
 *   `web-extension/extension-id`;
 * - `permissions` is not exactly `["nativeMessaging"]`, or `host_permissions`,
 *   `optional_permissions`, `optional_host_permissions` or `content_scripts` are present;
 * - the service worker is not the module `background.js`, or is missing;
 * - an HTML `<script>` has inline code or a `src` that is not relative;
 * - a stylesheet inlines a font as `data:` (refused by `font-src 'self'`);
 * - any built script names an agent-surface operation (every `a2ui.*` id of
 *   `catalogue/snapshot.json`, and `surface_upsert`): the a2ui renderer is not part of the extension;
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
  const snapshot = JSON.parse(readFileSync(path.join(root, "catalogue/snapshot.json"), "utf8")) as {
    operations: { id: string }[];
  };
  const ids = snapshot.operations.map((op) => op.id).filter((id) => id.startsWith("a2ui."));
  if (ids.length === 0) {
    throw new Error("catalogue/snapshot.json names no a2ui.* operation: the guard would be blind");
  }
  return [...ids, "surface_upsert"];
}

/** The shell's command path, which the page must not carry. */
export const SHELL_MARKERS = ["__TAURI_INTERNALS__", "frontend_error_report"];

/** The only sources a script directive may name. */
const SCRIPT_SOURCES = new Set(["'self'", "'none'", "'wasm-unsafe-eval'"]);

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
  const objects = directives.get("object-src") ?? [];
  if (objects.length !== 1 || objects[0] !== "'none'") {
    problems.push("the CSP's object-src is not 'none'");
  }
  for (const [name, sources] of directives) {
    for (const source of sources) {
      const lower = source.toLowerCase();
      const refused = SCRIPT_DIRECTIVES.has(name)
        ? !SCRIPT_SOURCES.has(lower)
        : /^(https?|wss?):/.test(lower) || lower.includes("*");
      if (refused) {
        problems.push(`the CSP's ${name} allows ${source}`);
      }
    }
  }
  return problems;
}

/** What is wrong with the `<script>` elements of one HTML file. */
export function htmlProblems(name: string, html: string): string[] {
  const problems: string[] = [];
  for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script\s*>/gi)) {
    const attributes = match[1] ?? "";
    const body = match[2] ?? "";
    const src = /\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i.exec(attributes);
    const value = src === null ? null : (src[1] ?? src[2] ?? src[3] ?? "");
    if (body.trim() !== "" || value === null) {
      problems.push(`${name} has an inline script`);
      continue;
    }
    if (/^[a-z][a-z0-9+.-]*:/i.test(value) || value.startsWith("/") || value.startsWith("\\")) {
      problems.push(`${name} loads a script that is not relative: ${value}`);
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
  const csp = manifest.content_security_policy as Record<string, unknown> | undefined;
  problems.push(...cspProblems(csp?.extension_pages));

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
