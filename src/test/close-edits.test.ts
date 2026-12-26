import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { expect, it } from "vitest";

/** A page that hands text over on leaving must also report it while the editor is open. */
it("reports on-screen edits from every component that keeps typed text", () => {
  const root = resolve(import.meta.dirname, "../components");
  const components = readdirSync(root, { recursive: true, encoding: "utf8" });
  const missed: string[] = [];
  for (const path of components) {
    if (path.includes(".test.") || !path.match(/\.tsx?$/)) continue;
    const source = readFileSync(resolve(root, path), "utf8");
    if (
      /\b(?:useKeptDraft|keepDraft|takeDraft)\(/.test(source) &&
      source.includes('from "@/lib/kept-drafts"') &&
      !/\b(?:useUnkeptFile|useSessionDraft)\(/.test(source)
    )
      missed.push(path);
  }
  expect(missed).toEqual([]);
});
