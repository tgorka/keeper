/**
 * A press on keeper's notice that an agent needs the person opens that conversation (A4-REQ-01), the
 * same way as a press on its row and in the same place: here, or in the companion's own window. Only
 * where it opens here does keeper's window come forward. Nothing here answers an agent: the keyboard is
 * not put into the conversation, for whoever types when a notice is pressed did not mean it for T3.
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
  companionWhere,
  NOT_OPENED,
  openCompanion,
} from "@/lib/stores/companion-inside";

const forward = () => companionForward().catch(logFailure("companion.need.forward"));

export async function openNeed(target: CompanionTarget): Promise<void> {
  // First: a view that is not on the screen is drawn late.
  if (companionWhere() === "here") await forward();
  // Several wait: the list shows who.
  if (target.threadId === undefined) askForNeeds();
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
