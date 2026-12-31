/**
 * Held-send (Undo-Send) mirror store (Story 8.3, FR-46).
 *
 * A vanilla zustand store created at module load *outside* React. It mirrors the
 * per-Chat held-send snapshots streamed from Rust ({@link subscribeOutbox}), keyed by
 * `` `${accountId} ${roomId}` ``. The durable `outbox` table in `keeper.db` is the
 * source of truth; this store is a pure mirror — the outbox stream emits a **full
 * snapshot per change** (small, low-churn), so each batch REPLACES the room's rows
 * wholesale (never op-folding).
 *
 * It feeds the amber "Held" bubble at the timeline tail and the floating undo-send
 * pill(s) above the composer, both scoped to the open Chat — and there to the thread
 * a message was written in (D-53): {@link useHeldSends}.
 */
import { useEffect, useMemo } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { threadDraftsChanged } from "@/lib/close-edits";
import { writesWhenAsked } from "@/lib/draft-writes";
import { sayFailure } from "@/lib/failure";
import type { HeldRestoreVm, HeldSendVm } from "@/lib/ipc/client";
import { cancelHeldSend } from "@/lib/ipc/client";
import { accountLeft, threadText } from "@/lib/kept-between";
import { keptTextsStore } from "@/lib/kept-texts";
import { attachmentId, type PendingAttachment } from "@/lib/stores/attachments";
import { replyPreviewOf } from "@/lib/stores/composer";
import { type ConversationStores, useConversationStores } from "@/lib/stores/conversation-stores";

/** The composite key for a chat: `` `${accountId} ${roomId}` ``. */
function roomKey(accountId: string, roomId: string): string {
  return `${accountId} ${roomId}`;
}

/** Where something written goes back to: a chat, or one thread of it by keeper's name for it. */
function placeKey(accountId: string, roomId: string, thread: string | null): string {
  const room = roomKey(accountId, roomId);
  return thread === null ? room : `${room} ${thread}`;
}

/** A stable empty list so a room with no held sends returns a referentially-stable
 * value (no render churn). */
const EMPTY: readonly HeldSendVm[] = Object.freeze([]);

export interface OutboxState {
  /**
   * Held sends per chat, keyed by `` `${accountId} ${roomId}` `` → the room's rows
   * (oldest-first, as streamed from Rust). A key is present only while the room has
   * at least one held send.
   */
  rooms: ReadonlyMap<string, readonly HeldSendVm[]>;
  /** The accounts that send nothing at all for now, as each room's snapshot says of its own. */
  silent: ReadonlySet<string>;
  /** Whether `accountId` sends nothing at all for now. */
  setSilent: (accountId: string, silent: boolean) => void;
  /**
   * Replace `(accountId, roomId)`'s held rows with `rows` (Story 8.3). An empty
   * `rows` clears the room's entry entirely. Fed by the outbox subscription's
   * full-snapshot batches.
   */
  applySnapshot: (accountId: string, roomId: string, rows: readonly HeldSendVm[]) => void;
  /** A conversation began showing `(accountId, roomId)`'s held sends. */
  hold: (accountId: string, roomId: string) => void;
  /**
   * It stopped: the room's rows are dropped once no conversation shows them — the
   * chat and the notes dock may both show one room, and one closing must not wipe
   * the other's Undo.
   */
  release: (accountId: string, roomId: string) => void;
  /**
   * `accountId` was signed out: its held rows go, and so does what waits for its rooms
   * and threads — words and files nobody may see any more. Nothing of it is taken in
   * again: a sign-in makes a new account id.
   */
  clearAccount: (accountId: string) => void;
  /** Reset to the empty state. */
  clear: () => void;
}

/** Conversations showing each room's held sends: not state anyone renders. */
const holders = new Map<string, number>();

