/**
 * keeper's look in the companion window (CO/AD-9, E01-REQ-14).
 *
 * The companion window shows T3 Code's own web client. That client keeps a
 * person's themes in the page's own storage, as `{id, label, appearance,
 * colors, variants}` with one colour per role below; keeper's document-start
 * script (`init.js`) stores the theme this file describes there and picks it,
 * for that window only. Nothing is written into T3's home, and no other T3
 * client changes.
 *
 * Every role is a keeper token NAME, never a colour: the colours are read from
 * `src/index.css` (`:root` light, `.dark` dark), and `keeper-theme.json` is
 * what {@link companionTheme} makes of them, held equal to it by
 * `theme.test.ts` (`UPDATE=1` rewrites it).
 */

/** Every colour role of T3 Code 0.1.17's stored theme, in its order. */
export const T3_ROLES = [
  "canvas",
  "chrome",
  "toolbar",
  "toolbarForeground",
  "toolbarBorder",
  "toolbarControl",
  "toolbarControlForeground",
  "toolbarControlHover",
  "surface",
  "surfaceRaised",
  "surfaceOverlay",
  "text",
  "textMuted",
  "border",
  "input",
  "focus",
  "accent",
  "accentForeground",
  "secondary",
  "secondaryForeground",
  "muted",
  "mutedForeground",
  "placeholder",
  "secondaryLabel",
  "iconMuted",
  "error",
  "errorForeground",
  "errorSurface",
  "warning",
  "warningForeground",
  "warningSurface",
  "update",
  "updateForeground",
  "updateSurface",
  "accentSurface",
  "accentSurfaceForeground",
  "messageSurface",
  "messageForeground",
  "messageAction",
  "messageActionForeground",
  "messageActionHover",
  "codeBackground",
  "codeForeground",
  "searchMatchBackground",
  "searchMatchForeground",
  "searchMatchActiveBackground",
  "searchMatchActiveForeground",
  "sidebar",
  "sidebarForeground",
  "sidebarMutedForeground",
  "sidebarControlSurface",
  "sidebarRowHover",
  "sidebarRowActive",
  "sidebarRowSelected",
  "sidebarBorder",
  "terminalBackground",
  "terminalForeground",
  "terminalCursor",
  "terminalSelection",
  "terminalScrollbar",
  "terminalScrollbarHover",
] as const;

export type T3Role = (typeof T3_ROLES)[number];

/**
 * The keeper token each role wears. The whole look follows keeper's room:
 * the one lamp (`--primary`) is the send button, the focus ring, the cursor
 * and the active search hit; the drawers are `--sidebar*`; state keeps its
 * hues (`--destructive`, `--held`); a hit is `--search-highlight*`. A state
 * surface is a raised neutral: the state's own colour is its text, never a
 * tint keeper has no token for.
 */
export const ROLE_TOKENS: Readonly<Record<T3Role, string>> = {
  canvas: "background",
  chrome: "card",
  toolbar: "card",
  toolbarForeground: "foreground",
  toolbarBorder: "border",
  toolbarControl: "secondary",
  toolbarControlForeground: "secondary-foreground",
  toolbarControlHover: "accent",
  surface: "card",
  surfaceRaised: "secondary",
  surfaceOverlay: "popover",
  text: "foreground",
  textMuted: "muted-foreground",
  border: "border",
  input: "input",
  focus: "ring",
  accent: "primary",
  accentForeground: "primary-foreground",
  secondary: "secondary",
  secondaryForeground: "secondary-foreground",
  muted: "muted",
  mutedForeground: "muted-foreground",
  placeholder: "muted-foreground",
  secondaryLabel: "muted-foreground",
  iconMuted: "faint",
  error: "destructive",
  errorForeground: "background",
  errorSurface: "secondary",
  warning: "held",
  warningForeground: "held-foreground",
  warningSurface: "secondary",
  update: "primary",
  updateForeground: "primary-foreground",
  updateSurface: "secondary",
  accentSurface: "accent",
  accentSurfaceForeground: "accent-foreground",
  messageSurface: "secondary",
  messageForeground: "secondary-foreground",
  messageAction: "primary",
  messageActionForeground: "primary-foreground",
  messageActionHover: "ring",
  codeBackground: "secondary",
  codeForeground: "foreground",
  searchMatchBackground: "search-highlight",
  searchMatchForeground: "search-highlight-foreground",
  searchMatchActiveBackground: "primary",
  searchMatchActiveForeground: "primary-foreground",
  sidebar: "sidebar",
  sidebarForeground: "sidebar-foreground",
  sidebarMutedForeground: "muted-foreground",
  sidebarControlSurface: "sidebar-accent",
  sidebarRowHover: "sidebar-accent",
  sidebarRowActive: "sidebar-accent",
  sidebarRowSelected: "sidebar-accent",
  sidebarBorder: "sidebar-border",
  terminalBackground: "background",
  terminalForeground: "foreground",
  terminalCursor: "primary",
  terminalSelection: "border",
  terminalScrollbar: "border",
  terminalScrollbarHover: "faint",
};

