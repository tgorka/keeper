/**
 * The drafts other programs left, as this window holds them (D-53): a mirror of `messages.drafts`,
 * apart from the person's own unsent text (`drafts.ts`), which no draft here ever changes.
 *
 * keeper's module keeps the drafts and knows no room; this puts to each the room its address leads to,
 * on which accounts, as Rust reads it ({@link roomsAt}). One read serves whoever looks in this window
 * ({@link followDrafted}).
 *
 * Nothing here sends by itself. {@link sendDrafted} is what a press of Send does: the room is looked up
 * once more and has to be what the person read, keeper is told that it begins, the text goes through the
 * messenger's one gate as any approved draft does, and keeper is told what came of it. A stop in
 * between is found again as a draft that may have gone.
 */
import { useEffect } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { isPhoneTier } from "@/hooks/use-shell-layout";
import { isCoreError } from "@/lib/core";
import { isACommand } from "@/lib/drafted-text";
import { logFailure, sayFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import { approveDraft } from "@/lib/ipc/client";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDraftState } from "@/lib/ipc/gen/MessagesDraftState";
import type { MessagesDraftsVm } from "@/lib/ipc/gen/MessagesDraftsVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { roomsAt } from "@/lib/ipc/messenger/addresses";
import { nextDrafts, settleDraft, waitingDrafts } from "@/lib/ipc/messenger/drafts";
import { HeldWords, keptTextsStore, letGo } from "@/lib/kept-texts";
import { accountsStore } from "@/lib/stores/accounts";
import { roomsStore } from "@/lib/stores/rooms";
import { syncErrorMessage } from "@/lib/stores/sync";

/** Between two waits, so that a list that changes all the time is not all this window does. */
export const BETWEEN_MS = 250;
/** After a read that failed, ever more rarely. */
const AGAIN_MS = [2_000, 5_000, 15_000, 30_000];
/**
 * For so long after a row came, went or grew nothing is done with any: another stands under the
 * pointer now, and a press meant for the one before falls on it.
 */
export const RIPE_MS = 500;
/**
 * keeper lets a hold on a draft go after 30 seconds. A window that slept so long since it asked for one
 * may not hold it any more, and does nothing with the draft.
 */
const HOLD_SURE_MS = 20_000;
/** The rooms' names move with every message: they are looked at this often at most. */
const LOOK_MS = 500;

export const DRAFTED_NOT_READ = "The drafts from other programs could not be read.";
export const DRAFTED_NOT_SENT = "Couldn't send this draft. It's still here — try again.";
const NOT_BEGUN = "keeper couldn't begin to send this draft, so nothing was sent.";
const NOT_CLEARED = "keeper couldn't take this draft off the list.";
const NOT_LOOKED = "keeper couldn't look at the room of this draft, so nothing was sent.";

export interface ProposedDraftsState {
  /** Oldest first; `null` until they were read. */
  drafts: readonly MessagesDraftVm[] | null;
  /** Why the list may not be how things are now. */
  failed: string | null;
  /** The person's accounts in the room of an address, by the address; none until it was looked up. */
  rooms: Readonly<Record<string, readonly AddressedRoomVm[]>>;
  /** What the person changed a draft's text to, by its id; Rust keeps it too ({@link editDrafted}). */
  edits: Readonly<Record<string, string>>;
  /** The drafts this window is sending now. */
  sending: readonly string[];
  /** The draft Approvals was opened at, until it shows it. */
  opened: string | null;
  /** Whether Approvals is in this window: in keeper's main one alone. */
  hasApprovals: boolean;
}

const NOTHING: ProposedDraftsState = {
  drafts: null,
  failed: null,
  rooms: {},
  edits: {},
  sending: [],
  opened: null,
  hasApprovals: false,
};

export const proposedDraftsStore = createStore<ProposedDraftsState>()(() => NOTHING);

/** The revision of the list shown, and the newest one heard of: an older answer changes nothing. */
let shown = 0;
let newest = 0;
/** When a row last came, went or grew. */
let movedAtMs = 0;
/** When what can press a button and is held now went down, by its key or pointer. */
const presses = new Map<string, number>();
/** The drafts something is being done with: one thing at a time, however often it is pressed. */
const acting = new Set<string>();

