import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  agentSurfaceMarkers,
  checkWebExtension,
  cspProblems,
  htmlProblems,
} from "./check-web-extension";
import { extensionIdOfKey } from "./lib/extension-id";
import { extensionManifest } from "./lib/web-extension-manifest";

const ROOT = process.cwd();
const dirs: string[] = [];

afterEach(() => {
  for (const dir of dirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

/** A built extension as the build writes it, with `change` applied to its manifest. */
function built(
  change: (manifest: Record<string, unknown>) => Record<string, unknown> = (m) => m,
  extra: Record<string, string> = {},
): string {
  const dir = mkdtempSync(path.join(tmpdir(), "keeper-web-ext-"));
  dirs.push(dir);
  mkdirSync(path.join(dir, "assets"));
  writeFileSync(path.join(dir, "manifest.json"), JSON.stringify(change(extensionManifest(ROOT))));
  writeFileSync(
    path.join(dir, "index.html"),
    '<!doctype html><html><head><script type="module" crossorigin src="./assets/index-abc.js"></script></head><body><div id="root"></div></body></html>',
  );
  writeFileSync(path.join(dir, "background.js"), "chrome.action.onClicked.addListener(()=>{});");
  writeFileSync(path.join(dir, "assets/index-abc.js"), 'console.log("keeper web");');
  for (const [name, text] of Object.entries(extra)) {
    writeFileSync(path.join(dir, name), text);
  }
  return dir;
}

const withCsp = (policy: string) => (manifest: Record<string, unknown>) => ({
  ...manifest,
  content_security_policy: { extension_pages: policy },
});

describe("check:web-extension", () => {
  it("passes the extension the build writes", () => {
    expect(checkWebExtension(built(), ROOT)).toEqual([]);
  });

  it("pins the key whose id is web-extension/extension-id", () => {
    const manifest = extensionManifest(ROOT);
    expect(manifest.manifest_version).toBe(3);
    expect(manifest.permissions).toEqual(["nativeMessaging"]);
    expect(extensionIdOfKey(String(manifest.key))).toBe("jdemncdipgfaehipjieehipahajnjeio");
  });

  it("fails on an https: script source", () => {
    const problems = checkWebExtension(
      built(withCsp("script-src 'self' https://cdn.example.com; object-src 'none'")),
      ROOT,
    );
    expect(problems).toEqual(["the CSP's script-src allows https://cdn.example.com"]);
  });

  it("fails on a CSP with no script-src 'self', unsafe sources, or any http source", () => {
    expect(cspProblems("default-src 'self'; object-src 'none'")).toEqual([
      "the CSP has no script-src 'self'",
    ]);
    expect(cspProblems("script-src 'self' 'unsafe-eval'; object-src 'none'")).toEqual([
      "the CSP's script-src allows 'unsafe-eval'",
    ]);
    expect(cspProblems("script-src 'self' 'unsafe-inline'; object-src 'none'")).toEqual([
      "the CSP's script-src allows 'unsafe-inline'",
    ]);
    expect(cspProblems("script-src 'self'; object-src 'none'; img-src http:")).toEqual([
      "the CSP's img-src allows http:",
    ]);
    expect(cspProblems("script-src 'self'")).toEqual(["the CSP's object-src is not 'none'"]);
    expect(cspProblems(undefined)).toEqual([
      "the manifest sets no content_security_policy.extension_pages",
    ]);
    // The template's policy passes: inline styles are allowed (sonner inserts a <style>), scripts
    // stay 'self'.
    const policy = (extensionManifest(ROOT).content_security_policy as Record<string, string>)
      .extension_pages;
    expect(cspProblems(policy)).toEqual([]);
  });

  it("lets script directives name only 'self', 'none' and 'wasm-unsafe-eval'", () => {
    expect(
      cspProblems(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' cdn.example.com blob: wss://x.example; worker-src 'none'; object-src 'none'",
      ),
    ).toEqual([
      "the CSP's script-src allows cdn.example.com",
      "the CSP's script-src allows blob:",
      "the CSP's script-src allows wss://x.example",
    ]);
    expect(cspProblems("default-src blob:; script-src 'self'; object-src 'none'")).toEqual([
      "the CSP's default-src allows blob:",
    ]);
    expect(
      cspProblems("script-src 'self'; object-src 'none'; connect-src wss://x.example"),
    ).toEqual(["the CSP's connect-src allows wss://x.example"]);
  });

  it("fails on optional permissions", () => {
    expect(
      checkWebExtension(
        built((m) => ({ ...m, optional_permissions: ["tabs"] })),
        ROOT,
      ),
    ).toEqual(["the manifest has optional_permissions"]);
  });

  it("fails on a manifest that is not MV3, asks for more, or carries another key", () => {
    const problems = checkWebExtension(
      built((m) => ({
        ...m,
        manifest_version: 2,
        permissions: ["nativeMessaging", "tabs"],
        host_permissions: ["<all_urls>"],
        content_scripts: [],
        key: "MIIBIjAN",
      })),
      ROOT,
    );
    expect(problems).toEqual([
      "the manifest is not Manifest V3",
      "the manifest's key is not web-extension/extension-key.txt",
      'the manifest\'s permissions are not ["nativeMessaging"]',
      "the manifest has host_permissions",
      "the manifest has content_scripts",
    ]);
  });

  it("fails on a classic or missing service worker", () => {
    expect(
      checkWebExtension(
        built((m) => ({ ...m, background: { service_worker: "background.js" } })),
        ROOT,
      ),
    ).toEqual(["the service worker is not the module background.js"]);
  });

  it("fails on an inline script or a script that is not relative", () => {
    expect(htmlProblems("index.html", "<script>alert(1)</script>")).toEqual([
      "index.html has an inline script",
    ]);
    expect(
      htmlProblems("index.html", '<script type="module" src="https://x.example/a.js"></script>'),
    ).toEqual(["index.html loads a script that is not relative: https://x.example/a.js"]);
    expect(htmlProblems("index.html", '<script src="/assets/a.js"></script>')).toEqual([
      "index.html loads a script that is not relative: /assets/a.js",
    ]);
    expect(
      htmlProblems("index.html", '<script type="module" src="./assets/a.js"></script>'),
    ).toEqual([]);
  });

  it("fails on a stylesheet that inlines a font as data:", () => {
    const problems = checkWebExtension(
      built(undefined, {
        "assets/index.css": '@font-face{src:url(data:font/woff2;base64,d09G) format("woff2")}',
        "assets/other.css": "@font-face{src:url(./assets/a.woff2)}",
      }),
      ROOT,
    );
    expect(problems).toEqual([
      "assets/index.css inlines a font as data:, which font-src 'self' refuses",
    ]);
  });

  it("fails on a built script naming any a2ui operation of the catalogue", () => {
    expect(agentSurfaceMarkers(ROOT)).toContain("a2ui.action_emit");
    const problems = checkWebExtension(
      built(undefined, { "assets/chunk.js": 'emit("a2ui.action_emit")' }),
      ROOT,
    );
    expect(problems).toEqual([
      "assets/chunk.js names a2ui.action_emit: the extension carries no agent surface",
    ]);
  });

  it("fails on a built script carrying the shell's command path", () => {
    const problems = checkWebExtension(
      built(undefined, {
        "assets/chunk.js": 'window.__TAURI_INTERNALS__.invoke("frontend_error_report")',
      }),
      ROOT,
    );
    expect(problems).toEqual([
      "assets/chunk.js names __TAURI_INTERNALS__: the page reaches keeper only through its Core API client",
      "assets/chunk.js names frontend_error_report: the page reaches keeper only through its Core API client",
    ]);
  });

  it("fails on a built script that names an agent surface", () => {
    const problems = checkWebExtension(
      built(undefined, { "assets/chunk.js": 'call("a2ui.state_watch")' }),
      ROOT,
    );
    expect(problems).toEqual([
      "assets/chunk.js names a2ui.state_watch: the extension carries no agent surface",
    ]);
  });
});
