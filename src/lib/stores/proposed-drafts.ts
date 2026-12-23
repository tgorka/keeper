/**
 * The drafts other programs left, as this window holds them (D-52): a mirror of `messages.drafts`,
 * apart from the person's own unsent text (`drafts.ts`), which no draft here ever changes.
 *
 * keeper's module keeps the drafts and knows no room; this puts to each the room its address leads to,
 * on which accounts, as Rust reads it ({@link roomsAt}). One read serves whoever looks in this window
 * ({@link followDrafted}).
 *
 * Nothing here sends by itself. {@link sendDrafted} is what a press of Send does: keeper is told that
 * it begins, the text goes through the messenger's one gate as any approved draft does, and keeper is
 * told what came of it. A stop in between is found again as a draft that may have gone.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { isCoreError } from "@/lib/core";
import { isACommand } from "@/lib/drafted-text";
import { logFailure, sayFailure } from "@/lib/failure";
import { approveDraft } from "@/lib/ipc/client";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDraftState } from "@/lib/ipc/gen/MessagesDraftState";
import type { MessagesDraftsVm } from "@/lib/ipc/gen/MessagesDraftsVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { roomsAt } from "@/lib/ipc/messenger/addresses";
import { nextDrafts, settleDraft, waitingDrafts } from "@/lib/ipc/messenger/drafts";
import { accountsStore } from "@/lib/stores/accounts";
import { syncErrorMessage } from "@/lib/stores/sync";

/** Between two waits, so that a list that changes all the time is not all this window does. */
export const BETWEEN_MS = 250;
/** After a read that failed, ever more rarely. */
const AGAIN_MS = [2_000, 5_000, 15_000, 30_000];
/**
 * For so long after a draft left the list nothing is done with another: the next one stands where it
 * stood, and the second half of a double click falls on it.
 */
export const RIPE_MS = 500;

export const DRAFTED_NOT_READ = "The drafts from other programs could not be read.";
export const DRAFTED_NOT_SENT = "Couldn't send this draft. It's still here — try again.";
const NOT_BEGUN = "keeper couldn't begin to send this draft, so nothing was sent.";
const NOT_CLEARED = "keeper couldn't take this draft off the list.";
export const DRAFTED_NOT_TAKEN =
  "The text is in your message, but keeper couldn't take the draft off its list. Look in Approvals whether it was sent already.";

export interface ProposedDraftsState {
  /** Oldest first; `null` until they were read. */
  drafts: readonly MessagesDraftVm[] | null;
  /** Why the list may not be how things are now. */
  failed: string | null;
  /** The person's accounts in the room of an address, by the address; none until it was looked up. */
  rooms: Readonly<Record<string, readonly AddressedRoomVm[]>>;
  /** What the person changed a draft's text to, by its id: kept while this window is open. */
  edits: Readonly<Record<string, string>>;
  /** The drafts this window is sending now. */
  sending: readonly string[];
}

const NOTHING: ProposedDraftsState = {
  drafts: null,
  failed: null,
  rooms: {},
  edits: {},
  sending: [],
};

export const proposedDraftsStore = createStore<ProposedDraftsState>()(() => NOTHING);

/** The revision of the list shown, and the newest one heard of: an older answer changes nothing. */
let shown = 0;
let newest = 0;
/** When a draft last left the list. */
let leftAtMs = 0;
/** The drafts something is being done with: one thing at a time, however often it is pressed. */
const acting = new Set<string>();

/** Show `drafts`, and forget what was held of those that are gone. */
function show(drafts: readonly MessagesDraftVm[]): void {
  const { drafts: before, edits } = proposedDraftsStore.getState();
  const stands = new Set(drafts.map(({ id }) => id));
  if (before?.some(({ id }) => !stands.has(id))) leftAtMs = Date.now();
  proposedDraftsStore.setState({
    drafts,
    edits: Object.fromEntries(Object.entries(edits).filter(([id]) => stands.has(id))),
  });
}