/** The lookups of rooms in their order, and the newest that answered for each address. */
let looks = 0;
const answered = new Map<string, number>();

/** Show `drafts`, and forget what was held of those that are gone. */
function show(drafts: readonly MessagesDraftVm[]): void {
  const { drafts: before } = proposedDraftsStore.getState();
  // Where a draft stands is said in its card: a line comes or goes with it.
  const rows = (list: readonly MessagesDraftVm[]) =>
    list.map(({ id, state }) => `${id} ${state}`).join(" ");
  if (rows(before ?? []) !== rows(drafts)) movedAtMs = Date.now();
  proposedDraftsStore.setState({ drafts });
  letGoOfGone();
}

/**
 * Forget the edits of the drafts that are gone. One that went by itself leaves what the person had begun
 * to make of it, which is still theirs: it waits with their other unsaved texts. Of one that something
 * is being done with nobody knows yet: the list may say that it went before the send or the discard of
 * this window has its answer ({@link actEnds}).
 */
function letGoOfGone(): void {
  const { drafts, edits } = proposedDraftsStore.getState();
  const stands = new Set(drafts?.map(({ id }) => id));
  const isGone = (id: string) => !stands.has(id) && !acting.has(id);
  for (const [id, { words }] of heldEdits) {
    if (!isGone(id)) continue;
    heldEdits.delete(id);
    words.loosen();
  }
  if (Object.keys(edits).some(isGone)) {
    proposedDraftsStore.setState({
      edits: Object.fromEntries(Object.entries(edits).filter(([id]) => !isGone(id))),
    });
  }
}

/** Nothing is being done with draft `id` any more. */
function actEnds(id: string): void {
  acting.delete(id);
  letGoOfGone();
}

/** Say why the list may be old, or that it is not: the line that says it moves the rows. */
function say(failed: string | null): void {
  if (proposedDraftsStore.getState().failed === failed) return;
  movedAtMs = Date.now();
  proposedDraftsStore.setState({ failed });
}

/** Whether two answers say the same of a room to somebody who reads them. */
export const sameRoom = (one: AddressedRoomVm, other: AddressedRoomVm): boolean =>
  one.accountId === other.accountId &&
  one.roomId === other.roomId &&
  one.name === other.name &&
  one.network === other.network &&
  one.members === other.members;

/**
 * Look up which of the person's accounts are in the rooms of `addresses` now. Rejects where that
 * cannot be known; what was known then stands. An answer to an older question than the one that was
 * answered last says nothing.
 */
async function lookUp(addresses: readonly string[]): Promise<void> {
  looks += 1;
  const turn = looks;
  const read = await roomsAt(addresses);
  const { rooms, drafts } = proposedDraftsStore.getState();
  const named = new Set(drafts?.map(({ room }) => room));
  const next = Object.fromEntries(Object.entries(rooms).filter(([address]) => named.has(address)));
  for (const { address, rooms: found } of read) {
    if (!named.has(address) || turn < (answered.get(address) ?? 0)) continue;
    answered.set(address, turn);
    const had = next[address];
    if (had?.length === found.length && had.every((room, at) => sameRoom(room, found[at]))) {
      continue;
    }
    next[address] = found;
    // A card says more or less than before, and those under it move.
    movedAtMs = Date.now();
  }
  for (const address of answered.keys()) if (!named.has(address)) answered.delete(address);
  proposedDraftsStore.setState({ rooms: next });
}

/** The rooms of every draft there is, looked up again. */
function lookAgain(): void {
  const drafts = proposedDraftsStore.getState().drafts ?? [];
  const addresses = [...new Set(drafts.map(({ room }) => room))];
  if (addresses.length > 0) lookUp(addresses).catch(logFailure("drafted.rooms"));
}

function heard({ revision, drafts }: MessagesDraftsVm, afresh: boolean): void {
  // A keeper that started anew may count from below what this window heard.
  if (!afresh && revision < newest) return;
  [shown, newest] = [revision, revision];
  say(null);
  show(drafts);
  lookAgain();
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
          say(null);
          show([]);
        } else {
          if (failures === 0) logFailure("drafted.read")(raw);
          say(syncErrorMessage(raw, DRAFTED_NOT_READ));
        }
        afresh = true;
        failures += 1;
        await rest(AGAIN_MS[Math.min(failures, AGAIN_MS.length) - 1]);
      }
    }
  };
  void run();
  // An account that came back may be in a room no account was in; one that left is in none.
  const leaveAccounts = accountsStore.subscribe((now, before) => {
    if (now.accounts !== before.accounts) lookAgain();
  });
  const leaveRooms = followRooms(lookAgain);
  const leavePresses = followPresses();
  return () => {
    on = false;
    leaveAccounts();
    leaveRooms();
    leavePresses();
    wake();
  };
}