/** The vanilla store instance, created once at module load and shared app-wide. */
export const outboxStore = createStore<OutboxState>()((set) => ({
  rooms: new Map<string, readonly HeldSendVm[]>(),
  silent: new Set<string>(),
  setSilent: (accountId, silent) =>
    set((state) => {
      if (state.silent.has(accountId) === silent) {
        return state;
      }
      const next = new Set(state.silent);
      if (silent) next.add(accountId);
      else next.delete(accountId);
      return { silent: next };
    }),
  applySnapshot: (accountId, roomId, rows) =>
    set((state) => {
      const key = roomKey(accountId, roomId);
      const present = state.rooms.get(key);
      if (signedOut.has(accountId)) {
        return state;
      }
      // An empty snapshot removes the room's entry; skip the churn if already absent.
      if (rows.length === 0) {
        if (present === undefined) {
          return state;
        }
        const next = new Map(state.rooms);
        next.delete(key);
        return { rooms: next };
      }
      const next = new Map(state.rooms);
      next.set(key, rows);
      return { rooms: next };
    }),
  hold: (accountId, roomId) => {
    const key = roomKey(accountId, roomId);
    holders.set(key, (holders.get(key) ?? 0) + 1);
  },
  release: (accountId, roomId) =>
    set((state) => {
      const key = roomKey(accountId, roomId);
      const left = (holders.get(key) ?? 1) - 1;
      if (left > 0) {
        holders.set(key, left);
        return state;
      }
      holders.delete(key);
      if (!state.rooms.has(key)) {
        return state;
      }
      const next = new Map(state.rooms);
      next.delete(key);
      return { rooms: next };
    }),
  clearAccount: (accountId) => {
    signedOut.add(accountId);
    // Account ids carry no space, so this is exactly the account's places.
    const its = (key: string) => key.startsWith(`${accountId} `);
    for (const key of [...waiting.keys()].filter(its)) {
      waiting.delete(key);
    }
    reportThreads();
    accountLeft(accountId);
    set((state) => {
      const rooms = new Map([...state.rooms].filter(([key]) => !its(key)));
      return rooms.size === state.rooms.size ? state : { rooms };
    });
  },
  clear: () => {
    holders.clear();
    waiting.clear();
    reportThreads();
    signedOut.clear();
    set({ rooms: new Map<string, readonly HeldSendVm[]>(), silent: new Set<string>() });
  },
}));

/** The stores an Undo puts a held send back into: one open conversation's. */
type RestoreStores = Pick<ConversationStores, "composer" | "timeline" | "attachments" | "inThread">;

/**
 * What waits for its room, or its thread, to be shown again (Story 101.3, R447),
 * keyed by {@link placeKey}: what a cancel, or a send that was refused, handed over
 * after the person left the place it was made in, or what they had written there and
 * not sent.
 */
const waiting = new Map<string, GivenBack[]>();
/** The place each open conversation shows, by its stores: not state anyone renders. */
const showing = new Map<RestoreStores, string>();
/** The accounts signed out since keeper started: what comes back for one is dropped. */
const signedOut = new Set<string>();

/** Something a place gets back: a line for its composer, and what is not text. */
interface GivenBack {
  line: string;
  rest?: (stores: RestoreStores) => void;
  /** Whether it was typed here and never sent, and no Undo gave it back. */
  isTyped?: boolean;
  /** How many files wait with it. */
  files?: number;
}

/** What the text of a place is kept as. */
function textOf(place: string): string {
  // Neither an account's id nor a room's has a space.
  const [accountId, roomId, ...thread] = place.split(" ");
  return threadText(accountId, roomId, thread.length === 0 ? null : thread.join(" "));
}

// The files are in this page alone, and so is a line that an Undo or a refused send gave back; what was written waits in
// `kept-between.ts` as well.
writesWhenAsked(
  () => [...waiting.values()].flat().every(({ files = 0 }) => files === 0),
  () =>
    [...waiting].flatMap(([place, given]) =>
      given.some(({ files = 0, isTyped }) => files > 0 || isTyped !== true)
        ? [{ key: textOf(place), kind: "thread" as const }]
        : [],
    ),
);
keptTextsStore.subscribe((now, before) => {
  if (now.editors === before.editors) return;
  // Somebody else works here: what was typed before them is kept for whoever typed it, and waits for nobody.
  for (const [key, given] of waiting) {
    const others = given.filter(({ isTyped }) => isTyped !== true);
    if (others.length === 0) waiting.delete(key);
    else waiting.set(key, others);
  }
  reportThreads();
});

/** Each open thread's word whether something stands there that is not sent, and what its text is kept as. */
const threads = new Map<() => boolean, () => string>();

/** `unsent` answers for an open thread until the answer is called: its text, kept as `of`, is no draft of the room's. */
export function answersForThread(unsent: () => boolean, of: () => string): () => void {
  threads.set(unsent, of);
  reportThreads();
  return () => {
    threads.delete(unsent);
    reportThreads();
  };
}

/**
 * Whether something not sent is in this page alone, in an open thread or waiting for a place to be shown
 * again: it goes with the page (D-53).
 */
export function waitsHere(): boolean {
  return waitingTexts().length > 0;
}

/** What waits for a place, and what stands in an open thread, by what its text is kept as. */
function waitingTexts(): string[] {
  const open = [...threads].flatMap(([unsent, of]) => (unsent() ? [of()] : []));
  return [...new Set([...[...waiting.keys()].map(textOf), ...open])];
}

/** Open and put-aside thread composers share one source of truth with the quit question. */
export function reportThreads() {
  threadDraftsChanged(waitingTexts());
}

/** Each shown conversation's take of the restores waiting for its room. */
const drains = new Set<() => void>();

