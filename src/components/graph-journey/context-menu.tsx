/**
 * What opens a River context menu, and what one holds. It is drawn by `river-menu.tsx`, which comes with
 * the first one opened. The browser's own menus stay on editable fields and when text is selected.
 */
import type { ComponentType, ReactNode } from "react";
import type { PressedPart } from "./pressed";

export type RiverMenuEntry =
  | {
      kind: "item";
      id: string;
      label: string;
      icon?: ReactNode;
      /** Drawn after the label, and part of what the item is called. */
      end?: ReactNode;
      shortcut?: string;
      /** ARIA key shortcut token (e.g. `"Alt+A"`), paired with an `aria-hidden` visual shortcut hint. */
      keyShortcuts?: string;
      /** Optional tooltip text on the menu item button. */
      title?: string;
      disabled?: boolean;
      /** Why it is off, said under it: it can still be reached, to be read. */
      why?: string;
      /** What it is called once that was asked; `null` leaves the label. */
      renamed?(): Promise<string | null>;
      /** A choice that is on or off, and which it is. */
      checked?: boolean;
      /** A switch the menu stays open after: `checked` turns in place. */
      stays?: boolean;
      /** One sentence under it. */
      hint?: string;
      onSelect(meta?: { keyboard?: boolean; activationKey?: string }): void;
    }
  | {
      kind: "separator";
      id: string;
    }
  /** What has to be asked first: its entries stand here once they are known. */
  | { kind: "later"; id: string; load(): Promise<RiverMenuEntry[]> }
  /** Items that another part of keeper draws among these, as `.journey-context-item`s: they may change and unfold while the menu is open. */
  | { kind: "part"; id: string; Part: ComponentType<MenuPartProps> }
  /** What the menu does not stand without, for coming in later it would move the rest under the pointer: the entry it is once it is here. */
  | { kind: "awaited"; id: string; part: PressedPart<RiverMenuEntry> };

export interface MenuPartProps {
  /** Closes the menu, gives the focus back to what had it, and then does `then`: what that opens returns the focus there. */
  leave(then: () => void): void;
}

export interface RiverMenuState {
  /** The toggle button, if any, handles its own second click. */
  trigger?: HTMLButtonElement;
  x: number;
  y: number;
  /** `x` is where its right edge stands: it hangs from a button at the right of a bar. */
  end?: boolean;
  label: string;
  entries: RiverMenuEntry[];
}

/**
 * Whether a `contextmenu` event landed on an editable control or active text selection where the
 * platform's native cut/copy/paste menu should stay untouched.
 */
export function wantsNativeContextMenu(target: EventTarget | null): boolean {
  if (target instanceof HTMLElement) {
    if (target.isContentEditable) return true;
    const tag = target.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  }
  if (target instanceof Node) {
    const root = target.getRootNode();
    if (
      root instanceof ShadowRoot &&
      "getSelection" in root &&
      typeof (root as ShadowRoot & { getSelection(): Selection | null }).getSelection === "function"
    ) {
      const shadowSel = (root as ShadowRoot & { getSelection(): Selection | null })
        .getSelection()
        ?.toString();
      if (shadowSel && shadowSel.trim().length > 0) return true;
    }
  }
  const selection = typeof window !== "undefined" ? window.getSelection()?.toString() : "";
  return Boolean(selection && selection.trim().length > 0);
}

/** Coordinates for a `contextmenu` event: pointer position, or target centre for keyboard invoke. */
export function menuPoint(event: {
  clientX: number;
  clientY: number;
  currentTarget: EventTarget | null;
}): { x: number; y: number } {
  if (event.clientX !== 0 || event.clientY !== 0) {
    return { x: event.clientX, y: event.clientY };
  }
  if (event.currentTarget instanceof HTMLElement) {
    const rect = event.currentTarget.getBoundingClientRect();
    return { x: Math.round(rect.left + rect.width / 2), y: Math.round(rect.top + rect.height / 2) };
  }
  return { x: 16, y: 16 };
}
