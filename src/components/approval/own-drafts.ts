/**
 * The person's own drafts that wait, and what a press does with one (Story 7.3): taken out of the
 * Approval Pane, so that the pane and the Drafts stone on the map (all-in-river E03-REQ-04) have one
 * list, one guard and one set of sends in flight. The pane may stand in a room over that stone: a
 * draft that is on its way from one of them is not sent again from the other.
 *
 * Bodies are authoritative in Rust, and are held here only while somebody looks at them. **One rule
 * says when the list is true, and who may write over what:**
 *
 * - **An answer counts only when it was asked for while no write of a draft was under way in this
 *   window.** As a write begins, what was asked before counts no more, and the list is asked for anew
 *   once every write has landed (`draft-writes.ts` knows). A send, a discard and a save of this page
 *   change the rows themselves, so for them that is needed only where a question was open.
 * - **It is asked for again whenever somebody else may have changed it:** a chat of this window wrote,
 *   this window came to the front (the messages window writes in its own page), the person came back to
 *   the map, the accounts changed, or a room is called something else.
 * - **A text is written, sent or taken away only over the words the person had before them.** What the
 *   chat holds is looked at as the write's turn comes. Where that is another text by then it stays,
 *   nothing is sent, and the person's words are kept beside it. Approvals' editor of one row alone
 *   writes over what is there, as it always did.
 * - **Every write goes through the chat's one line of writes,** and begins in the very moment it is asked
 *   for: a composer that opens the chat next reads after it.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import {
  clearDraft,
  draftsWritten,
  followDraftWrites,
  hasActiveChatWrites,
  type Replaced,
  replaceDraft,
  saveDraft,
} from "@/lib/draft-writes";
import { logFailure, sayFailure } from "@/lib/failure";
import {
  type ApprovalDraftVm,
  approveDraft,
  clearDraftMirror,
  listPendingDrafts,
  mirrorDraft,
} from "@/lib/ipc/client";
import { keepDraft } from "@/lib/kept-drafts";
import type { HeldWords } from "@/lib/kept-texts";
import { useAccountsStore } from "@/lib/stores/accounts";
import { draftsStore, usePendingDraftKeys } from "@/lib/stores/drafts";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  followRooms,
  meantForAnother,
  rowsJustMoved,
  useDrafted,
} from "@/lib/stores/proposed-drafts";

/** What another window wrote is saved by then, once this one is in front again. */
export const SETTLED_MS = 400;

/** Where the room holds other words by the time Send is pressed: they were not read. */
export const NOT_SENT_CHANGED = "This draft changed somewhere else, so nothing was sent.";
/** Undo met a newer draft in the room. */
export const KEPT_BESIDE =
  "This room has a newer draft. The one you threw away is kept with your unsaved texts.";

/** A stable composite key for one draft row (`` `${accountId} ${roomId}` ``). */
export function rowKey(accountId: string, roomId: string): string {
  return `${accountId} ${roomId}`;
}

/** What the room is called; `null` until this device knows, for Rust gives its id then. */
export const roomNameOf = ({ displayName, roomId }: ApprovalDraftVm): string | null =>
  displayName === roomId ? null : displayName;

/** The key and the name the words of a draft are kept by, beside it. */
export const wordsKey = ({ accountId, roomId }: ApprovalDraftVm) =>
  JSON.stringify(["message", accountId, roomId]);
export const wordsName = (draft: ApprovalDraftVm) => `Message for ${roomNameOf(draft) ?? "a room"}`;

/** Keep `text`, begun over `base`, beside the draft of its room: among the texts nobody saved. */
export function keepBeside(
  draft: ApprovalDraftVm,
  text: string,
  base: string,
  held?: HeldWords,
  version?: number,
): void {
  const [key, name] = [wordsKey(draft), wordsName(draft)];
  keepDraft({ key, kind: "message", text, base, name }, held, version);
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
const isOf =
  ({ accountId, roomId }: Pick<ApprovalDraftVm, "accountId" | "roomId">) =>
  (row: ApprovalDraftVm) =>
    row.accountId === accountId && row.roomId === roomId;
/** The draft of that room as it is listed now. */
export const listedOf = (draft: Pick<ApprovalDraftVm, "accountId" | "roomId">) =>
  ownDraftsStore.getState().rows.find(isOf(draft));

// When the rows last moved: another stands where one stood, and a press meant for that one, or the
// second half of a double tap, would send it.
let leftAt = 0;
// The rows' order as it was last read.
let ordered: string | null = null;

/** The questions in their order, and the newest that was answered or does not count any more. */
let asks = 0;
let answered = 0;
/** The question asked in this very task: whoever else asks in it hears the same answer. */
let asking: Promise<void> | null = null;
/** The question that is asked once every write has landed. */
let waits: Promise<void> | null = null;
/** How many look at the list: an answer that comes when nobody does is let go of. */
let followers = 0;

// Depending on the serialized keys (not the size) catches a net-zero add+remove.
function stood(order: string): void {
  if (ordered !== null && ordered !== order) leftAt = Date.now();
  ordered = order;
}

/** Read the authoritative rows anew; settles once they were read, or were not. */
export function requery(): Promise<void> {
  if (waits !== null) return waits;
  if (hasActiveChatWrites()) {
    waits = draftsWritten().then(() => {
      waits = null;
      return followers === 0 ? undefined : requery();
    });
    return waits;
  }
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
    if (asking === now) asking = null;
  });
  return now;
}

