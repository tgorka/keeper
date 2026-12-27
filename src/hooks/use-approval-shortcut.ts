/**
 * Approval Pane keyboard shortcut (Story 7.3).
 *
 * Wires `⌘3` (Ctrl+3 for non-mac parity) to switch the shell to the Approval Pane
 * primary view, following the app's ad-hoc `window.addEventListener("keydown", …)`
 * shortcut pattern (mirrors {@link useBridgesShortcut}; there is no central
 * registry). `preventDefault` keeps the webview from acting on the chord.
 */
import { useEffect } from "react";
import { readChord } from "@/lib/chord";
import { goToView } from "@/lib/go-to-view";
import { riverFlagsOwnNumberChords } from "@/lib/room/river-state";

export function useApprovalShortcut(): void {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing) {
        return;
      }
      const { mod, option } = readChord(event);
      if (!mod || option || event.key !== "3") {
        return;
      }
      // On Linux with the River active, Alt+1..5 belong to the River's flags everywhere
      // (AR/AD-9, E01-REQ-07).
      if (riverFlagsOwnNumberChords()) {
        return;
      }
      // Don't hijack the chord while the user is typing in a field — swallowing it
      // would yank them to the Approval Pane mid-edit.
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
      goToView("approval");
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);
}
