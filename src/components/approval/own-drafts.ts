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
 * - **A text is written, sent or taken away only over the words the person had before them,** from the
 *   stone as from Approvals. What the chat holds is looked at as the write's turn comes. Where that is
 *   another text by then it stays, nothing is sent, and the person's words are kept beside it, as begun
 *   over those they had read: neither takes the other's place before the person has seen both.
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
} from "@/lib/draft-writes";
import { logFailure, sayFailure } from "@/lib/failure";
import {
  type ApprovalDraftVm,
  approveDraft,
  clearDraftMirror,
  listPendingDrafts,
  mirrorDraft,
} from "@/lib/ipc/client";
import { ofAccounts } from "@/lib/kept-accounts";
import { keepDraft } from "@/lib/kept-drafts";
import { HeldWords } from "@/lib/kept-texts";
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
/** The words met a newer draft in the room. */
export const KEPT_BESIDE = "This room has a newer draft. Yours is kept with your unsaved texts.";
/** What was thrown away was another text by then. */
export const NEWER_STAYS = "This room has a newer draft, which stays.";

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

/** The value that has the words of a draft from now on: they are of its account, and go with it. */
export const ownWords = (draft: ApprovalDraftVm): HeldWords =>
  new HeldWords("message", wordsKey(draft), () => wordsName(draft), ofAccounts([draft.accountId]));

/** Keep `text`, begun over `base`, beside the draft of its room: among the texts nobody saved. */
export function keepBeside(
  draft: ApprovalDraftVm,
  text: string,
  base: string,
  held = ownWords(draft),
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

/** The rows as somebody who presses a key on one sees them: another text in one of them is another row. */
const orderOf = (rows: readonly ApprovalDraftVm[]): string =>
  rows.map((row) => JSON.stringify([row.accountId, row.roomId, row.body])).join("\n");
const FAILED = "failed";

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
      const order = orderOf(next);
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
      stood(FAILED);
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

/**
 * Delete the draft (local + mirror + marker) where it reads as one of `own`: another text stays, and is
 * listed again. Whether it went; that the disk refused `failed` hears.
 */
async function takeAway(
  { accountId, roomId }: ApprovalDraftVm,
  own: readonly string[],
  failed: (raw: unknown) => void,
): Promise<"went" | "stays" | "failed"> {
  const deleted = ours(() => clearDraft(accountId, roomId, own));
  clearDraftMirror(accountId, roomId).catch(logFailure("approval.clearDraftMirror"));
  draftsStore.getState().mark(accountId, roomId, false);
  try {
    if (!(await deleted)) return "went";
  } catch (raw: unknown) {
    failed(raw);
    return "failed";
  }
  draftsStore.getState().mark(accountId, roomId, true);
  void requery();
  return "stays";
}

// Approve a row: dispatch through the single gate; ONLY on success clear the
// draft locally + mirror + presence marker (a failed send retains everything). An
// in-flight guard keyed by the composite row key drops a rapid double ⌘Enter so
// the same draft never dispatches twice (P4). On success the row is optimistically
// removed so it can't be re-triggered and doesn't flicker back if the clear races
// the re-query. Whether it went; `first` may say that it does not go.
async function onApprove(draft: ApprovalDraftVm, first: () => Promise<boolean>): Promise<boolean> {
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
    if (!(await first())) return false;
    try {
      await approveDraft(draft.accountId, draft.roomId, draft.body);
    } catch {
      toast.error("Couldn't send this draft. It's still here — try again.");
      return false;
    }
    void takeAway(draft, [draft.body], logFailure("approval.clearDraft"));
    leftAt = Date.now();
    removeRow(draft.accountId, draft.roomId);
    return true;
  } finally {
    ownDraftsStore.setState(({ sending }) => ({ sending: sending.filter((one) => one !== key) }));
  }
}

/**
 * What a press of Send does, on the stone as in Approvals: `words`, as they stand there, go once, while
 * the room still holds `over`, the text the person read. They are written into the draft first, so that
 * no text is held nowhere while it is on its way; `written` hears of that. Whether they went.
 */
export function sendWords(
  draft: ApprovalDraftVm,
  words = draft.body,
  over = draft.body,
  written: () => void = () => {},
): Promise<boolean> {
  return onApprove({ ...draft, body: words }, async () => {
    const found = await keepWords(draft, words, [over], {
      go: true,
      says: "keeper couldn't save the draft, so nothing was sent.",
    });
    if (found === "written") written();
    // Sent elsewhere, it would go a second time; changed there, nobody read it here.
    else if (found !== "failed") toast.error(NOT_SENT_CHANGED);
    return found === "written";
  });
}

