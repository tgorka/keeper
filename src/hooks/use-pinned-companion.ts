/**
 * Desktop lifecycle for the pinned companion conversation (Story 2.3):
 * hydrates `companion.pinned` at shell mount and surfaces refusals emitted by
 * the Rust global shortcut or `keeper://companion/pinned` deep link as toasts.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { logFailure } from "@/lib/failure";
import { listenPinnedOpenFailed } from "@/lib/ipc/client";
import { hydratePinnedCompanion } from "@/lib/stores/pinned-companion";

export function usePinnedCompanionSync(enabled: boolean): void {
  useEffect(() => {
    if (!enabled) return;
    void hydratePinnedCompanion();
    let active = true;
    let stop: (() => void) | null = null;
    void listenPinnedOpenFailed((message) => {
      toast.error(message);
    })
      .then((unlisten) => {
        if (active) stop = unlisten;
        else unlisten();
      })
      .catch(logFailure("companion.pinned.listen"));
    return () => {
      active = false;
      stop?.();
    };
  }, [enabled]);
}
