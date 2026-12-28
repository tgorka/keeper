/**
 * keeper's search key: ⌘K, Alt+K on Linux (Story 9.1; all-in-river E04-REQ-06).
 *
 * Where a healthy River stands, under whatever the person is in, a room, an open
 * file, the menu, it unfolds the River's one search: that finds the places of keeper
 * and, behind `>`, the palette's commands. Without one it toggles the single
 * always-mounted command palette, and so it does under a dialog, which the search
 * could not take the focus from. On the map itself the River hears the key first.
 *
 * Wired following the app's ad-hoc `window.addEventListener("keydown", …)`
 * shortcut pattern (there is no central registry — mirrors
 * {@link import("./use-new-chat-shortcut").useNewChatShortcut}). `preventDefault` so
 * the webview never runs a native ⌘K binding.
 *
 * Unlike the other shortcut hooks this one deliberately does NOT guard against
 * text-edit fields: ⌘K is unambiguous and the palette is a global finder that must
 * open even from the composer. Toggling means a second ⌘K closes it (the palette
 * itself owns Esc). Opening it never stacks on another dialog — the palette is a
 * modal overlay that closes anything below it (modal depth ≤ 1).
 */
import { useEffect } from "react";
import { readChord, underDialog } from "@/lib/chord";
import { openRiverSearch } from "@/lib/room/river-state";
import { commandPaletteStore } from "@/lib/stores/command-palette";

export function useCommandPaletteShortcut(): void {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      // Ignore keydowns mid-IME/dead-key composition so composing users never
      // mis-toggle the palette (the composition's committed key is what counts).
      if (event.isComposing) {
        return;
      }
      // ⌘⌥K is Quick Capture, not the palette (`@/lib/chord`).
      const { mod, option } = readChord(event);
      if (!mod || option || event.key.toLowerCase() !== "k") {
        return;
      }
      event.preventDefault();
      if (underDialog() || !openRiverSearch()) commandPaletteStore.getState().toggle();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
}