/**
 * Undo: `words`, which were thrown away over `over`, wait again as the draft of their room (local + marker
 * + mirror). Where a newer one stands there by now both stay. The words were begun over nothing else than
 * themselves, so whoever opens the draft next is shown the two.
 */
export async function putBack(draft: ApprovalDraftVm, words: string, over: string): Promise<void> {
  const says = "keeper couldn't restore the draft.";
  const found = await keepWords(draft, words, [over, words], { says });
  if (found !== "failed") draftsStore.getState().mark(draft.accountId, draft.roomId, true);
  if (found === "written") return;
  keepBeside(draft, words, words);
  if (found !== "failed") toast(KEPT_BESIDE);
}

/** The 5 s in which what was thrown away can be had again. */
function offerUndo(draft: ApprovalDraftVm, words: string, over: string): void {
  toast("Draft discarded", {
    duration: 5000,
    action: { label: "Undo", onClick: () => void putBack(draft, words, over) },
  });
}

const notDiscarded = sayFailure("approval.discard", "keeper couldn't discard the draft.");

// Discard a row: remove local + mirror + marker immediately (and drop the row
// optimistically), behind a 5 s undo toast that fully restores the draft (local +
// marker + mirror). `over` is the text the person had read.
export function onDiscard(draft: ApprovalDraftVm, over = draft.body): void {
  void takeAway(draft, [over], notDiscarded).then((done) => {
    if (done === "stays") toast(NEWER_STAYS);
    if (done === "failed") void requery();
  });
  removeRow(draft.accountId, draft.roomId);
  offerUndo(draft, over, over);
}

/**
 * Throw away `words`, as they stand on the stone, with the draft they were begun over. The row goes once
 * the draft has: another text that stands there by now is shown in its place, and nothing is said to be
 * thrown away. Whether it was.
 */
export async function discardWords(
  draft: ApprovalDraftVm,
  words: string,
  over: string,
): Promise<boolean> {
  const done = await takeAway(draft, [over, words], notDiscarded);
  if (done !== "went") {
    void requery();
    return false;
  }
  removeRow(draft.accountId, draft.roomId);
  offerUndo(draft, words, over);
  return true;
}

/** The row says `body` from now on, as its reader knows: it did not move. */
function reads(draft: ApprovalDraftVm, body: string): void {
  setRows((prev) => prev.map((row) => (isOf(draft)(row) ? { ...row, body } : row)));
  if (ordered !== null && ordered !== FAILED) ordered = orderOf(ownDraftsStore.getState().rows);
}

// Save an inline edit: a trimmed-empty body discards (identical to ⌘⌫), otherwise
// persist via the normal draft save + mirror path. `over` is the text the edit was begun over: the
// row may say another one by now, under the editor.
export function onSaveEdit(draft: ApprovalDraftVm, nextBody: string, over = draft.body): void {
  if (nextBody.trim().length === 0) {
    onDiscard(draft, over);
    return;
  }
  if (nextBody === over) {
    return;
  }
  // Reflect the new body locally so the preview updates before the re-query.
  if (draft.body === over) reads(draft, nextBody);
  void keepWords(draft, nextBody, [over]).then((found) => {
    if (found === "written") return;
    keepBeside(draft, nextBody, over);
    if (found !== "failed") toast(KEPT_BESIDE);
  });
}

/**
 * Write the person's `words` into the draft of the room, begun in this very moment, where it still reads
 * as one of `over`. Where it was sent or thrown away meanwhile they are the room's draft anew, as a
 * composer keeps again what another window's message took away (D-53); but not where they `go` out next.
 * What came of it; that the disk refused `says` tells.
 */
export async function keepWords(
  draft: ApprovalDraftVm,
  words: string,
  over: readonly string[],
  { go = false, says = "keeper couldn't save the draft." }: { go?: boolean; says?: string } = {},
): Promise<Replaced | "failed"> {
  const { accountId, roomId } = draft;
  let found: Replaced;
  try {
    found = await ours(() =>
      replaceDraft(accountId, roomId, words, over, { orNone: !go, label: wordsName(draft) }),
    );
  } catch (raw: unknown) {
    sayFailure("approval.saveEdit", says)(raw);
    return "failed";
  }
  if (found !== "written") {
    // The list does not have what stands there.
    void requery();
    return found;
  }
  reads(draft, words);
  if (listedOf(draft) === undefined) {
    // It had gone, and is a draft anew.
    draftsStore.getState().mark(accountId, roomId, true);
    void requery();
  }
  // What goes out next is not told to the other devices as unsent.
  if (!go) mirrorDraft(accountId, roomId, words).catch(logFailure("approval.mirrorDraft"));
  return found;
}

/** Test-only: the rows came to rest. */
export function restOwnForTest(): void {
  leftAt = 0;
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
