/**
 * What goes on beside the screen once Keeperbook was used in this window, or work of it waited when keeper started:
 * closed pages are sent, whatever view is shown, and a window that a newer keeper outran says so.
 */
import { toast } from "sonner";
import { coreClient } from "@/lib/core";
import { createSender, mayGo, onOutrun } from "@/lib/keeperbook/session";

export const OUTRUN_SENTENCE =
  "This window is older than another one of keeper and can’t save pages on this device. Reload it.";
export const NOT_YET_SENTENCE = "A page isn’t saved yet. Reload this window once it is.";

let started = false;

/** Begins it, once for each window. */
export function keepSending(reload: () => void = () => window.location.reload()): void {
  if (started) return;
  started = true;
  createSender(coreClient());
  onOutrun(() => {
    toast.warning(OUTRUN_SENTENCE, {
      id: "keeperbook-outrun",
      duration: Number.POSITIVE_INFINITY,
      action: {
        label: "Reload",
        onClick: (event) => {
          if (mayGo()) return reload();
          // What only this window has would go with it: the message stays.
          event.preventDefault();
          toast.error(NOT_YET_SENTENCE);
        },
      },
    });
  });
}
