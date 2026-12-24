/**
 * Pure file-open mode resolution and menu item construction for the River map
 * (epic-open-and-read, story 1.3; C1-REQ-11, C1-REQ-12).
 *
 * Kept out of `river-view.tsx` so the map stays a thin hook over these rules.
 */
import type { ReactNode } from "react";
import type { RiverMenuEntry } from "./context-menu";

/** Where a file from the map or a search opens. */
export type FileOpenMode = "inside" | "window";

/**
 * Resolve where a file opens:
 * - Hosts that cannot open separate OS file windows (phones) always open inside keeper.
 * - An explicit choice (`"inside"` or `"window"`) always wins when supported.
 * - Otherwise `ui.open_files_in_window` decides (`false` → `"inside"` by default, `true` → `"window"`).
 */
export function resolveFileOpenMode(
  explicit: FileOpenMode | undefined,
  canOpenWindow: boolean,
  openInWindowDefault: boolean,
): FileOpenMode {
  if (!canOpenWindow) return "inside";
  if (explicit !== undefined) return explicit;
  return openInWindowDefault ? "window" : "inside";
}

export interface FileOpenMenuOptions {
  /** Prefix for stable menu item ids (e.g. `"row-"`, `"found-"`, `"map-"`). */
  idPrefix: string;
  /** Optional file title appended to the labels (used in the map Options menu). */
  title?: string;
  /** Whether the host can open a separate OS file window (desktop shell & non-external file). */
  canOpenWindow: boolean;
  /** Whether `ui.open_files_in_window` makes a separate window the default. */
  openInWindowDefault: boolean;
  /** Icon for opening inside keeper. */
  insideIcon: ReactNode;
  /** Icon for opening in a separate window. */
  windowIcon: ReactNode;
  onOpenInside: () => void;
  onOpenWindow: () => void;
}

/**
 * Menu items for opening a file (C1-REQ-12): always puts the current default first with `↵`, and
 * whenever the host supports separate windows also offers the other mode (with `Ctrl ↵` on the
 * separate-window item when inside is the default).
 */
export function fileOpenMenuItems({
  idPrefix,
  title,
  canOpenWindow,
  openInWindowDefault,
  insideIcon,
  windowIcon,
  onOpenInside,
  onOpenWindow,
}: FileOpenMenuOptions): RiverMenuEntry[] {
  const openLabel = title ? `Open ${title}` : "Open";
  const windowLabel = title ? `Open ${title} in a window` : "Open in a window";
  const insideLabel = title ? `Open ${title} inside keeper` : "Open inside keeper";

  if (!canOpenWindow) {
    return [
      {
        kind: "item",
        id: `${idPrefix}open`,
        label: openLabel,
        icon: insideIcon,
        shortcut: "↵",
        onSelect: onOpenInside,
      },
    ];
  }

  if (openInWindowDefault) {
    return [
      {
        kind: "item",
        id: `${idPrefix}open-window`,
        label: windowLabel,
        icon: windowIcon,
        shortcut: "↵",
        onSelect: onOpenWindow,
      },
      {
        kind: "item",
        id: `${idPrefix}open-inside`,
        label: insideLabel,
        icon: insideIcon,
        onSelect: onOpenInside,
      },
    ];
  }

  return [
    {
      kind: "item",
      id: `${idPrefix}open`,
      label: openLabel,
      icon: insideIcon,
      shortcut: "↵",
      onSelect: onOpenInside,
    },
    {
      kind: "item",
      id: `${idPrefix}open-window`,
      label: windowLabel,
      icon: windowIcon,
      shortcut: "Ctrl ↵",
      onSelect: onOpenWindow,
    },
  ];
}
