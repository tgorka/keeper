/**
 * The way to a draft that waits (all-in-river E03-REQ-04): a notice and the line in a chat lead here.
 * On a healthy desktop River the Drafts stone opens it whole, once an open file and a view over the map
 * let the person go; a person who stays has nothing moved, and nothing waits for them. Everywhere else,
 * on a phone, without a River and while it failed, Approvals has it as ever.
 */
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { landOnRiverNow } from "@/lib/places/requested-place";
import { draftsStoneStore, programRow } from "@/lib/stores/drafts-stone";
import { openInApprovals, rowsMoved } from "@/lib/stores/proposed-drafts";

export const DRAFTS_PLACE_ID = "drafts";

/** Go to the program's draft `id`; `null`: to all that waits. */
export function openDraft(id: string | null): void {
  // Where Approvals is hidden no draft is read or sent: the person is told, and stays.
  if (!viewIsThere("approval")) return;
  const landed = landOnRiverNow(DRAFTS_PLACE_ID, {
    own: true,
    onArrive: () => {
      if (id === null) return;
      // The second half of a double click there falls on nothing here.
      rowsMoved();
      draftsStoneStore.getState().openRow(programRow(id));
    },
  });
  if (landed) return;
  if (id === null) goToView("approval");
  else openInApprovals(id);
}