/**
 * `changed` hears when a room was renamed, joined or left: that shows in the inbox first. How many are
 * in it does not: that is looked at every time the list is, and at the press of Send.
 */
export function followRooms(changed: () => void): () => void {
  let known = inboxFacts();
  let looking: ReturnType<typeof setTimeout> | undefined;
  const leave = roomsStore.subscribe((now, before) => {
    if (now.rooms === before.rooms || looking !== undefined) return;
    looking = setTimeout(() => {
      looking = undefined;
      const facts = inboxFacts();
      if (facts === known) return;
      known = facts;
      changed();
    }, LOOK_MS);
  });
  return () => {
    leave();
    clearTimeout(looking);
  };
}

/**
 * Know when a press began, wherever on the page: its click comes only when the button or the key is let
 * go, and the rows may have moved since. Only what presses a button counts: Enter, Space and a pointer.
 * A release is not always heard of, so each has more than one end.
 */
function followPresses(): () => void {
  const over = new Set<ReturnType<typeof setTimeout>>();
  const down = (name: string) => presses.set(name, Date.now());
  const up = (name: string) => {
    const atMs = presses.get(name);
    if (atMs === undefined) return;
    // Its click may come a moment after, by touch above all.
    const timer = setTimeout(() => {
      over.delete(timer);
      if (presses.get(name) === atMs) presses.delete(name);
    }, RIPE_MS);
    over.add(timer);
  };
  const forget = (what: "key" | "pointer") => {
    for (const name of [...presses.keys()]) if (name.startsWith(what)) presses.delete(name);
  };
  const forgetAll = () => presses.clear();
  const pointerOf = (event: Event) => `pointer ${(event as PointerEvent).pointerId}`;
  const keyOf = (event: Event): string | null => {
    const { key } = event as KeyboardEvent;
    return key === "Enter" || key === " " ? `key ${key}` : null;
  };
  const heard: [EventTarget, string, (event: Event) => void][] = [
    [document, "pointerdown", (event) => down(pointerOf(event))],
    [document, "pointerup", (event) => up(pointerOf(event))],
    [document, "pointercancel", (event) => up(pointerOf(event))],
    [
      document,
      "pointermove",
      // It was let go outside the window.
      (event) => {
        if ((event as PointerEvent).buttons === 0) presses.delete(pointerOf(event));
      },
    ],
    // What is dragged, or asked a menu of the system, is let go there.
    [document, "dragstart", () => forget("pointer")],
    [document, "contextmenu", forgetAll],
    [
      document,
      "keydown",
      (event) => {
        const name = keyOf(event);
        if (name === null) return;
        if (!(event as KeyboardEvent).repeat) down(name);
        // Held since before anybody looked.
        else if (!presses.has(name)) presses.set(name, 0);
      },
    ],
    [
      document,
      "keyup",
      (event) => {
        const name = keyOf(event);
        if (name !== null) up(name);
        // A Mac says nothing of a key that was let go while ⌘ was held.
        else if ((event as KeyboardEvent).key === "Meta") forget("key");
      },
    ],
    [
      document,
      "visibilitychange",
      () => {
        if (document.visibilityState === "hidden") forgetAll();
      },
    ],
    [window, "blur", forgetAll],
  ];
  for (const [target, name, hear] of heard) target.addEventListener(name, hear, true);
  return () => {
    for (const [target, name, hear] of heard) target.removeEventListener(name, hear, true);
    for (const timer of over) clearTimeout(timer);
    forgetAll();
  };
}

/** What the inbox says of its rooms that a card says too. */
const inboxFacts = (): string =>
  JSON.stringify(
    roomsStore
      .getState()
      .rooms.map(({ accountId, roomId, displayName, network }) => [
        accountId,
        roomId,
        displayName,
        network,
      ])
      .sort(),
  );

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

