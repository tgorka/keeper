/**
 * The journey window's Content-Security-Policy (journey E02 S4 security review, M6): written into
 * the built `journey.html` only, with its inline script's hash, and nothing remote anywhere.
 */
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  inlineScriptHashes,
  JOURNEY_HTML,
  journeyCsp,
  journeyCspPlugin,
  withJourneyCsp,
} from "./vite-journey-csp";

const SOURCE = readFileSync(resolve(import.meta.dirname, "..", JOURNEY_HTML), "utf8");

function directives(policy: string): Map<string, string[]> {
  return new Map(
    policy.split(";").map((part) => {
      const [name = "", ...sources] = part.trim().split(/\s+/);
      return [name, sources];
    }),
  );
}

describe("the journey window's policy", () => {
  it("hashes the document's inline appearance script and not a module script", () => {
    const hashes = inlineScriptHashes(SOURCE);
    expect(hashes).toHaveLength(1);
    const inline = /<script>([\s\S]*?)<\/script>/.exec(SOURCE)?.[1] ?? "";
    expect(hashes[0]).toBe(createHash("sha256").update(inline, "utf8").digest("base64"));
  });

  it("allows only the bundle, the hashed script, the drive's cache and Tauri's IPC", () => {
    const policy = directives(journeyCsp(["abc="]));
    expect(policy.get("default-src")).toEqual(["'self'"]);
    expect(policy.get("script-src")).toEqual(["'self'", "'wasm-unsafe-eval'", "'sha256-abc='"]);
    expect(policy.get("connect-src")).toEqual(["'self'", "ipc:", "http://ipc.localhost"]);
    expect(policy.get("object-src")).toEqual([
      "keeper-hq-file:",
      "http://keeper-hq-file.localhost",
      "https://keeper-hq-file.localhost",
    ]);
    expect(policy.get("base-uri")).toEqual(["'none'"]);
    expect(policy.get("form-action")).toEqual(["'none'"]);
    for (const [name, sources] of policy) {
      for (const source of sources) {
        expect(source, name).not.toMatch(
          /^https?:\/\/(?!ipc\.localhost|keeper-hq-file\.localhost)/,
        );
        expect(source, name).not.toBe("*");
        expect(source, name).not.toBe("'unsafe-eval'");
      }
      if (name !== "style-src") expect(sources, name).not.toContain("'unsafe-inline'");
    }
  });

  it("follows the charset, before any script, in the built document only", async () => {
    const built = withJourneyCsp(SOURCE);
    const head = /<meta charset="UTF-8" \/>\s*(<meta[^>]*>)/.exec(built)?.[1] ?? "";
    expect(built.indexOf("Content-Security-Policy")).toBeLessThan(built.indexOf("<script"));
    expect(head).toContain('http-equiv="Content-Security-Policy"');
    expect(head).toContain(`'sha256-${inlineScriptHashes(SOURCE)[0]}'`);
    const plugin = journeyCspPlugin();
    expect(plugin.apply).toBe("build");
    expect(plugin.transformIndexHtml.handler(SOURCE, { filename: "/x/index.html" })).toBe(SOURCE);
    // A Windows path names the same document (security re-check L5); a look-alike does not.
    expect(
      plugin.transformIndexHtml.handler(SOURCE, { filename: "C:\\keeper\\journey.html" }),
    ).toBe(process.platform === "win32" ? built : SOURCE);
    expect(plugin.transformIndexHtml.handler(SOURCE, { filename: "/x/not-journey.html" })).toBe(
      SOURCE,
    );
    expect(plugin.transformIndexHtml.handler(SOURCE, { filename: `/x/${JOURNEY_HTML}` })).toBe(
      built,
    );
  });
});
