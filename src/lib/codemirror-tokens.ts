/**
 * CodeMirror's chrome and syntax colours, drawn in keeper's tokens.
 *
 * # Why this exists
 *
 * Every colour CodeMirror ships is a light theme's unless the editor is told it
 * is dark through `EditorView.darkTheme`, and no editor here ever was. So when
 * keeper started following the system's appearance, the parts CodeMirror paints
 * itself stayed light inside a dark window: the completion menu was `#f5f5f5`
 * under the editor's own near-white text (1.13:1, unreadable), a config file's
 * gutter was a light-grey strip, and `defaultHighlightStyle`'s inks — `#708`,
 * `#219`, `#a11` — sat at 1.5–2.5:1 on the dark background.
 *
 * Telling CodeMirror the theme would only swap one foreign palette for another
 * (`#333338` menus) and need a reconfigure on every flip. Pointing its colours
 * at the CSS variables instead means `.dark` on the root restyles a mounted
 * editor live, with no listener, and the editor looks like the rest of keeper in
 * both themes.
 *
 * Selectors repeat the base themes' shapes on purpose: a theme outranks a base
 * theme only at equal specificity, so `li[aria-selected]` under the completion
 * list has to be spelled the way `@codemirror/autocomplete` spells it.
 *
 * The syntax inks are the bot identity palette (Story 61.7), already the
 * graph legend's: seven hues with one hex per theme, each chosen to clear
 * 4.5:1 on the darkest surface it can land on.
 */
import { HighlightStyle } from "@codemirror/language";
import type { Extension } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { tags } from "@lezer/highlight";

const TOOLTIP_BORDER = "1px solid var(--border)";

/**
 * Menus, hover hints, gutters, the active line and match highlights. Exported
 * as data so a test can measure every text/fill pair it declares.
 */
export const TOKEN_THEME_RULES: Record<string, Record<string, string>> = {
  // CodeMirror's light base theme sets `caretColor: black` on the content and
  // neither editor draws its own cursor, so in dark the caret was 1.11:1.
  ".cm-content": { caretColor: "var(--foreground)" },
  ".cm-tooltip": {
    backgroundColor: "var(--popover)",
    color: "var(--popover-foreground)",
    border: TOOLTIP_BORDER,
    borderRadius: "6px",
  },
  ".cm-tooltip-section:not(:first-child)": { borderTop: TOOLTIP_BORDER },
  ".cm-tooltip-autocomplete ul li[aria-selected]": {
    background: "var(--accent)",
    color: "var(--accent-foreground)",
  },
  ".cm-tooltip-autocomplete-disabled ul li[aria-selected]": {
    background: "var(--muted)",
    color: "var(--muted-foreground)",
  },
  ".cm-completionDetail": { color: "var(--muted-foreground)" },
  ".cm-gutters": {
    backgroundColor: "var(--background)",
    color: "var(--muted-foreground)",
    borderColor: "var(--border)",
  },
  ".cm-activeLine": { backgroundColor: "color-mix(in oklch, var(--accent) 60%, transparent)" },
  ".cm-activeLineGutter": { backgroundColor: "var(--accent)", color: "var(--foreground)" },
  ".cm-searchMatch": {
    backgroundColor: "var(--search-highlight)",
    color: "var(--search-highlight-foreground)",
  },
  // The current match is the same highlight, ringed: a second fill would read
  // as a note's own `==mark==`, which is drawn in `--mark`.
  ".cm-searchMatch.cm-searchMatch-selected": {
    backgroundColor: "var(--search-highlight)",
    boxShadow: "inset 0 0 0 1px var(--search-highlight-foreground)",
  },
  ".cm-selectionMatch": {
    backgroundColor: "color-mix(in oklch, var(--primary) 18%, transparent)",
  },
};

export const tokenTheme: Extension = EditorView.theme(TOKEN_THEME_RULES);

/** `defaultHighlightStyle`'s tag map, with every ink swapped for a token. */
export const tokenHighlightStyle = HighlightStyle.define([
  { tag: tags.meta, color: "var(--muted-foreground)" },
  { tag: tags.link, textDecoration: "underline" },
  { tag: tags.heading, textDecoration: "underline", fontWeight: "bold" },
  { tag: tags.emphasis, fontStyle: "italic" },
  { tag: tags.strong, fontWeight: "bold" },
  { tag: tags.strikethrough, textDecoration: "line-through" },
  { tag: tags.keyword, color: "var(--bot-ink-madder)" },
  {
    tag: [tags.atom, tags.bool, tags.url, tags.contentSeparator, tags.labelName],
    color: "var(--bot-ink-lapis)",
  },
  { tag: [tags.literal, tags.inserted], color: "var(--bot-ink-verdigris)" },
  { tag: [tags.string, tags.deleted], color: "var(--bot-ink-clay)" },
  {
    tag: [tags.regexp, tags.escape, tags.special(tags.string)],
    color: "var(--bot-ink-ochre)",
  },
  { tag: tags.definition(tags.variableName), color: "var(--bot-ink-steel)" },
  { tag: tags.local(tags.variableName), color: "var(--bot-ink-lapis)" },
  { tag: [tags.typeName, tags.namespace], color: "var(--bot-ink-verdigris)" },
  { tag: tags.className, color: "var(--bot-ink-steel)" },
  { tag: [tags.special(tags.variableName), tags.macroName], color: "var(--bot-ink-steel)" },
  { tag: tags.definition(tags.propertyName), color: "var(--bot-ink-lapis)" },
  { tag: tags.comment, color: "var(--bot-ink-olive)" },
  { tag: tags.invalid, color: "var(--destructive)" },
]);
