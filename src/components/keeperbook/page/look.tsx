import { useTheme } from "next-themes";
import { type CSSProperties, createContext, useContext, useMemo } from "react";
import { inkColor, paperColor, TEXT_SIZES } from "@/lib/keeperbook/page-style";
import { INKS, type InkName, MARKERS, type TextElement } from "@/lib/keeperbook/types";

const ROLES = ["paper", "desk", "dim", "guide", "dot"] as const;
type Role = InkName | (typeof ROLES)[number];

const isRole = (name: Role): name is (typeof ROLES)[number] =>
  (ROLES as readonly string[]).includes(name);
/** The names the drawing surface reads the same colours by. */
const variable = (name: Role) => (isRole(name) ? `--kb-${name}` : `--kb-ink-${name}`);

/** A colour of the page, as the page's own style has it for the present paper. */
export const pageColor = (name: Role): string => `var(${variable(name)})`;

export interface PageLook {
  readonly dark: boolean;
  /** The page's colours for an element and what is in it; a menu outside the page needs them too. */
  readonly style: CSSProperties;
}

export function lookOf(dark: boolean): PageLook {
  const theme = dark ? "dark" : "light";
  const style: Record<string, string> = {};
  for (const ink of [...INKS, ...MARKERS]) style[variable(ink)] = inkColor(ink, theme);
  for (const role of ROLES) style[variable(role)] = paperColor(role, theme);
  // What a line of room crosses is outlined in keeper's own warning colour.
  style["--kb-warn"] = "var(--held)";
  return { dark, style };
}

/** The dark ground of the River, whatever keeper's day is, and on it the night samples of the inks. */
export const NIGHT = {
  ...lookOf(true).style,
  "--card": "color-mix(in srgb, var(--river-jade-deep) 25%, var(--place-dark))",
  "--secondary": "color-mix(in srgb, var(--foreground) 14%, var(--card))",
  "--accent": "var(--secondary)",
  "--border": "color-mix(in srgb, var(--foreground) 18%, transparent)",
} as CSSProperties;

const Look = createContext<PageLook>(lookOf(false));
export const PageLookProvider = Look.Provider;
export const usePageLook = (): PageLook => useContext(Look);

/** Keeper's own day and night, which the paper follows, and the switch between them. */
export function usePaperTheme(): { readonly look: PageLook; toggle(): void } {
  const { forcedTheme, resolvedTheme, systemTheme, setTheme } = useTheme();
  const dark = (forcedTheme ?? resolvedTheme) === "dark";
  const look = useMemo(() => lookOf(dark), [dark]);
  return {
    look,
    toggle: () => {
      const next = dark ? "light" : "dark";
      // Back to what the device says: from then on keeper follows the device again.
      setTheme(next === systemTheme ? "system" : next);
    },
  };
}

/** What makes the words of a box look the same while they are read and while they are written. */
export function wordStyle(
  element: Pick<TextElement, "ink" | "size">,
  style: { readonly bold: boolean; readonly italic: boolean },
): CSSProperties {
  const { size, line } = TEXT_SIZES[element.size];
  return {
    color: pageColor(element.ink),
    fontSize: size,
    lineHeight: `${line}px`,
    fontWeight: style.bold ? 600 : 400,
    fontStyle: style.italic ? "italic" : "normal",
  };
}

export const WORDS_CLASS =
  "whitespace-pre-wrap font-sans [overflow-wrap:anywhere] [&_[data-link]]:underline [&_b]:font-semibold [&_code]:font-mono [&_mark]:bg-(--kb-ink-mark) [&_mark]:text-inherit [&_ol]:list-decimal [&_ol]:pl-[1.3em] [&_ul:not(.todo)]:list-disc [&_ul]:pl-[1.3em] [&_.done]:line-through";
