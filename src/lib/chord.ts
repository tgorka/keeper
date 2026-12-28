/**
 * keeper's app-shortcut modifier, decided once for every shortcut hook (Lane L).
 *
 * Rust says which chord style this build speaks (`PlatformVm.desktop.chord`,
 * `keeper_core::platform::desktop`); this file is the one place the front turns
 * that answer into "is the app modifier held" — never a per-component guess.
 *
 * - **Apple** (macOS, and the default before Rust answered): the app modifier
 *   is ⌘ — or Ctrl, which every hook has always accepted as the non-Mac twin —
 *   and the second modifier is ⌥.
 * - **Linux**: the owner's ruling is Alt for keeper's own shortcuts. Because ⌥
 *   *is* Alt there, the second modifier of a ⌘⌥ chord becomes Ctrl
 *   (`⌘⌥N` → Ctrl+Alt+N), so ⌘N (Alt+N) and ⌘⌥N stay two chords. Super is
 *   never read: the compositor owns it. AltGr (Polish letters, ą ę ś…) is not
 *   Alt, so typing a diacritic never fires a shortcut.
 *
 * Text editing inside fields and editors keeps the platform's Ctrl
 * conventions (Ctrl+C/V/X/Z/A, Ctrl+arrows, CodeMirror's `Mod-s`), and
 * pointer selection keeps Ctrl-click: only keeper's app-level chords move.
 */
import { platformStore } from "@/lib/stores/platform";

/** The modifier keys of a keyboard or pointer event. */
export interface ModifierKeys {
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  getModifierState?(key: string): boolean;
}

/** What an event holds, in keeper's chord vocabulary. */
export interface Chord {
  /** The app modifier: ⌘ on a Mac (or Ctrl), Alt on Linux. */
  mod: boolean;
  /** The second modifier of a ⌘⌥ chord: ⌥ on a Mac, Ctrl on Linux. */
  option: boolean;
}

/**
 * Whether a question or a dialog of keeper's is open: the keys behind it wait until it is answered. One that is out of reach itself, on
 * the map under a view that covers it, holds back nothing: nobody could answer it there.
 */
export const underDialog = (): boolean =>
  [...document.querySelectorAll('[role="dialog"], [role="alertdialog"], [aria-modal="true"]')].some(
    (one) => one.closest("[inert]") === null,
  );

/** Whether this build binds keeper's shortcuts the Linux way. */
export function linuxChords(): boolean {
  return platformStore.getState().desktop?.chord === "linux";
}

/** Read an event's modifiers as keeper's app chord on this build. */
export function readChord(event: ModifierKeys): Chord {
  if (!linuxChords()) {
    return { mod: event.metaKey || event.ctrlKey, option: event.altKey };
  }
  const altGraph = event.getModifierState?.("AltGraph") === true;
  return { mod: event.altKey && !event.metaKey && !altGraph, option: event.ctrlKey };
}