/** Whether the write that begins now is one of this page's, whose rows say already what it does. */
let isOurs = false;

/** Do `write`, whose outcome the rows are given here. */
function ours<T>(write: () => T): T {
  isOurs = true;
  try {
    return write();
  } finally {
    isOurs = false;
  }
}

/** A write of some chat's draft begins: what was asked before counts no more. */
function writeBegan(): void {
  const wasOpen = asks > answered;
  answered = asks;
  asking = null;
  if (wasOpen || !isOurs) void requery();
}

// Optimistically drop a row from the local list (approve success / discard) so it
// can't be re-triggered and doesn't flicker back if a fire-and-forget clear races
// the re-query. The P2 re-query re-adds it if the draft is in fact still pending.
function removeRow(accountId: string, roomId: string): void {
  setRows((prev) => prev.filter((r) => !isOf({ accountId, roomId })(r)));
}

/** Delete the draft (local + mirror + marker) where it reads as one of `own`: another text stays. */
function takeAway(
  { accountId, roomId }: ApprovalDraftVm,
  own: readonly string[],
  failed: (raw: unknown) => void,
): void {
  ours(() => clearDraft(accountId, roomId, own))
    .then((stays) => {
      if (stays) draftsStore.getState().mark(accountId, roomId, true);
      if (stays) void requery();
    })
    .catch((raw: unknown) => {
      failed(raw);
    });
  clearDraftMirror(accountId, roomId).catch(logFailure("approval.clearDraftMirror"));
  draftsStore.getState().mark(accountId, roomId, false);
}

// Approve a row: dispatch through the single gate; ONLY on success clear the
// draft locally + mirror + presence marker (a failed send retains everything). An
// in-flight guard keyed by the composite row key drops a rapid double ⌘Enter so
// the same draft never dispatches twice (P4). On success the row is optimistically
// removed so it can't be re-triggered and doesn't flicker back if the clear races
// the re-query. Whether it went; `first` may say that it does not go.
export async function onApprove(
  draft: ApprovalDraftVm,
  first?: () => Promise<boolean>,
): Promise<boolean> {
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
    if (first !== undefined && !(await first())) return false;
    try {
      await approveDraft(draft.accountId, draft.roomId, draft.body);
    } catch {
      toast.error("Couldn't send this draft. It's still here — try again.");
      return false;
    }
    takeAway(draft, [draft.body], logFailure("approval.clearDraft"));
    leftAt = Date.now();
    removeRow(draft.accountId, draft.roomId);
    return true;
  } finally {
    ownDraftsStore.setState(({ sending }) => ({ sending: sending.filter((one) => one !== key) }));
  }
}

/**
 * What a press of Send on the stone does: `words`, as they stand there, go once, while the room still
 * holds `over`, the text the person read. They are written into the draft first, so that no text is held
 * nowhere while it is on its way; `written` hears of that. Whether they went.
 */
export function sendWords(
  draft: ApprovalDraftVm,
  words: string,
  over: string,
  written: () => void,
): Promise<boolean> {
  return onApprove({ ...draft, body: words }, async () => {
    const found = await keepWords(draft, words, over, true);
    if (found === "written") written();
    // Sent elsewhere, it would go a second time; changed there, nobody read it here.
    else if (found !== "failed") toast.error(NOT_SENT_CHANGED);
    return found === "written";
  });
}

/**
 * Make `draft` wait again, with its text (local + marker + mirror). It awaits `saveDraft` before
 * re-marking presence so the restore can't race the re-query into a transient absent state.
 */
