/**
 * keeper's theme for the companion window is keeper's tokens and nothing else
 * (E01-REQ-14): `keeper-theme.json` is what `companionTheme` makes of
 * `src/index.css` today, every role of T3 Code's theme is a colour, no role is
 * purple, and the theme passes the checks T3 Code's client makes of a stored
 * theme. `UPDATE=1 bunx vitest run src/companion-theme` rewrites the JSON after
 * a token changes.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  companionTheme,
  ROLE_TOKENS,
  readTokens,
  SYNTAX_TOKENS,
  T3_ROLES,
  THEME_ID,
} from "./roles";

const CSS = readFileSync(resolve(import.meta.dirname, "../index.css"), "utf8");
const JSON_PATH = resolve(import.meta.dirname, "keeper-theme.json");

/** The JSON as it is committed: two-space indent, a final newline. */
const serialize = (value: unknown) => `${JSON.stringify(value, null, 2)}\n`;

/** sRGB channel to linear light. */
const linear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);

/** The six hex digits of `colour` as 0–1 channels, or null for another form. */
function channels(colour: string): [number, number, number] | null {
  const m = /^#([0-9a-f]{6})$/i.exec(colour);
  if (!m) return null;
  const at = (i: number) => Number.parseInt(m[1].slice(i, i + 2), 16) / 255;
  return [at(0), at(2), at(4)];
}

/** OKLCH hue in degrees, or null for a neutral (as `scripts/check-design.mjs`). */
function hue(colour: string): number | null {
  const rgb = channels(colour);
  if (!rgb) return null;
  const [r, g, b] = rgb.map(linear);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  const A = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
  const B = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
  if (Math.hypot(A, B) < 0.03) return null;
  return ((Math.atan2(B, A) * 180) / Math.PI + 360) % 360;
}

const theme = companionTheme(readTokens(CSS));

describe("keeper's theme for the companion window", () => {
  it("is what src/index.css's tokens make, as committed", () => {
    if (process.env.UPDATE === "1") writeFileSync(JSON_PATH, serialize(theme));
    const committed = JSON.parse(readFileSync(JSON_PATH, "utf8"));
    expect(committed).toEqual(theme);
    expect(readFileSync(JSON_PATH, "utf8")).toBe(serialize(theme));
  });

  it("reads light from :root and dark from .dark over it", () => {
    const tokens = readTokens(CSS);
    expect(theme.colors.canvas).toBe(tokens.dark.background);
    expect(theme.variants.light.canvas).toBe(tokens.light.background);
    expect(theme.colors.canvas).not.toBe(theme.variants.light.canvas);
    expect(theme.colors.messageAction).toBe(tokens.dark.primary);
    expect(theme.variants.light.messageAction).toBe(tokens.light.primary);
    expect(theme.colors.sidebar).toBe(tokens.dark.sidebar);
    expect(theme.colors.error).toBe(tokens.dark.destructive);
    expect(theme.colors.warning).toBe(tokens.dark.held);
    expect(theme.colors.searchMatchBackground).toBe(tokens.dark["search-highlight"]);
  });

  it("gives every role a colour in both appearances, and none is purple", () => {
    expect(new Set(T3_ROLES).size).toBe(T3_ROLES.length);
    expect(Object.keys(ROLE_TOKENS).sort()).toEqual([...T3_ROLES].sort());
    for (const colors of [theme.colors, theme.variants.light]) {
      expect(Object.keys(colors).sort()).toEqual([...T3_ROLES].sort());
      for (const role of T3_ROLES) {
        const colour = colors[role];
        expect(channels(colour), `${role}: ${colour}`).not.toBeNull();
        const h = hue(colour);
        if (h !== null) expect(h < 260 || h > 330, `${role} hue ${h}`).toBe(true);
      }
    }
  });

  it("draws code in keeper's inks in both appearances, and none is purple", () => {
    const tokens = readTokens(CSS);
    expect(theme.syntax.dark.keyword.color).toBe(tokens.dark["bot-ink-madder"]);
    expect(theme.syntax.light.string.color).toBe(tokens.light["bot-ink-clay"]);
    for (const styles of [theme.syntax.dark, theme.syntax.light]) {
      expect(Object.keys(styles)).toEqual(Object.keys(SYNTAX_TOKENS));
      for (const [kind, { color }] of Object.entries(styles)) {
        // The one form T3 Code takes for code.
        expect(channels(color), `${kind}: ${color}`).not.toBeNull();
        const h = hue(color);
        if (h !== null) expect(h < 260 || h > 330, `${kind} hue ${h}`).toBe(true);
      }
    }
  });

  it("passes T3 Code's checks of a stored theme and carries no css", () => {
    expect(theme.id).toBe(THEME_ID);
    expect(theme.id).toMatch(/^[a-z0-9][a-z0-9-]{0,47}$/);
    expect(theme.label.length).toBeGreaterThan(0);
    expect(theme.label.length).toBeLessThanOrEqual(48);
    expect(theme.appearance).toBe("dark");
    expect(Object.keys(theme.variants)).toEqual(["light"]);
    expect(Object.keys(theme).sort()).toEqual([
      "appearance",
      "colors",
      "id",
      "label",
      "syntax",
      "variants",
    ]);
    expect(JSON.stringify(theme)).not.toContain('"css"');
  });

  it("refuses a token block that never ends", () => {
    expect(() => readTokens(":root {\n  --background: red;\n")).toThrow(/unterminated :root block/);
  });

  it("refuses a role whose token is missing", () => {
    const tokens = readTokens(CSS);
    const { primary: _, ...withoutPrimary } = tokens.dark;
    expect(() => companionTheme({ light: tokens.light, dark: withoutPrimary })).toThrow(
      /--primary/,
    );
  });
});
