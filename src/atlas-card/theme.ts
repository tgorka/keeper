/**
 * The card's colours and font (E04-REQ-03, "At home"): the host's theme variables, by the names MCP
 * Apps gives them, and keeper's own tokens where the host gives none.
 *
 * `tokens.json` repeats the few tokens of `src/index.css` the card needs, because importing that file
 * would bring all of Tailwind into a page of 64 KiB; `theme.test.ts` holds the two together.
 */
import tokens from "./tokens.json";

export type Theme = "light" | "dark";
type ColorName = keyof (typeof tokens)["light"];

const COLORS = Object.keys(tokens.light) as ColorName[];
/** Without these two of the host's, its other colours could stand on keeper's ground unread. */
const PAIR: readonly ColorName[] = ["--color-background-primary", "--color-text-primary"];
/** The host's other variables, each with the property it must be a value of; `card.css` has the rest. */
const OTHERS = [
  ["--font-sans", "font-family"],
  ["--border-radius-md", "border-radius"],
] as const;

function isFields(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

/** What a browser takes as any property's value unread, and what names another file. */
const REFERS = /\b(var|env|attr|url)\(/i;

/** `value` when a browser reads it as `property`: a value it does not read would leave no colour. */
function readable(property: string, value: unknown): string | null {
  return typeof value === "string" && !REFERS.test(value) && CSS.supports(property, value)
    ? value
    : null;
}

/** Puts the theme of a host's whole context on `root`; an absent theme is the frame's own. */
export function applyTheme(root: HTMLElement, context: Record<string, unknown>): void {
  const dark = root.ownerDocument.defaultView?.matchMedia("(prefers-color-scheme: dark)").matches;
  const theme: Theme =
    context.theme === "light" || context.theme === "dark" ? context.theme : dark ? "dark" : "light";
  const styles = isFields(context.styles) ? context.styles : {};
  const given = isFields(styles.variables) ? styles.variables : {};
  const hostColors = PAIR.every((name) => readable("color", given[name]) !== null);

  root.style.colorScheme = theme;
  for (const name of COLORS) {
    const color = hostColors ? readable("color", given[name]) : null;
    root.style.setProperty(name, color ?? tokens[theme][name]);
  }
  for (const [name, property] of OTHERS) {
    const value = readable(property, given[name]);
    if (value === null) root.style.removeProperty(name);
    else root.style.setProperty(name, value);
  }
}
