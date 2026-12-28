/** What keeper says of a panel that is not where it was said from: in a notice over the window. */
import { toast } from "sonner";
import {
  dismissedState,
  KEPT_SENTENCE,
  logSaved,
  undoDismissal,
  whyNot,
} from "@/lib/stores/a2ui/saved-states";

/** Long enough to be read, reached and pressed; it waits while the pointer or the focus is on it. */
const UNDO_MS = 12_000;

/** A copy was drawn beside; `name` is the state's, which the person gave or keeper. */
export function sayBeside(name: string): void {
  toast(`“${name}” is restored beside.`, {
    description: "No agent is listening to the new panel.",
  });
}

/** After the person's dismissal of `surfaceId`: where its last state is, and the way back. */
export async function sayDismissed(surfaceId: string): Promise<void> {
  const state = await dismissedState(surfaceId).catch((error: unknown) => {
    logSaved("a2ui.dismissed", error);
    return null;
  });
  // Nothing is said to be kept that is not.
  if (state === null) return;
  toast(KEPT_SENTENCE, {
    id: `a2ui-dismissed-${surfaceId}`,
    duration: UNDO_MS,
    action: {
      label: "Undo",
      onClick: () => {
        void undoDismissal(state).catch((error: unknown) => {
          logSaved("a2ui.dismissed", error);
          toast.error(whyNot(error, "keeper could not bring the panel back."));
        });
      },
    },
  });
}
