import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { applyTheme } from "./theme";
import tokens from "./tokens.json";

/** The token of `src/index.css` each of the host's names falls back to. */
const KEEPERS = {
  "--color-background-primary": "--background",
  "--color-background-tertiary": "--muted",
  "--color-text-primary": "--foreground",
  "--color-text-secondary": "--muted-foreground",
  "--color-text-danger": "--destructive",
  "--color-border-primary": "--border",
  "--color-border-secondary": "--input",
  "--color-ring-primary": "--ring",
};

/** The tokens of one theme's block in `src/index.css`. */
function declared(selector: string): Record<string, string> {
  const css = readFileSync("src/index.css", "utf8");
  const from = css.indexOf(`\n${selector} {`);
  const block = css.slice(from, css.indexOf("\n}", from));
  return Object.fromEntries(
    [...block.matchAll(/^\s*(--[\w-]+): (#[0-9a-f]+);/gm)].map(([, name, value]) => [name, value]),
  );
}

describe("the atlas card's colours", () => {
  const root = document.createElement("html");
  const color = (name: string) => root.style.getPropertyValue(name);

  beforeEach(() => {
    vi.stubGlobal("CSS", { supports: (_property: string, value: string) => value !== "nonsense" });
    root.removeAttribute("style");
  });
  afterEach(() => vi.unstubAllGlobals());

  it.each([
    ["light", ":root"],
    ["dark", ".dark"],
  ] as const)("falls back to keeper's %s tokens", (theme, selector) => {
    const css = declared(selector);
    const expected = Object.fromEntries(
      Object.entries(KEEPERS).map(([name, token]) => [name, css[token]]),
    );
    expect(tokens[theme]).toEqual(expected);
    applyTheme(root, { theme });
    expect(color("--color-text-primary")).toBe(css["--foreground"]);
    expect(root.style.colorScheme).toBe(theme);
  });

  const variables = {
    "--color-background-primary": "white",
    "--color-text-primary": "black",
    "--font-sans": "Inter",
  };

  it("takes the host's, and keeper's for one it does not give or a browser cannot read", () => {
    applyTheme(root, {
      theme: "dark",
      styles: {
        variables: {
          ...variables,
          "--color-ring-primary": "nonsense",
          "--color-text-secondary": "var(--x, url(file))",
        },
      },
    });
    expect(color("--color-text-secondary")).toBe(tokens.dark["--color-text-secondary"]);
    expect(color("--color-text-primary")).toBe("black");
    expect(color("--color-ring-primary")).toBe(tokens.dark["--color-ring-primary"]);
    expect(color("--color-text-danger")).toBe(tokens.dark["--color-text-danger"]);
    expect(color("--font-sans")).toBe("Inter");
    applyTheme(root, { theme: "light" });
    expect(color("--color-text-primary")).toBe(tokens.light["--color-text-primary"]);
    expect(color("--font-sans")).toBe("");
  });

  it("puts no colour of the host's on a ground that is not the host's", () => {
    const { "--color-background-primary": _ground, ...rest } = variables;
    applyTheme(root, { theme: "light", styles: { variables: rest } });
    expect(color("--color-text-primary")).toBe(tokens.light["--color-text-primary"]);
  });
});