/** Which of the person's accounts are in the rooms of `drafts`, now. */
async function lookUpRooms(drafts: readonly MessagesDraftVm[]): Promise<void> {
  const addresses = [...new Set(drafts.map(({ room }) => room))];
  if (addresses.length === 0) {
    proposedDraftsStore.setState({ rooms: {} });
    return;
  }
  try {
    const read = await roomsAt(addresses);
    proposedDraftsStore.setState({
      rooms: Object.fromEntries(read.map(({ address, rooms }) => [address, rooms])),
    });
  } catch (raw: unknown) {
    // What was looked up before stands; a room never looked up can be sent nothing.
    logFailure("drafted.rooms")(raw);
  }
}

function heard({ revision, drafts }: MessagesDraftsVm, afresh: boolean): void {
  // A keeper that started anew may count from below what this window heard.
  if (!afresh && revision < newest) return;
  [shown, newest] = [revision, revision];
  proposedDraftsStore.setState({ failed: null });
  show(drafts);
  void lookUpRooms(drafts);
}

/** Whether keeper keeps no drafts here: on a phone, or before it holds its data. */
const keepsNone = (raw: unknown): boolean =>
  isCoreError(raw) && (raw.reason === "unknown_operation" || raw.reason === "drafts_unavailable");

let followers = 0;
let stop: (() => void) | null = null;

/** One long poll after another until the answer is called. */
function follow(): () => void {
  let on = true;
  let wake = () => {};
  const rest = (ms: number) =>
    new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, ms);
      wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });
  const run = async () => {
    let failures = 0;
    let afresh = true;
    while (on) {
      try {
        const answer = afresh ? await waitingDrafts() : await nextDrafts(shown);
        if (!on) return;
        heard(answer, afresh);
        afresh = false;
        failures = 0;
        await rest(BETWEEN_MS);
      } catch (raw: unknown) {
        if (!on) return;
        if (keepsNone(raw)) {
          proposedDraftsStore.setState({ failed: null });
          show([]);
        } else {
          if (failures === 0) logFailure("drafted.read")(raw);
          proposedDraftsStore.setState({ failed: syncErrorMessage(raw, DRAFTED_NOT_READ) });
        }
        afresh = true;
        failures += 1;
        await rest(AGAIN_MS[Math.min(failures, AGAIN_MS.length) - 1]);
      }
    }
  };
  void run();
  // An account that came back may be in a room no account was in.
  const leave = accountsStore.subscribe((now, before) => {
    if (now.accounts !== before.accounts) {
      void lookUpRooms(proposedDraftsStore.getState().drafts ?? []);
    }
  });
  return () => {
    on = false;
    leave();
    wake();
  };
}

/** Hold the list while the answer is not called: the first to look begins, the last ends it. */
export function followDrafted(): () => void {
  followers += 1;
  stop ??= follow();
  let followed = true;
  return () => {
    if (!followed) return;
    followed = false;
    followers -= 1;
    if (followers > 0) return;
    stop?.();
    stop = null;
  };
}

/** A slice of the drafts, followed while the component is there. */
export function useDrafted<T>(select: (state: ProposedDraftsState) => T): T {
  useEffect(followDrafted, []);
  return useStore(proposedDraftsStore, select);
}

/** How many drafts wait: `0` until they were read. */
export const useDraftedCount = (): number => useDrafted(({ drafts }) => drafts?.length ?? 0);

/** The text as the person sees it, and as it is sent: theirs, once they changed it. */
export const textOf = (draft: MessagesDraftVm, edits: ProposedDraftsState["edits"]): string =>
  edits[draft.id] ?? draft.text;

/**
 * Where `draft` stands for the person. One that is being sent, and not by this window, was begun by
 * one that is gone: only keeper's main window sends drafts, and there is one.
 */
export function standingOf(draft: MessagesDraftVm, sending: readonly string[]): MessagesDraftState {
  if (sending.includes(draft.id)) return "sending";
  return draft.state === "sending" ? "maybe_sent" : draft.state;
}

