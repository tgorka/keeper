import { describe, expect, it } from "vitest";
import { contrast, SURFACES, TEXT_FLOOR, THEMES } from "@/test/colour";
import { TOKEN_THEME_RULES, tokenHighlightStyle } from "./codemirror-tokens";

/** `var(--x)` → `x`; anything else (a `color-mix`, a keyword) → null. */
function token(value: string | undefined): string | null {
  const m = value?.match(/^var\(--([\w-]+)\)$/);
  return m ? m[1] : null;
}

function hex(theme: string, name: string): string {
  const value = THEMES[theme][name];
  if (value === undefined) {
    throw new Error(`--${name} is not a token of the ${theme} theme`);
  }
  return value;
}

// CodeMirror paints these itself. Before they were tokens, the completion menu
// was CodeMirror's light `#f5f5f5` under the editor's dark-theme text — 1.13:1,
// every suggestion invisible — and a config file's syntax inks were 1.5–2.5:1.
describe("the editor's own chrome, in keeper's tokens", () => {
  for (const theme of Object.keys(THEMES)) {
    it(`keeps every declared text on its own fill readable in ${theme}`, () => {
      const pairs = Object.entries(TOKEN_THEME_RULES).flatMap(([selector, rule]) => {
        const ink = token(rule.color);
        const fill = token(rule.backgroundColor ?? rule.background);
        return ink !== null && fill !== null ? [{ selector, ink, fill }] : [];
      });
      // The menu, its selected row and the find matches at least.
      expect(pairs.length).toBeGreaterThanOrEqual(4);
      for (const { selector, ink, fill } of pairs) {
        const ratio = contrast(hex(theme, ink), hex(theme, fill));
        expect({ selector, ratio: Number(ratio.toFixed(2)) }).toEqual({
          selector,
          ratio: expect.toSatisfy((r: number) => r >= TEXT_FLOOR),
        });
      }
    });

    it(`draws every syntax ink readably on every surface in ${theme}`, () => {
      const inks = tokenHighlightStyle.specs.flatMap((spec) => {
        const ink = token(spec.color as string | undefined);
        return ink === null ? [] : [ink];
      });
      expect(inks.length).toBeGreaterThan(5);
      for (const ink of new Set(inks)) {
        for (const surface of SURFACES) {
          const ratio = contrast(hex(theme, ink), hex(theme, surface));
          expect({ ink, surface, ratio: Number(ratio.toFixed(2)) }).toEqual({
            ink,
            surface,
            ratio: expect.toSatisfy((r: number) => r >= TEXT_FLOOR),
          });
        }
      }
    });

    it(`shows the typing caret on every surface in ${theme}`, () => {
      const caret = token(TOKEN_THEME_RULES[".cm-content"]?.caretColor);
      expect(caret).not.toBeNull();
      for (const surface of SURFACES) {
        // A caret is a UI mark, not text: the 3:1 non-text floor (WCAG 1.4.11).
        const ratio = contrast(hex(theme, caret as string), hex(theme, surface));
        expect({ surface, ratio: Number(ratio.toFixed(2)) }).toEqual({
          surface,
          ratio: expect.toSatisfy((r: number) => r >= 3),
        });
      }
    });
  }
});