export async function putBack(draft: ApprovalDraftVm): Promise<void> {
  const now = listedOf(draft);
  if (now !== undefined && now.body !== draft.body) {
    keepBeside(draft, draft.body, now.body);
    toast(KEPT_BESIDE);
    return;
  }
  await saveDraft(draft.accountId, draft.roomId, draft.body, wordsName(draft)).catch(
    sayFailure("approval.undoDiscard", "keeper couldn't restore the draft."),
  );
  draftsStore.getState().mark(draft.accountId, draft.roomId, true);
  mirrorDraft(draft.accountId, draft.roomId, draft.body).catch(logFailure("approval.mirrorDraft"));
}

// Discard a row: remove local + mirror + marker immediately (and drop the row
// optimistically), behind a 5 s undo toast that fully restores the draft (local +
// marker + mirror), with `words`, as they stood where it was thrown away.
export function onDiscard(draft: ApprovalDraftVm, words = draft.body): void {
  const failed = sayFailure("approval.discard", "keeper couldn't discard the draft.");
  takeAway(draft, [draft.body, words], (raw) => {
    failed(raw);
    void requery();
  });
  removeRow(draft.accountId, draft.roomId);
  toast("Draft discarded", {
    duration: 5000,
    action: {
      label: "Undo",
      onClick: () => void putBack({ ...draft, body: words }),
    },
  });
}

/** The row says `body` from now on. */
const reads = (draft: ApprovalDraftVm, body: string) =>
  setRows((prev) => prev.map((row) => (isOf(draft)(row) ? { ...row, body } : row)));

// Save an inline edit: a trimmed-empty body discards (identical to ⌘⌫), otherwise
// persist via the normal draft save + mirror path.
export function onSaveEdit(draft: ApprovalDraftVm, nextBody: string): void {
  if (nextBody.trim().length === 0) {
    onDiscard(draft);
    return;
  }
  if (nextBody === draft.body) {
    return;
  }
  ours(() => saveDraft(draft.accountId, draft.roomId, nextBody, wordsName(draft))).catch(
    sayFailure("approval.saveEdit", "keeper couldn't save the draft."),
  );
  mirrorDraft(draft.accountId, draft.roomId, nextBody).catch(logFailure("approval.mirrorDraft"));
  // Reflect the new body locally so the preview updates before the re-query.
  reads(draft, nextBody);
}

/**
 * Write the person's `words` into the draft of the room, begun in this very moment, where it still reads
 * as `over`. Where it was sent or thrown away meanwhile they are the room's draft anew, as a composer
 * keeps again what another window's message took away (D-53); but not where they `go` out next. What came
 * of it; that the disk refused is said.
 */
export async function keepWords(
  draft: ApprovalDraftVm,
  words: string,
  over: string,
  go = false,
): Promise<Replaced | "failed"> {
  const { accountId, roomId } = draft;
  let found: Replaced;
  try {
    found = await ours(() =>
      replaceDraft(accountId, roomId, words, over, { orNone: !go, label: wordsName(draft) }),
    );
  } catch (raw: unknown) {
    const sentence = go
      ? "keeper couldn't save the draft, so nothing was sent."
      : "keeper couldn't save the draft.";
    sayFailure("approval.saveEdit", sentence)(raw);
    return "failed";
  }
  if (found !== "written") {
    // The list does not have what stands there.
    void requery();
    return found;
  }
  reads(draft, words);
  draftsStore.getState().mark(accountId, roomId, true);
  if (listedOf(draft) === undefined) void requery();
  // What goes out next is not told to the other devices as unsent.
  if (!go) mirrorDraft(accountId, roomId, words).catch(logFailure("approval.mirrorDraft"));
  return found;
}

let stop: (() => void) | null = null;

/** Hear of everything that may have changed the drafts, until the answer is called. */
function hear(): () => void {
  const leaveWrites = followDraftWrites(writeBegan);
  const leaveRooms = followRooms(() => void requery());
  const leaveView = primaryViewStore.subscribe(({ view }, before) => {
    if (view !== before.view && view === RIVER_VIEW) void requery();
  });
  // The messages window writes and sends drafts too (D-53), and says so in its own page alone.
  let settled: ReturnType<typeof setTimeout> | undefined;
  const onFocus = () => {
    clearTimeout(settled);
    settled = setTimeout(() => void requery(), SETTLED_MS);
  };
  window.addEventListener("focus", onFocus);
  return () => {
    leaveWrites();
    leaveRooms();
    leaveView();
    clearTimeout(settled);
    window.removeEventListener("focus", onFocus);
  };
}

/** Hold the list while the answer is not called; the last to look away lets go of every text. */
function follow(): () => void {
  followers += 1;
  stop ??= hear();
  return () => {
    followers -= 1;
    if (followers > 0) return;
    stop?.();
    stop = null;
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