/** Where `draft` stands for the person: what this window sends is being sent, whatever was read. */
export const standingOf = (
  draft: MessagesDraftVm,
  sending: readonly string[],
): MessagesDraftState => (sending.includes(draft.id) ? "sending" : draft.state);

/** What the edits are kept as, among the texts nobody saved. */
const EDITS = "drafted";
/** The words of each edit as Rust keeps them: they outlive a quit, a lock and a stop of keeper. */
const heldEdits = new Map<string, { words: HeldWords; version: number }>();

/** The words of the edit of draft `id` went with it, or are not wanted. */
function settleEdit(id: string): void {
  const edit = heldEdits.get(id);
  if (edit === undefined) return;
  heldEdits.delete(id);
  edit.words.saved(edit.version);
}

/** Change the text of a draft, here alone; `null` takes the program's back. */
export function editDrafted(id: string, text: string | null): void {
  const { edits, drafts, rooms } = proposedDraftsStore.getState();
  const { [id]: _, ...others } = edits;
  proposedDraftsStore.setState({ edits: text === null ? others : { ...others, [id]: text } });
  const draft = drafts?.find((one) => one.id === id);
  if (draft === undefined || text === null || text.trim() === "" || text === draft.text) {
    settleEdit(id);
    return;
  }
  const name = rooms[draft.room]?.[0]?.name;
  const edit = heldEdits.get(id) ?? {
    words: new HeldWords(EDITS, id, () => `Message for ${name ?? "a room"}, from a program`),
    version: 0,
  };
  edit.version += 1;
  heldEdits.set(id, edit);
  edit.words.rescue(text, edit.version, true, draft.text);
}

/**
 * What the person had made of `draft` when keeper was closed: it stands in the draft again, as they
 * changed it. No other window has a card of a draft, so nobody is asked whose the text is now.
 */
export function useKeptEdit(draft: MessagesDraftVm): void {
  const kept = useStore(keptTextsStore, ({ offers, ofNobody }) =>
    ofNobody ? undefined : offers.find((one) => one.domain === EDITS && one.entryId === draft.id),
  );
  const { id, text } = draft;
  useEffect(() => {
    if (kept === undefined || kept.baseText !== text) return;
    if (proposedDraftsStore.getState().edits[id] !== undefined) return;
    editDrafted(id, kept.text);
    letGo(kept);
    // Another text stands on the card than the one that was drawn.
    rowsMoved();
  }, [kept, id, text]);
}

// Somebody else may be here from now on. Rust has the words of the edits, as those of whoever typed them.
keptTextsStore.subscribe((now, before) => {
  if (now.editors === before.editors) return;
  heldEdits.clear();
  proposedDraftsStore.setState({ edits: {} });
});

/** `id` left the list, by the answer whose list is `revision`. */
function gone(id: string, revision: number): void {
  newest = Math.max(newest, revision);
  settleEdit(id);
  show((proposedDraftsStore.getState().drafts ?? []).filter((draft) => draft.id !== id));
}

/**
 * Whether a press now was meant for what stood there before rows moved at `atMs`: it comes right after,
 * or something is held since before. A click without any press, a screen reader's, counts after that
 * moment as any other.
 */
export const meantForAnother = (atMs: number): boolean =>
  Date.now() - atMs < RIPE_MS || [...presses.values()].some((beganMs) => beganMs <= atMs);

/** Whether a press now was meant for what stood there before the drafts last moved. */
export const rowsJustMoved = (): boolean => meantForAnother(movedAtMs);

/** What a person did in a card made it longer or shorter: the rows moved. */
export function rowsMoved(): void {
  movedAtMs = Date.now();
}

/** The draft `id` when something may be done with it now. */
export function ripe(id: string): MessagesDraftVm | undefined {
  if (acting.has(id) || rowsJustMoved()) return undefined;
  return proposedDraftsStore.getState().drafts?.find((draft) => draft.id === id);
}

/**
 * Whether `text` may go from Approvals. One that begins like a command is only words there, but Undo
 * would give it back to the composer as it is, where it runs.
 */
export const goesFromApprovals = (text: string): boolean => text.trim() !== "" && !isACommand(text);