/** How the reply banner names an original the timeline never showed (R447). */
export const REPLY_UNSHOWN_SENDER = "an earlier message";

/**
 * Put `given` back into `stores`, the conversation showing the place it is for. The
 * composer takes one text at a time, so lines that waited together come back as one.
 */
function putBack(
  accountId: string,
  roomId: string,
  given: readonly GivenBack[],
  stores: RestoreStores,
): void {
  const lines = given.map(({ line }) => line).filter((line) => line.length > 0);
  if (lines.length > 0) {
    stores.composer.getState().restore(accountId, roomId, lines.join("\n"));
  }
  for (const { rest } of given) {
    rest?.(stores);
  }
}

/** What an undone send had beside its line: the message it answers, its file. */
function putBackRest(restored: HeldRestoreVm, stores: RestoreStores): void {
  const composer = stores.composer.getState();
  const reply = restored.reply;
  if (reply !== null) {
    // Named by its event, so the draft is still a reply even when the original is
    // outside the loaded timeline (R447); the key is only this context's identity.
    composer.startReply({
      targetKey: reply.key ?? `event:${reply.eventId}`,
      eventId: reply.eventId,
      sender: reply.senderDisplayName ?? (reply.sender || REPLY_UNSHOWN_SENDER),
      bodyPreview: replyPreviewOf(reply.body),
      intoThread: reply.intoThread,
    });
  }
  if (restored.attachment !== null) {
    stores.attachments.getState().add({
      id: attachmentId(),
      kind: "path",
      path: restored.attachment.path,
      filename: restored.attachment.filename,
    });
  }
}

/**
 * Undo a held send (Story 8.3/8.4): the single shared effect behind BOTH the
 * undo-send pill's Undo and the timeline Delete affordance on a held bubble. Cancels
 * the durable `outbox` row via {@link cancelHeldSend} (zero network activity) and
 * puts back what it held — the line as typed into the composer, a held reply's
 * reply context (named by its event, loaded or not) and a held attachment's staged
 * file into the tray (Story 101.3, R432) — into the room it was held in, and only
 * there (R447): into `stores`, the conversation the undo was pressed in, while it
 * still shows that room; otherwise it waits for the next conversation that shows
 * that room ({@link useHeldRestores}). A cancel resolving after a room switch never
 * lands in the room now open, so the next Send there carries nothing of it.
 *
 * What was written in a thread goes back to that thread's composer, never the room's
 * (D-53): undone in the room, where it shows while its thread is closed, it opens the
 * thread.
 *
 * `cancelHeldSend` is idempotent in Rust — an already-dispatched (window-elapsed) row
 * comes back empty, so nothing is restored. A refusal is said and logged: the message is
 * still held and will go. It never crashes the affordance and never restores stale
 * text. Keeping this in one place stops the pill-undo and delete-undo from drifting
 * apart.
 */
export async function undoHeldSend(
  accountId: string,
  roomId: string,
  id: string,
  stores: RestoreStores,
): Promise<void> {
  const restored = await cancelHeldSend(
    accountId,
    roomId,
    id,
    stores.timeline.getState().view,
  ).catch((raw: unknown) => {
    sayFailure("outbox.cancelHeldSend", "keeper couldn't take the message back.")(raw);
    return null;
  });
  if (
    restored === null ||
    (restored.line.length === 0 && restored.reply === null && restored.attachment === null)
  ) {
    return;
  }
  const thread = restored.thread ?? null;
  const place = roomKey(accountId, roomId);
  giveBackRestored(accountId, roomId, [restored], stores);
  const { view, openBeside } = stores.timeline.getState();
  if (thread !== null && !stores.inThread && view !== null && showing.get(stores) === place) {
    // Its name is said once it is open: until then its held answers stay in the room.
    openBeside({ view, key: thread, name: null });
  }
}

/**
 * Give `restored` back, each to the place it was written in: what an Undo answered, or what
 * keeper kept of a thread since before it last quit (D-53).
 */
export function giveBackRestored(
  accountId: string,
  roomId: string,
  restored: readonly HeldRestoreVm[],
  stores: RestoreStores,
): void {
  for (const back of restored) {
    giveBack(accountId, roomId, back.thread ?? null, stores, {
      line: back.line,
      rest: (shown) => putBackRest(back, shown),
    });
  }
}

/** Whether the person edits a sent message there: the field and what it answers are the edit's. */
const editing = (stores: RestoreStores) => stores.composer.getState().pending?.mode === "edit";

/**
 * Put `given` back into `stores` while they show the place, else on the next conversation that
 * does. During an edit it waits as well ({@link useHeldRestores}): the edit would swallow the
 * text, and a reply given back would end the edit.
 */