/**
 * The keeper token each kind of code wears, as keeper's own editor draws it
 * (`src/lib/codemirror-tokens.ts`): without these T3 Code draws code in its
 * own colours, a violet among them.
 */
export const SYNTAX_TOKENS: Readonly<Record<string, string>> = {
  foreground: "foreground",
  variable: "foreground",
  title: "foreground",
  operator: "muted-foreground",
  punctuation: "muted-foreground",
  comment: "bot-ink-olive",
  keyword: "bot-ink-madder",
  tag: "bot-ink-madder",
  string: "bot-ink-clay",
  "string.escape": "bot-ink-ochre",
  "string.regex": "bot-ink-ochre",
  number: "bot-ink-verdigris",
  type: "bot-ink-verdigris",
  namespace: "bot-ink-verdigris",
  function: "bot-ink-steel",
  boolean: "bot-ink-lapis",
  constant: "bot-ink-lapis",
  property: "bot-ink-lapis",
  attribute: "bot-ink-lapis",
  link_uri: "bot-ink-lapis",
};

/** keeper's tokens by name (without `--`), per theme. */
export interface Tokens {
  light: Record<string, string>;
  dark: Record<string, string>;
}

export type Colors = Record<T3Role, string>;
export type Syntax = Record<string, { color: string }>;

/** A theme as T3 Code stores it in `t3code:themes:v1`. */
export interface StoredTheme {
  id: string;
  label: string;
  appearance: "light" | "dark";
  colors: Colors;
  variants: { light: Colors };
  syntax: { dark: Syntax; light: Syntax };
}

/** The id keeper's theme is stored and picked under. */
export const THEME_ID = "keeper";

/** The custom properties declared directly in the first `selector { … }` block of `css`. */
function block(css: string, selector: string): Record<string, string> {
  const start = css.search(new RegExp(`(^|\\n)${selector.replace(".", "\\.")}\\s*\\{`));
  if (start < 0) throw new Error(`no ${selector} block`);
  const open = css.indexOf("{", start);
  const close = css.indexOf("\n}", open);
  if (close < 0) throw new Error(`unterminated ${selector} block`);
  const body = css.slice(open + 1, close).replace(/\/\*[\s\S]*?\*\//g, "");
  const tokens: Record<string, string> = {};
  for (const m of body.matchAll(/--([a-z0-9-]+)\s*:\s*([^;]+);/g)) {
    tokens[m[1]] = m[2].trim();
  }
  return tokens;
}

/** `value` with every `var(--x)` replaced from `theme`. */
function resolve(value: string, theme: Record<string, string>, depth = 0): string {
  if (depth > 8) throw new Error(`a token refers to itself: ${value}`);
  return value.replace(/var\(--([a-z0-9-]+)\)/g, (_, name: string) => {
    const found = theme[name];
    if (found === undefined) throw new Error(`no token --${name}`);
    return resolve(found, theme, depth + 1);
  });
}

/**
 * keeper's tokens read from the text of `src/index.css`: `:root` is light,
 * `.dark` is `:root` with its own values over it.
 */
export function readTokens(css: string): Tokens {
  const root = block(css, ":root");
  const dark = { ...root, ...block(css, ".dark") };
  const resolved = (theme: Record<string, string>) =>
    Object.fromEntries(Object.entries(theme).map(([k, v]) => [k, resolve(v, theme)]));
  return { light: resolved(root), dark: resolved(dark) };
}

function worn(theme: Record<string, string>, token: string, by: string): string {
  const value = theme[token];
  if (value === undefined) throw new Error(`no token --${token} for ${by}`);
  return value;
}

function colors(theme: Record<string, string>): Colors {
  const out = {} as Colors;
  for (const role of T3_ROLES) out[role] = worn(theme, ROLE_TOKENS[role], role);
  return out;
}

function syntax(theme: Record<string, string>): Syntax {
  return Object.fromEntries(
    Object.entries(SYNTAX_TOKENS).map(([kind, token]) => [
      kind,
      { color: worn(theme, token, kind) },
    ]),
  );
}

/** keeper's theme for T3 Code: dark, with its light variant. */
export function companionTheme(tokens: Tokens): StoredTheme {
  return {
    id: THEME_ID,
    label: "keeper",
    appearance: "dark",
    colors: colors(tokens.dark),
    variants: { light: colors(tokens.light) },
    syntax: { dark: syntax(tokens.dark), light: syntax(tokens.light) },
  };
}
