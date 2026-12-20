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

/** The narrowest policy that passes. */
const BASE = "default-src 'self'; script-src 'self'; object-src 'none'; connect-src 'none'";
const SCRIPT_SELF = " script-src 'self';";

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
    expect(extensionIdOfKey(String(manifest.key))).toBe("lebdgneckmnncgjalmcdhkpcncbmjfhh");
  });

  it("fails on an https: script source", () => {
    const problems = checkWebExtension(
      built(withCsp(`${BASE}; script-src 'self' https://cdn.example.com`.replace(SCRIPT_SELF, ""))),
      ROOT,
    );
    expect(problems).toEqual(["the CSP's script-src allows https://cdn.example.com"]);
  });

  it("passes the template's policy", () => {
    const policy = (extensionManifest(ROOT).content_security_policy as Record<string, string>)
      .extension_pages;
    expect(cspProblems(policy)).toEqual([]);
    expect(cspProblems(BASE)).toEqual([]);
    expect(cspProblems(undefined)).toEqual([
      "the manifest sets no content_security_policy.extension_pages",
    ]);
  });

  it("requires script-src 'self', default-src 'self' and connect-src and object-src 'none'", () => {
    expect(cspProblems("default-src 'self'; object-src 'none'; connect-src 'none'")).toEqual([
      "the CSP has no script-src 'self'",
    ]);
    expect(cspProblems("script-src 'self'; object-src 'none'; connect-src 'none'")).toEqual([
      "the CSP's default-src is not 'self'",
    ]);
    expect(
      cspProblems(
        "default-src 'self' 'none'; script-src 'self'; object-src 'none'; connect-src 'none'",
      ),
    ).toEqual(["the CSP's default-src is not 'self'"]);
    expect(cspProblems("default-src 'self'; script-src 'self'; object-src 'none'")).toEqual([
      "the CSP's connect-src is not 'none'",
    ]);
    expect(
      cspProblems("default-src 'self'; script-src 'self'; object-src 'none'; connect-src 'self'"),
    ).toEqual(["the CSP's connect-src is not 'none'"]);
    expect(cspProblems("default-src 'self'; script-src 'self'; connect-src 'none'")).toEqual([
      "the CSP's object-src is not 'none'",
    ]);
  });

  it("lets script directives name only 'self' and 'none'", () => {
    const scripts = (sources: string) =>
      cspProblems(`${BASE.replace(SCRIPT_SELF, "")}; ${sources}`);
    expect(scripts("script-src 'self' 'unsafe-eval'")).toEqual([
      "the CSP's script-src allows 'unsafe-eval'",
    ]);
    expect(scripts("script-src 'self' 'unsafe-inline'")).toEqual([
      "the CSP's script-src allows 'unsafe-inline'",
    ]);
    expect(scripts("script-src 'self' 'wasm-unsafe-eval'")).toEqual([
      "the CSP's script-src allows 'wasm-unsafe-eval'",
    ]);
    expect(
      scripts("script-src 'self' cdn.example.com blob: wss://x.example; worker-src 'none'"),
    ).toEqual([
      "the CSP's script-src allows cdn.example.com",
      "the CSP's script-src allows blob:",
      "the CSP's script-src allows wss://x.example",
    ]);
    expect(
      cspProblems(
        "default-src 'self' blob:; script-src 'self'; object-src 'none'; connect-src 'none'",
      ),
    ).toContain("the CSP's default-src allows blob:");
  });

  it("lets other directives name no host or scheme, scheme-less ones included", () => {
    expect(cspProblems(`${BASE}; img-src evil.example`)).toEqual([
      "the CSP's img-src allows evil.example",
    ]);
    expect(cspProblems(`${BASE}; font-src http:`)).toEqual(["the CSP's font-src allows http:"]);
    expect(cspProblems(`${BASE}; frame-src *`)).toEqual(["the CSP's frame-src allows *"]);
    expect(cspProblems(`${BASE}; img-src 'unsafe-inline'`)).toEqual([
      "the CSP's img-src allows 'unsafe-inline'",
    ]);
    expect(cspProblems(`${BASE}; style-src data:`)).toEqual(["the CSP's style-src allows data:"]);
    expect(cspProblems(`${BASE}; style-src 'self' 'unsafe-inline'; img-src 'self' data:`)).toEqual(
      [],
    );
  });

  it("fails on manifest keys that open the extension, and a sandbox policy", () => {
    expect(
      checkWebExtension(
        built((m) => ({
          ...m,
          externally_connectable: { matches: ["https://evil.example/*"] },
          web_accessible_resources: [{ resources: ["*"], matches: ["<all_urls>"] }],
          sandbox: { pages: ["index.html"] },
          content_security_policy: {
            ...(m.content_security_policy as Record<string, unknown>),
            sandbox: "sandbox allow-scripts",
          },
        })),
        ROOT,
      ),
    ).toEqual([
      "the manifest has externally_connectable",
      "the manifest has web_accessible_resources",
      "the manifest has sandbox",
      "the manifest has content_security_policy.sandbox",
    ]);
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

  it("trims src and href, refuses an empty src, and requires every link to be relative", () => {
    expect(
      htmlProblems("index.html", '<script type="module" src=" https://x.example/a.js "></script>'),
    ).toEqual(["index.html loads a script that is not relative: https://x.example/a.js"]);
    expect(htmlProblems("index.html", '<script type="module" src="  "></script>')).toEqual([
      "index.html has a script with an empty src",
    ]);
    expect(htmlProblems("index.html", '<script src=""></script>')).toEqual([
      "index.html has a script with an empty src",
    ]);
    expect(
      htmlProblems(
        "index.html",
        '<link rel="stylesheet" href=" https://evil.example/a.css"><link rel="icon" href="//evil.example/i.png"><link rel="modulepreload" href="/assets/a.js"><link rel="stylesheet" crossorigin href="./assets/a.css">',
      ),
    ).toEqual([
      "index.html links something that is not relative: https://evil.example/a.css",
      "index.html links something that is not relative: //evil.example/i.png",
      "index.html links something that is not relative: /assets/a.js",
    ]);
    expect(htmlProblems("index.html", '<link rel="icon" href="">')).toEqual([
      "index.html links something that is not relative: ",
    ]);
  });

  it("never reads data-src or data-href as src or href", () => {
    expect(
      htmlProblems(
        "index.html",
        '<script type="module" data-src="./assets/a.js" src="https://x.example/a.js"></script>',
      ),
    ).toEqual(["index.html loads a script that is not relative: https://x.example/a.js"]);
    expect(htmlProblems("index.html", '<script data-src="./assets/a.js"></script>')).toEqual([
      "index.html has an inline script",
    ]);
    expect(
      htmlProblems(
        "index.html",
        '<link rel="stylesheet" data-href="./assets/a.css" href="https://evil.example/a.css">',
      ),
    ).toEqual(["index.html links something that is not relative: https://evil.example/a.css"]);
  });

  it("reports a content_security_policy that is not an object instead of throwing", () => {
    for (const policy of ["script-src 'self'; object-src 'none'", ["script-src 'self'"], null]) {
      const problems = checkWebExtension(
        built((m) => ({ ...m, content_security_policy: policy })),
        ROOT,
      );
      expect(problems).toContain(
        "the manifest's content_security_policy is not an object (MV3 keys it by page)",
      );
      expect(problems).toContain("the manifest sets no content_security_policy.extension_pages");
    }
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