/** Begin with draft `id`: the hold on it, or `null` where so long passed that it may be over. */
async function begin(id: string): Promise<string | null> {
  const askedMs = Date.now();
  const { hold } = await settleDraft(id, "sending");
  if (hold !== null && Date.now() - askedMs < HOLD_SURE_MS) return hold;
  await giveUp(id, hold);
  return null;
}

/** Nothing was done with draft `id`: it waits again. */
const giveUp = (id: string, hold: string | null): Promise<unknown> =>
  settleDraft(id, "failed", hold ?? undefined).catch(logFailure("drafted.failed"));

/**
 * What a press of Send on draft `id` does: its text as it is shown goes, once, to `read`, the room and
 * the account as the person read them. Where they are not so now nothing goes, and the card says it.
 * Whether it went; why it did not is said.
 */
export async function sendDrafted(id: string, read: AddressedRoomVm): Promise<boolean> {
  const draft = ripe(id);
  const { edits, sending } = proposedDraftsStore.getState();
  if (draft === undefined || draft.state === "sending") return false;
  const text = textOf(draft, edits);
  if (!goesFromApprovals(text)) return false;
  acting.add(id);
  // Its card says that it is being sent, and no longer that it may have gone.
  proposedDraftsStore.setState({ sending: [...sending, id] });
  rowsMoved();
  try {
    try {
      await lookUp([draft.room]);
    } catch (raw: unknown) {
      sayFailure("drafted.look", NOT_LOOKED)(raw);
      return false;
    }
    const now = proposedDraftsStore.getState().rooms[draft.room] ?? [];
    if (!now.some((room) => sameRoom(room, read))) return false;
    let hold: string | null;
    try {
      hold = await begin(id);
    } catch (raw: unknown) {
      sayFailure("drafted.begin", NOT_BEGUN)(raw);
      return false;
    }
    if (hold === null) {
      toast.error(DRAFTED_NOT_SENT);
      return false;
    }
    try {
      await approveDraft(read.accountId, read.roomId, text, draft.room);
    } catch (raw: unknown) {
      logFailure("drafted.send")(raw);
      await giveUp(id, hold);
      toast.error(DRAFTED_NOT_SENT);
      return false;
    }
    // Where this is not heard the draft asks after a while whether it went.
    await settleDraft(id, "sent", hold).then(
      ({ revision }) => gone(id, revision),
      logFailure("drafted.sent"),
    );
    return true;
  } finally {
    actEnds(id);
    const { sending: now } = proposedDraftsStore.getState();
    proposedDraftsStore.setState({ sending: now.filter((one) => one !== id) });
    rowsMoved();
  }
}

/** Open Approvals at draft `id`. Where Approvals is hidden the person is told and stays. */
export function openInApprovals(id: string): void {
  if (!goToView("approval")) return;
  proposedDraftsStore.setState({ opened: id });
  // In the one column of a narrow window an open chat stands before every view.
  if (isPhoneTier()) roomsStore.getState().selectRoom(null);
}

/** This window has Approvals, while the component is there. */
export function useHasApprovals(): void {
  useEffect(() => {
    proposedDraftsStore.setState({ hasApprovals: true });
    return () => proposedDraftsStore.setState({ hasApprovals: false });
  }, []);
}

/** Take draft `id` off the list: the person does not want it. Whether it is off; why not is said. */
export async function discardDrafted(id: string): Promise<boolean> {
  if (ripe(id) === undefined) return false;
  acting.add(id);
  try {
    const { revision } = await settleDraft(id, "discarded");
    gone(id, revision);
    return true;
  } catch (raw: unknown) {
    sayFailure("drafted.discard", NOT_CLEARED)(raw);
    return false;
  } finally {
    actEnds(id);
  }
}

/** Test-only: as a window that has read nothing. */
export function resetDraftedForTest(
  state: Partial<ProposedDraftsState & { movedAtMs: number }> = {},
): void {
  stop?.();
  stop = null;
  followers = 0;
  const { movedAtMs: moved = 0, ...held } = state;
  [shown, newest, movedAtMs, looks] = [0, 0, moved, 0];
  acting.clear();
  answered.clear();
  heldEdits.clear();
  proposedDraftsStore.setState({ ...NOTHING, ...held });
}

/** Test-only: the rows came to rest. */
export function restForTest(): void {
  movedAtMs = 0;
}
