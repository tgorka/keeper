/**
 * The person's own drafts that wait, and what a press does with one (Story 7.3): taken out of the
 * Approval Pane, so that the pane and the Drafts stone on the map (all-in-river E03-REQ-04) have one
 * list, one guard and one set of sends in flight. The pane may stand in a room over that stone: a
 * draft that is on its way from one of them is not sent again from the other.
 *
 * Bodies are authoritative in Rust: the row list comes from `listPendingDrafts` (re-queried whenever
 * the presence set changes), and is held here only while somebody looks at it.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure, sayFailure } from "@/lib/failure";
import {
  type ApprovalDraftVm,
  approveDraft,
  clearDraft,
  clearDraftMirror,
  listPendingDrafts,
  mirrorDraft,
  saveDraft,
} from "@/lib/ipc/client";
import { useAccountsStore } from "@/lib/stores/accounts";
import { draftsStore, usePendingDraftKeys } from "@/lib/stores/drafts";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { meantForAnother, rowsJustMoved, useDrafted } from "@/lib/stores/proposed-drafts";

/** A stable composite key for one draft row (`` `${accountId} ${roomId}` ``). */
export function rowKey(accountId: string, roomId: string): string {
  return `${accountId} ${roomId}`;
}

export interface OwnDraftsState {
  rows: ApprovalDraftVm[];
  /** Whether `rows` were read at all: until then nobody knows that there are none. */
  read: boolean;
  // Distinguishes a genuinely empty pane from a failed query: on a query error we
  // keep the last-known rows and flag this so the empty branch shows a retry
  // affordance instead of the "nothing waiting" copy (Story 7.3, P6).
  queryFailed: boolean;
  // Approvals in flight, by composite row key: a rapid double ⌘Enter must not
  // dispatch the same draft twice (Story 7.3, P4).
  sending: readonly string[];
}

const NOTHING = { rows: [], read: false, queryFailed: false } satisfies Partial<OwnDraftsState>;

export const ownDraftsStore = createStore<OwnDraftsState>()(() => ({ ...NOTHING, sending: [] }));

const setRows = (change: (rows: ApprovalDraftVm[]) => ApprovalDraftVm[]) =>
  ownDraftsStore.setState(({ rows }) => ({ rows: change(rows) }));

// When the rows last moved: another stands where one stood, and a press meant for that one, or the
// second half of a double tap, would send it.
let leftAt = 0;
// The rows' order as it was last read.
let ordered: string | null = null;

/** The questions in their order, and the newest that was answered: an older answer changes nothing. */
let asks = 0;
let answered = 0;
/** The question asked in this very task: whoever else asks in it hears the same answer. */
let asking: Promise<void> | null = null;
/** How many look at the list: an answer that comes when nobody does is let go of. */
let followers = 0;

// Depending on the serialized keys (not the size) catches a net-zero add+remove.
function stood(order: string): void {
  if (ordered !== null && ordered !== order) leftAt = Date.now();
  ordered = order;
}

/** Read the authoritative rows anew; settles once they were read, or were not. */
export function requery(): Promise<void> {
  if (asking !== null) return asking;
  asks += 1;
  const turn = asks;
  const now = listPendingDrafts()
    .then((next) => {
      if (turn <= answered || followers === 0) return;
      const order = next.map((row) => rowKey(row.accountId, row.roomId)).join("\n");
      answered = turn;
      // Rows that came or went by themselves moved the others under the pointer.
      stood(order);
      ownDraftsStore.setState({ rows: next, read: true, queryFailed: false });
    })
    .catch((raw: unknown) => {
      logFailure("approval.listDrafts")(raw);
      if (turn <= answered || followers === 0) return;
      answered = turn;
      // A query failure leaves the last-known rows in place rather than blanking
      // the airlock, and flags the failure so the empty branch offers a retry.
      // The banner that says so moves them too.
      stood("failed");
      ownDraftsStore.setState({ queryFailed: true });
    });
  asking = now;
  queueMicrotask(() => {
    asking = null;
  });
  return now;
}

// Optimistically drop a row from the local list (approve success / discard) so it
// can't be re-triggered and doesn't flicker back if a fire-and-forget clear races
// the re-query. The P2 re-query re-adds it if the draft is in fact still pending.
function removeRow(accountId: string, roomId: string): void {
  setRows((prev) => prev.filter((r) => !(r.accountId === accountId && r.roomId === roomId)));
}

// Approve a row: dispatch through the single gate; ONLY on success clear the
// draft locally + mirror + presence marker (a failed send retains everything). An
// in-flight guard keyed by the composite row key drops a rapid double ⌘Enter so
// the same draft never dispatches twice (P4). On success the row is optimistically
// removed so it can't be re-triggered and doesn't flicker back if the clear races
// the re-query. Whether it went.
export async function onApprove(draft: ApprovalDraftVm): Promise<boolean> {
  const key = rowKey(draft.accountId, draft.roomId);
  if (
    ownDraftsStore.getState().sending.includes(key) ||
    rowsJustMoved() ||
    meantForAnother(leftAt)
  ) {
    return false;
  }
  ownDraftsStore.setState(({ sending }) => ({ sending: [...sending, key] }));
  try {
    try {
      await approveDraft(draft.accountId, draft.roomId, draft.body);
    } catch {
      toast.error("Couldn't send this draft. It's still here — try again.");
      return false;
    }
    clearDraft(draft.accountId, draft.roomId).catch(logFailure("approval.clearDraft"));
    clearDraftMirror(draft.accountId, draft.roomId).catch(logFailure("approval.clearDraftMirror"));
    draftsStore.getState().mark(draft.accountId, draft.roomId, false);
    leftAt = Date.now();
    removeRow(draft.accountId, draft.roomId);
    return true;
  } finally {
    ownDraftsStore.setState(({ sending }) => ({ sending: sending.filter((one) => one !== key) }));
  }
}

