import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { contrastRatio, PEER_PALETTE, peerColorFor } from "./live-colors";

function parseThemeTokens(css: string, selector: ":root {" | ".dark {"): Record<string, string> {
  const start = css.indexOf(selector);
  if (start === -1) throw new Error(`missing ${selector} in src/index.css`);
  const end = css.indexOf("\n}", start);
  const block = css.slice(start, end);
  const out: Record<string, string> = {};
  for (const m of block.matchAll(/(--[\w-]+):\s*(#[0-9a-fA-F]{6})\s*;/g)) {
    out[m[1]] = m[2];
  }
  return out;
}

describe("live peer color palette contrast (C6-REQ-14)", () => {
  it("keeps >= 4.5:1 WCAG AA contrast for every peer token in both light and dark themes", () => {
    const css = readFileSync(resolve(process.cwd(), "src/index.css"), "utf8");
    const light = parseThemeTokens(css, ":root {");
    const dark = parseThemeTokens(css, ".dark {");

    for (const color of PEER_PALETTE) {
      const lightHex = light[color.token];
      const darkHex = dark[color.token];
      expect(lightHex, `${color.token} defined in :root`).toBeDefined();
      expect(darkHex, `${color.token} defined in .dark`).toBeDefined();

      // Badge & caret contrast against each theme's canvas (`--background`) >= 4.5:1!
      const lightRatio = contrastRatio(lightHex, light["--background"]);
      const darkRatio = contrastRatio(darkHex, dark["--background"]);
      expect(lightRatio, `${color.id} light badge/caret`).toBeGreaterThanOrEqual(4.5);
      expect(darkRatio, `${color.id} dark badge/caret`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("assigns a deterministic color per actor id", () => {
    expect(peerColorFor("person-a")).toEqual(peerColorFor("person-a"));
    const distinct = new Set(
      ["person-a", "person-b", "person-c", "person-d"].map((id) => peerColorFor(id).id),
    );
    expect(distinct.size).toBeGreaterThanOrEqual(2);
  });
});
