/**
 * Global summon-hotkey listener (Story 9.4, FR-50; all-in-river E01-REQ-08).
 *
 * The OS-global hotkey is registered in Rust (`tauri-plugin-global-shortcut`); on a
 * raise it emits `keeper://global-hotkey-activated`.
 *
 * - While the River ground is active (`currentRiverState() === "there"`), raising
 *   keeper keeps the window on the exact view or standing room it was left on
 *   instead of pulling the person to Inbox.
 * - Without a River (`"not-here"` / `"not-yet"`), retains the legacy summon behavior:
 *   switches to the Unified Inbox and requests keyboard focus in the chat list via
 *   {@link chatListFocusStore} (leaving the person in place if Inbox is hidden).
 *
 * Registering the listener is best-effort and graceful outside a Tauri webview (jsdom
 * in tests, or a future non-desktop port), mirroring {@link useMenuActions}: a failure
 * just means the hotkey bridge is inert — it never crashes the shell.
 */
import { listen } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { currentRiverState } from "@/lib/room/river-state";
import { chatListFocusStore } from "@/lib/stores/chat-list-focus";
import { hiddenViews } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";

/** The event the Rust hotkey handler emits when it raises the main window. */
export const GLOBAL_HOTKEY_EVENT = "keeper://global-hotkey-activated";

export function useGlobalHotkey(): void {
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    try {
      void listen(GLOBAL_HOTKEY_EVENT, () => {
        // When the River is the ground (E01-REQ-08), raising keeper leaves the window on
        // the exact view or room it was left on instead of pulling the person to Inbox.
        if (currentRiverState() === "there") {
          return;
        }
        // Without a River, retain legacy summon: switch to the Unified Inbox and ask the
        // chat list to focus its first visible row. Where the Inbox is hidden the press has
        // still raised keeper, so leave the person where they were.
        if (hiddenViews().includes("inbox")) {
          return;
        }
        primaryViewStore.getState().setView("inbox");
        chatListFocusStore.getState().requestFocus();
      })
        .then((fn) => {
          if (cancelled) {
            fn();
          } else {
            unlisten = fn;
          }
        })
        // No Tauri host — the hotkey bridge is inert in this environment.
        .catch(logFailure("hotkey.listen"));
    } catch {
      // `listen` can throw synchronously when the Tauri IPC internals are absent.
    }
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}