/**
 * Make `draft` wait again, with its text (local + marker + mirror). It awaits `saveDraft` before
 * re-marking presence so the restore can't race the re-query into a transient absent state.
 */
export async function putBack(draft: ApprovalDraftVm): Promise<void> {
  await saveDraft(draft.accountId, draft.roomId, draft.body).catch(
    sayFailure("approval.undoDiscard", "keeper couldn't restore the draft."),
  );
  draftsStore.getState().mark(draft.accountId, draft.roomId, true);
  mirrorDraft(draft.accountId, draft.roomId, draft.body).catch(logFailure("approval.mirrorDraft"));
}

// Discard a row: remove local + mirror + marker immediately (and drop the row
// optimistically), behind a 5 s undo toast that fully restores the draft (local +
// marker + mirror).
export function onDiscard(draft: ApprovalDraftVm): void {
  clearDraft(draft.accountId, draft.roomId).catch(
    sayFailure("approval.discard", "keeper couldn't discard the draft."),
  );
  clearDraftMirror(draft.accountId, draft.roomId).catch(logFailure("approval.clearDraftMirror"));
  draftsStore.getState().mark(draft.accountId, draft.roomId, false);
  removeRow(draft.accountId, draft.roomId);
  toast("Draft discarded", {
    duration: 5000,
    action: {
      label: "Undo",
      onClick: () => void putBack(draft),
    },
  });
}

// Save an inline edit: a trimmed-empty body discards (identical to ⌘⌫), otherwise
// persist via the normal draft save + mirror path. Whether the draft has it now.
export async function onSaveEdit(draft: ApprovalDraftVm, nextBody: string): Promise<boolean> {
  if (nextBody.trim().length === 0) {
    onDiscard(draft);
    return true;
  }
  if (nextBody === draft.body) {
    return true;
  }
  const saved = saveDraft(draft.accountId, draft.roomId, nextBody).then(
    () => true,
    (raw: unknown) => {
      sayFailure("approval.saveEdit", "keeper couldn't save the draft.")(raw);
      return false;
    },
  );
  mirrorDraft(draft.accountId, draft.roomId, nextBody).catch(logFailure("approval.mirrorDraft"));
  // Reflect the new body locally so the preview updates before the re-query.
  setRows((prev) =>
    prev.map((r) =>
      r.accountId === draft.accountId && r.roomId === draft.roomId ? { ...r, body: nextBody } : r,
    ),
  );
  return await saved;
}

/**
 * What the person wrote stays theirs as they leave it: `words` are the draft of its room from now on,
 * also where that draft went meanwhile, as a composer keeps again what another window's message took
 * away (D-53). Whether they are.
 */
export async function keepWords(draft: ApprovalDraftVm, words: string): Promise<boolean> {
  if (!(await onSaveEdit(draft, words))) return false;
  draftsStore.getState().mark(draft.accountId, draft.roomId, true);
  // Whoever quits waits for the words, and not for the list.
  void requery();
  return true;
}

/** Hold the list while the answer is not called; the last to look away lets go of every text. */
function follow(): () => void {
  followers += 1;
  return () => {
    followers -= 1;
    if (followers > 0) return;
    // What is still asked is answered to nobody, and who comes next begins anew.
    answered = asks;
    asking = null;
    leftAt = 0;
    ordered = null;
    ownDraftsStore.setState(NOTHING);
  };
}

/** The person's own drafts, held while the component is there and `on`. */
export function useOwnDrafts(on = true): OwnDraftsState {
  // A stable serialization of the presence-set CONTENTS (not just its size): a
  // simultaneous add+remove that nets a size change of zero still changes this
  // string, so the re-query below never goes stale (Story 7.3, P2).
  const pendingKeys = usePendingDraftKeys();
  // An account that signed out has no drafts any more. The markers may not say so: only the list of chats
  // fills them, and on the map that may never have been opened.
  const accountKey = useAccountsStore(({ accounts }) =>
    accounts.map(({ accountId }) => accountId).join("\n"),
  );
  useEffect(() => (on ? follow() : undefined), [on]);
  // Re-query the authoritative rows on mount and whenever the presence-set contents
  // change (any draft add/remove/replace anywhere), or the accounts do.
  useEffect(() => {
    // Reference `pendingKeys` so this effect legitimately re-runs on every presence
    // change (a change means a draft appeared/vanished/moved → re-query Rust).
    void pendingKeys;
    void accountKey;
    if (on) void requery();
  }, [pendingKeys, accountKey, on]);
  return useStore(ownDraftsStore);
}

/**
 * Whether the map has a Drafts stone to load (`feeds.tsx`): not where Approvals is hidden, and nothing is
 * asked for before the map has drawn. It is here, and not with the feeds, for the map's first load.
 */
export function useDraftsWanted(_given: object, drawn: boolean): boolean {
  const hidden = useHiddenViews().includes("approval");
  return useDraftsWait(drawn && !hidden) && !hidden;
}

/**
 * Whether a draft waits, a program's or the person's own, or it is not known that none does: then there
 * is something for the Drafts stone to say. The person's own are asked for while `on`.
 */
export function useDraftsWait(on = true): boolean {
  const { rows, queryFailed } = useOwnDrafts(on);
  const programs = useDrafted(({ drafts, failed }) => failed !== null || (drafts?.length ?? 0) > 0);
  return programs || rows.length > 0 || queryFailed;
}
