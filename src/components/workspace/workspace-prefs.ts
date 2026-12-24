/**
 * Device-local layout preferences and fold shortcut for {@link FileWorkspace}
 * (epic-open-and-read, story 1.5; C1-REQ-16, C1-REQ-19, CV/AD-8).
 *
 * Width and folded state are remembered per device via `localStorage` with an
 * in-memory fallback (matching `src/components/companion-chat/draft-storage.ts`).
 */
import { type ModifierKeys, readChord } from "@/lib/chord";

export const DEFAULT_ASIDE_WIDTH = 380;
export const MIN_ASIDE_WIDTH = 280;
export const MAX_ASIDE_WIDTH = 720;
export const NARROW_BREAKPOINT_PX = 900;
export const KEYBOARD_RESIZE_STEP = 24;
export const KEYBOARD_RESIZE_LARGE_STEP = 64;

const WIDTH_PREFIX = "keeper:workspace-aside-width:";
const FOLDED_PREFIX = "keeper:workspace-aside-folded:";

interface SimpleStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

const memoryFallback = new Map<string, string>();
const fallbackStore: SimpleStorage = {
  getItem: (key) => memoryFallback.get(key) ?? null,
  setItem: (key, value) => {
    memoryFallback.set(key, value);
  },
  removeItem: (key) => {
    memoryFallback.delete(key);
  },
};

function storage(): SimpleStorage {
  try {
    const candidate = typeof window !== "undefined" ? window.localStorage : undefined;
    if (
      candidate &&
      typeof candidate.getItem === "function" &&
      typeof candidate.setItem === "function" &&
      typeof candidate.removeItem === "function"
    ) {
      return candidate;
    }
  } catch {
    // Fall back to in-memory map if localStorage is unavailable.
  }
  return fallbackStore;
}

/** Upper width bound given the workspace container's pixel width. */
export function maxAsideWidthFor(containerWidth: number): number {
  if (!Number.isFinite(containerWidth) || containerWidth <= 0) {
    return MAX_ASIDE_WIDTH;
  }
  return Math.max(MIN_ASIDE_WIDTH, Math.min(MAX_ASIDE_WIDTH, Math.floor(containerWidth * 0.6)));
}

/** Clamp a candidate aside width within the safe bounds for `containerWidth`. */
export function clampAsideWidth(width: number, containerWidth = 0): number {
  const max = maxAsideWidthFor(containerWidth);
  if (!Number.isFinite(width)) return DEFAULT_ASIDE_WIDTH;
  return Math.round(Math.min(max, Math.max(MIN_ASIDE_WIDTH, width)));
}

export function readWorkspaceWidth(persistKey: string): number {
  try {
    const raw = storage().getItem(`${WIDTH_PREFIX}${persistKey}`);
    if (raw === null) return DEFAULT_ASIDE_WIDTH;
    const parsed = Number(raw);
    return Number.isFinite(parsed) ? clampAsideWidth(parsed) : DEFAULT_ASIDE_WIDTH;
  } catch {
    return DEFAULT_ASIDE_WIDTH;
  }
}

export function writeWorkspaceWidth(persistKey: string, width: number): void {
  try {
    storage().setItem(`${WIDTH_PREFIX}${persistKey}`, String(clampAsideWidth(width)));
  } catch {
    // Ignore storage errors.
  }
}

export function readWorkspaceFolded(persistKey: string): boolean {
  try {
    return storage().getItem(`${FOLDED_PREFIX}${persistKey}`) === "1";
  } catch {
    return false;
  }
}

export function writeWorkspaceFolded(persistKey: string, folded: boolean): void {
  try {
    storage().setItem(`${FOLDED_PREFIX}${persistKey}`, folded ? "1" : "0");
  } catch {
    // Ignore storage errors.
  }
}

/** Test-only: clear persisted workspace width and folded state for `persistKey`. */
export function resetWorkspacePrefsForTest(persistKey = "file-workspace"): void {
  try {
    storage().removeItem(`${WIDTH_PREFIX}${persistKey}`);
    storage().removeItem(`${FOLDED_PREFIX}${persistKey}`);
  } catch {
    // Ignore storage errors.
  }
  memoryFallback.delete(`${WIDTH_PREFIX}${persistKey}`);
  memoryFallback.delete(`${FOLDED_PREFIX}${persistKey}`);
}

/**
 * Single chord that folds and restores the docked workspace aside:
 * `⌘\` (or `Ctrl+\`) on Apple builds, `Alt+\` on Linux builds via `readChord`.
 * Verified free against `palette_actions` and all river/viewer shortcuts.
 */
export function isWorkspaceFoldShortcut(
  event: ModifierKeys & { key: string; code?: string; shiftKey: boolean; isComposing?: boolean },
): boolean {
  if (event.isComposing === true) return false;
  const { mod, option } = readChord(event);
  if (!mod || option || event.shiftKey) return false;
  return event.key === "\\" || event.code === "Backslash";
}

export function workspaceFoldShortcutLabel(linux: boolean): string {
  return linux ? "Alt \\" : "⌘\\";
}

export function workspaceFoldAriaKeyShortcuts(linux: boolean): string {
  return linux ? "Alt+\\" : "Meta+\\ Control+\\";
}