function giveBack(
  accountId: string,
  roomId: string,
  thread: string | null,
  stores: RestoreStores,
  given: GivenBack,
): void {
  if (signedOut.has(accountId)) {
    return;
  }
  const key = placeKey(accountId, roomId, thread);
  if (showing.get(stores) === key && !editing(stores)) {
    putBack(accountId, roomId, [given], stores);
    return;
  }
  waiting.set(key, [...(waiting.get(key) ?? []), given]);
  reportThreads();
  for (const drain of [...drains]) {
    drain();
  }
}

/**
 * Put `files`, which were not sent, back into the tray of the room they were
 * attached in (D-53): the person left it while the ones before them were going out,
 * its view closed, and keeper sends nothing from a closed view. They wait there for
 * the person's Send, and never land in the room now open. Files attached in `thread`
 * wait for that thread.
 */
export function giveBackFiles(
  accountId: string,
  roomId: string,
  thread: string | null,
  files: PendingAttachment[],
  stores: RestoreStores,
): void {
  giveBack(accountId, roomId, thread, stores, {
    line: "",
    files: files.length,
    rest: (shown) => shown.attachments.getState().addMany(files),
  });
}

/**
 * Keep what was written in `thread` and not sent, when it closes (D-53): the room's
 * draft is saved by its composer, a thread's is not, and a thread closes in many ways
 * that do not look like throwing words away. It waits, while keeper runs, for the
 * thread to be opened again.
 */
export function keepUnsent(
  accountId: string,
  roomId: string,
  thread: string,
  text: string,
  files: PendingAttachment[],
): void {
  if (signedOut.has(accountId) || (text.trim().length === 0 && files.length === 0)) {
    return;
  }
  const key = placeKey(accountId, roomId, thread);
  const rest = (shown: RestoreStores) => shown.attachments.getState().addMany(files);
  const given = { line: text, rest, isTyped: true, files: files.length };
  waiting.set(key, [...(waiting.get(key) ?? []), given]);
  reportThreads();
}

/**
 * A conversation shows `(accountId, roomId)` in `stores` (Story 101.3, R447): it
 * receives the Undo restores held for that room — those that resolve while it shows
 * it, and those that resolved while no conversation did. Call it after the effect
 * that clears the conversation's composer and tray on a room switch, so what it
 * puts back is not cleared away. What comes during an edit is put back when the edit
 * ends, beside the text the edit had set aside. A thread's conversation receives what was written in
 * that thread, once it knows which one it is.
 */
export function useHeldRestores(
  accountId: string | null,
  roomId: string | null,
  stores: RestoreStores,
): void {
  const thread = useStore(stores.timeline, (s) => s.thread);
  const { inThread = false } = stores;
  useEffect(() => {
    if (accountId === null || roomId === null || (inThread && thread === null)) {
      return;
    }
    const key = placeKey(accountId, roomId, thread);
    showing.set(stores, key);
    const drain = () => {
      const restores = waiting.get(key);
      if (restores === undefined || editing(stores) || showing.get(stores) !== key) {
        return;
      }
      waiting.delete(key);
      putBack(accountId, roomId, restores, stores);
      reportThreads();
    };
    drain();
    drains.add(drain);
    const edited = stores.composer.subscribe((now, before) => {
      if (before.pending?.mode === "edit" && now.pending?.mode !== "edit") {
        // After the composer put the text from before the edit back in the field: a sent
        // edit ends here first, and the field follows once the send is through.
        setTimeout(drain, 0);
      }
    });
    return () => {
      edited();
      drains.delete(drain);
      if (showing.get(stores) === key) {
        showing.delete(stores);
      }
    };
  }, [accountId, roomId, stores, thread, inThread]);
}

/**
 * React selector hook: the held sends for `(accountId, roomId)` that the conversation
 * it is called in shows, oldest-first, or a stable empty array when it has none. A
 * thread shows what was written in it; the room shows everything else, a thread's too
 * while that thread is not open beside it, so an answer can always be undone (D-53).
 * Subscribes to just that one key's rows so an unrelated room's held-send change never
 * re-renders this Chat.
 */
export function useHeldSends(accountId: string, roomId: string): readonly HeldSendVm[] {
  const { timeline, inThread = false } = useConversationStores();
  const own = useStore(timeline, (s) => s.thread);
  const beside = useStore(timeline, (s) => s.beside?.name ?? null);
  const rows = useStore(
    outboxStore,
    (state) => state.rooms.get(roomKey(accountId, roomId)) ?? EMPTY,
  );
  return useMemo(() => {
    const shown = rows.filter(({ thread }) =>
      inThread ? own !== null && thread === own : thread === undefined || thread !== beside,
    );
    return shown.length === rows.length ? rows : shown;
  }, [rows, inThread, own, beside]);
}
