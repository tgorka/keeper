/**
 * A press on keeper's notice that an agent needs the person opens that conversation (A4-REQ-01): in the
 * companion's whole window, or in its own window where that was chosen last. Only for the first does
 * keeper's window come forward. Shrink then leads to the map where the person left it, whatever keeper
 * showed when it came up: nothing leads out of the river. What a press on the map opens is not changed.
 *
 * Nothing here answers an agent: the keyboard is not put into the conversation, for whoever types when a
 * notice is pressed did not mean it for T3.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { logFailure, sayFailure } from "@/lib/failure";
import {
  type CompanionTarget,
  companionForward,
  listenNeedPressed,
} from "@/lib/ipc/companion-inside";
import {
  askForNeeds,
  companionInsideStore,
  companionWhere,
  NOT_OPENED,
  openCompanion,
  opensHere,
  showCompanion,
} from "@/lib/stores/companion-inside";
import { RIVER_VIEW } from "@/lib/stores/primary-view";

const forward = () => companionForward().catch(logFailure("companion.need.forward"));

/** The companion in the whole window, from the map as far as the way back is concerned. */
function showWhole(): void {
  showCompanion();
  if (companionInsideStore.getState().cameFrom === RIVER_VIEW) return;
  companionInsideStore.setState({ cameFrom: RIVER_VIEW, fromStone: false });
}

/** The companion's view is there: it is loaded when it is first shown, and hears nothing said before. */
async function viewIsThere(): Promise<void> {
  const until = Date.now() + 10_000;
  while (document.querySelector("[data-slot=companion-inside]") === null && Date.now() < until) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

export async function openNeed(target: CompanionTarget): Promise<void> {
  // Nor does an Enter of theirs press what had the focus in keeper last, a line of the list among it.
  if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
  const several = target.threadId === undefined;
  if (opensHere() && (several || companionWhere() !== "window")) {
    // First: a view that is not on the screen is drawn late.
    await forward();
    // Said before the view is there, which else asks for the companion as it was. Of several it shall:
    // the list shows who waits, wherever their conversations open.
    if (!several) companionInsideStore.setState({ opening: target });
    showWhole();
    if (several) {
      await viewIsThere();
      askForNeeds();
      return;
    }
  }
  try {
    if (await openCompanion(target, { enters: false })) return;
    toast(NOT_OPENED);
  } catch (raw: unknown) {
    sayFailure("companion.need.open", NOT_OPENED)(raw);
  }
  // What went wrong is said in keeper's window.
  await forward();
}

export function useAgentNeed(enabled: boolean): void {
  useEffect(() => {
    if (!enabled) return;
    let live = true;
    let off = () => {};
    listenNeedPressed((target) => void openNeed(target)).then((unlisten) => {
      if (live) off = unlisten;
      else unlisten();
    }, logFailure("companion.need.listen"));
    return () => {
      live = false;
      off();
    };
  }, [enabled]);
}
