/**
 * Bridges keyboard shortcut (Story 6.1).
 *
 * Wires `⌘4` (Ctrl+4 for non-mac parity) to switch the shell to the Bridges
 * primary view, following the app's ad-hoc `window.addEventListener("keydown", …)`
 * shortcut pattern (mirrors {@link useSearchShortcuts}; there is no central
 * registry). `preventDefault` keeps the webview from acting on the chord.
 */
import { useEffect } from "react";
import { readChord } from "@/lib/chord";
import { goToView } from "@/lib/go-to-view";
import { riverFlagsOwnNumberChords } from "@/lib/room/river-state";

export function useBridgesShortcut(): void {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) {
        return;
      }
      const { mod, option } = readChord(event);
      if (!mod || option || event.key !== "4") {
        return;
      }
      // On Linux with the River active, Alt+1..5 belong to the River's flags everywhere
      // (AR/AD-9, E01-REQ-07).
      if (riverFlagsOwnNumberChords()) {
        return;
      }
      // Don't hijack the chord while the user is typing in a field — swallowing it
      // would yank them to Bridges mid-edit.
      const target = event.target as HTMLElement | null;
      if (
        target !== null &&
        (target.isContentEditable ||
          target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT")
      ) {
        return;
      }
      event.preventDefault();
      goToView("bridges");
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
}