/** Change the text of a draft, here alone; `null` takes the program's back. */
export function editDrafted(id: string, text: string | null): void {
  const { [id]: _, ...others } = proposedDraftsStore.getState().edits;
  proposedDraftsStore.setState({ edits: text === null ? others : { ...others, [id]: text } });
}

/** `id` left the list, by the answer whose list is `revision`. */
function gone(id: string, revision: number): void {
  newest = Math.max(newest, revision);
  show((proposedDraftsStore.getState().drafts ?? []).filter((draft) => draft.id !== id));
}

/** Whether a draft left the list so short a time ago that a press now was meant for it. */
export const draftJustLeft = (): boolean => Date.now() - leftAtMs < RIPE_MS;

/** The draft `id` when something may be done with it now. */
export function ripe(id: string): MessagesDraftVm | undefined {
  if (acting.has(id) || draftJustLeft()) return undefined;
  return proposedDraftsStore.getState().drafts?.find((draft) => draft.id === id);
}

/**
 * Whether `text` may go from Approvals. One that begins like a command is only words there, but Undo
 * would give it back to the composer as it is, where it runs: it goes through the composer, which
 * keeps it words both ways (`neverACommand`).
 */
export const goesFromApprovals = (text: string): boolean => text.trim() !== "" && !isACommand(text);

/**
 * What a press of Send on draft `id` does: its text as it is shown goes to `room`, once. Whether it
 * went; why it did not is said.
 */
export async function sendDrafted(id: string, room: AddressedRoomVm): Promise<boolean> {
  const draft = ripe(id);
  const { edits, sending } = proposedDraftsStore.getState();
  if (draft === undefined || !goesFromApprovals(textOf(draft, edits))) return false;
  const text = textOf(draft, edits);
  acting.add(id);
  proposedDraftsStore.setState({ sending: [...sending, id] });
  try {
    try {
      // Begun before, by a window that is gone: the person was asked, and sends it again.
      if (draft.state === "sending") await settleDraft(id, "failed");
      await settleDraft(id, "sending");
    } catch (raw: unknown) {
      sayFailure("drafted.begin", NOT_BEGUN)(raw);
      return false;
    }
    try {
      await approveDraft(room.accountId, room.roomId, text);
    } catch (raw: unknown) {
      logFailure("drafted.send")(raw);
      await settleDraft(id, "failed").catch(logFailure("drafted.failed"));
      toast.error(DRAFTED_NOT_SENT);
      return false;
    }
    // Where this is not heard the draft goes on asking whether it went.
    await settleDraft(id, "sent").then(
      ({ revision }) => gone(id, revision),
      logFailure("drafted.sent"),
    );
    return true;
  } finally {
    acting.delete(id);
    const { sending: now } = proposedDraftsStore.getState();
    proposedDraftsStore.setState({ sending: now.filter((one) => one !== id) });
  }
}

/**
 * Take draft `id` off the list: the person does not want it, or has its text now. Whether it is off;
 * why it is not is said.
 */
export async function clearDrafted(id: string, step: "discarded" | "taken"): Promise<boolean> {
  const draft = ripe(id);
  if (draft === undefined) return false;
  acting.add(id);
  try {
    // One that was being sent is not discarded: as far as keeper is concerned it went.
    const { revision } = await settleDraft(id, draft.state === "sending" ? "sent" : step);
    gone(id, revision);
    return true;
  } catch (raw: unknown) {
    if (step === "taken") {
      logFailure("drafted.taken")(raw);
      toast.error(DRAFTED_NOT_TAKEN);
    } else {
      sayFailure("drafted.clear", NOT_CLEARED)(raw);
    }
    return false;
  } finally {
    acting.delete(id);
  }
}

/** Test-only: as a window that has read nothing. */
export function resetDraftedForTest(
  state: Partial<ProposedDraftsState & { leftAtMs: number }> = {},
): void {
  stop?.();
  stop = null;
  followers = 0;
  const { leftAtMs: left = 0, ...held } = state;
  [shown, newest, leftAtMs] = [0, 0, left];
  acting.clear();
  proposedDraftsStore.setState({ ...NOTHING, ...held });
}
