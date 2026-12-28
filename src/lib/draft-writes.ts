/**
 * The writes of a chat's one kept draft, in the order they were asked for (Story 7.1; Companion E05 S2).
 *
 * One write of a chat is under way at a time. What is asked for meanwhile waits, and only the newest of
 * it is written then: a composer may ask at every change of its text, and nothing older lands after
 * something newer. While none is under way, a write leaves the page as it is asked for.
 */
import { createContext } from "react";
import { logFailure } from "@/lib/failure";
import * as core from "@/lib/ipc/client";
import type { FailedDraftVm } from "@/lib/ipc/gen/FailedDraftVm";
import { type Turn, turnNow } from "@/lib/kept-texts";

/**
 * Whether each change of a draft in this window goes to Rust as it is made, and not shortly after. The
 * messages window's does: it may close at any moment, and keeper with it, and no text waits here then.
 */
export const DraftsAtOnce = createContext(false);

/** Why open surfaces are asked to flush unsaved drafts (`quit` or `lock`). */
export type FlushReason = "quit" | "lock";

/** What writes the draft a composer still waits to write, by composer. */
const waiting = new Set<(reason: FlushReason) => unknown>();

/**
 * `write` writes what its composer still waits to write, whenever {@link writeAllNow} asks, until the answer is called. One that
 * answers `false`, or fails, says that not all of it is kept; any other answer says that it is.
 */
export function writesWhenAsked(write: (reason: FlushReason) => unknown): () => void {
  waiting.add(write);
  return () => {
    waiting.delete(write);
  };
}

/**
 * Hand everything over that still waits, and once more what was refused before: keeper quits or locks.
 * Settles once each that answers with a promise is over: whether none of them says that something is not kept. What Rust has of
 * the drafts of chats {@link draftsWritten} knows.
 */
export async function writeAllNow(reason: FlushReason = "quit"): Promise<boolean> {
  const refused = [...failed];
  // All are called in this very task, also after one that throws.
  const answers = await Promise.allSettled([...waiting].map(async (write) => write(reason)));
  for (const [key, entry] of refused) {
    // What was asked for since is newer (or already in flight).
    if (failed.get(key) === entry && !chats.has(key)) {
      ask(key, entry.write, entry.label, entry.turn, entry.steps).catch(logFailure("drafts.again"));
    }
  }
  let all = true;
  for (const answer of answers) {
    if (answer.status === "rejected") logFailure("drafts.writer")(answer.reason);
    if (answer.status === "rejected" || answer.value === false) all = false;
  }
  return all;
}

type Write = () => Promise<void>;
interface Next {
  write: Write;
  steps: boolean;
  label: string;
  turn: Turn;
  written: Promise<void>;
}
interface Chat {
  /** The write under way is over, whatever came of it. */
  over: Promise<void>;
  /** It reads before it writes: a question asked of the chat meanwhile is asked once it is over. */
  steps: boolean;
  /** The newest write asked for since, and its end. */
  next: Next | null;
}
interface FailedChat {
  id: string;
  write: Write;
  steps: boolean;
  label: string;
  reason: string;
  turn: Turn;
}

const chats = new Map<string, Chat>();
/** The last write of a chat, where it did not succeed. */
const failed = new Map<string, FailedChat>();
const failedFollowers = new Set<() => void>();
let queuedChatRevision = 0;
let startedChatRevision = 0;
const keyOf = (accountId: string, roomId: string) => `${accountId}\u0000${roomId}`;
const defaultChatLabel = (roomId: string) => `Chat draft (${roomId})`;

/** Record that a composer queued a new debounced draft awaiting flush. */
export function markChatDraftQueued(): void {
  queuedChatRevision += 1;
}

/**
 * Something was begun that one of {@link writesWhenAsked} answers for: what {@link writeAllNow} said before says nothing of it, and
 * whoever flushes asks again, as for a draft that was queued meanwhile.
 */
export function workBegan(): void {
  queuedChatRevision += 1;
}

let lostRevision = 0;

/** Something that was begun came to nothing. Whoever flushes from before that until after it does not say that all is kept. */
export function workLost(): void {
  lostRevision += 1;
}

/** Monotonic revision of {@link workLost}. */
export function lostWorkRevision(): number {
  return lostRevision;
}

/** Monotonic revision of queued or started chat draft writes, and of {@link workBegan}. */
export function chatDraftRevision(): number {
  return queuedChatRevision + startedChatRevision;
}

const beginFollowers = new Set<() => void>();

/**
 * `follower` hears as a write of any chat's draft begins in this window: what was read of the drafts
 * before that may not be so any more, and is not known before the write has landed
 * ({@link draftsWritten}).
 */
export function followDraftWrites(follower: () => void): () => void {
  beginFollowers.add(follower);
  return () => {
    beginFollowers.delete(follower);
  };
}

/** Whether any chat draft write is currently in flight. */
export function hasActiveChatWrites(): boolean {
  return chats.size > 0;
}

function notifyFailed(): void {
  for (const follower of failedFollowers) follower();
}

function chatErrorReason(raw: unknown): string {
  const said = typeof raw === "object" && raw !== null && "message" in raw && raw.message;
  return typeof said === "string" && said.length > 0
    ? said
    : "keeper could not save this chat draft";
}

/** `follower` hears whenever the set of failed chat draft writes changes. */
export function followFailedChatDrafts(follower: () => void): () => void {
  failedFollowers.add(follower);
  return () => {
    failedFollowers.delete(follower);
  };
}

/** Settles as `written` ends, however it does. A failure is whose the write is: they have `written`. */
const ended = (written: Promise<void>) =>
  new Promise<void>((ok) => {
    written.then(ok, () => ok());
  });

function begin(
  key: string,
  write: Write,
  label: string,
  turn: Turn,
  steps: boolean,
): Promise<void> {
  // Begun in this very moment; one that cannot be begun has failed as any other.
  const written = (async () => await write())();
  // Keep any persistent failure entry visible until the retry actually succeeds.
  written.then(
    () => {
      if (chats.get(key)?.next == null && failed.delete(key)) {
        notifyFailed();
      }
    },
    (raw: unknown) => {
      if (chats.get(key)?.next == null) {
        failed.set(key, {
          id: `chat:${key}`,
          write,
          steps,
          label,
          reason: chatErrorReason(raw),
          turn,
        });
        notifyFailed();
      }
    },
  );
  const chat: Chat = { over: ended(written), steps, next: null };
  chats.set(key, chat);
  for (const follower of beginFollowers) follower();
  void chat.over.then(() => {
    if (chat.next === null) chats.delete(key);
  });
  return written;
}

function ask(
  key: string,
  write: Write,
  label: string,
  turn = turnNow(),
  steps = false,
): Promise<void> {
  const chat = chats.get(key);
  if (chat === undefined) return begin(key, write, label, turn, steps);
  if (chat.next !== null) {
    chat.next.write = write;
    chat.next.steps = steps;
    chat.next.label = label;
    chat.next.turn = turn;
    return chat.next.written;
  }
  const next: Next = {
    write,
    steps,
    label,
    turn,
    written: chat.over.then(() => begin(key, next.write, next.label, next.turn, next.steps)),
  };
  chat.next = next;
  return next.written;
}

/** Write `body` as the chat's draft; settles with the write that holds it, or one asked for after it. */
export function saveDraft(
  accountId: string,
  roomId: string,
  body: string,
  label = defaultChatLabel(roomId),
): Promise<void> {
  startedChatRevision += 1;
  return ask(keyOf(accountId, roomId), () => core.saveDraft(accountId, roomId, body), label);
}

/** So many characters of a draft Rust keeps, with a note after them (`cap_draft_body`). */
const DRAFT_KEEPS = 16_384;

/** Whether a kept draft that reads `row` is `text`. */
export const isKeptAs = (row: string, text: string | null): boolean =>
  row === text ||
  (text !== null && text.length > DRAFT_KEEPS && row.startsWith(text.slice(0, DRAFT_KEEPS)));

/**
 * What came of {@link replaceDraft}. `other`: somebody wrote another text there, or a newer write of
 * this window took the place of this one; `gone`: there is none any more. Nothing was written then.
 */
export type Replaced = "written" | "other" | "gone";

/**
 * Write `body` as the chat's draft where that still reads as one of `over`, looked at as the write's turn
 * comes: what somebody wrote there since stays. Where there is none any more it is written only with
 * `orNone`.
 */
export async function replaceDraft(
  accountId: string,
  roomId: string,
  body: string,
  over: readonly string[],
  { orNone, label = defaultChatLabel(roomId) }: { orNone: boolean; label?: string },
): Promise<Replaced> {
  startedChatRevision += 1;
  let found: Replaced = "other";
  await ask(
    keyOf(accountId, roomId),
    async () => {
      const stored = await core.loadDraft(accountId, roomId);
      const has = stored !== null && isKeptAs(stored, body);
      if (stored === null && !orNone) found = "gone";
      else if (stored !== null && !has && !over.some((text) => isKeptAs(stored, text))) {
        found = "other";
      } else {
        if (!has) await core.saveDraft(accountId, roomId, body);
        found = "written";
      }
    },
    label,
    turnNow(),
    true,
  );
  return found;
}

/**
 * What {@link replaceDraft} could not write in this chat is not wanted any more: it is not tried again as
 * keeper quits. A composer's own write is left alone.
 */
export function forgetReplaced(accountId: string, roomId: string): void {
  const key = keyOf(accountId, roomId);
  if (failed.get(key)?.steps !== true) return;
  failed.delete(key);
  notifyFailed();
}

/**
 * Delete the chat's draft where it reads as one of `own`: it was sent, or emptied. What another window
 * wrote there stays, and Rust decides that as it deletes. Without `own` it goes whatever it reads. Whether
 * one stays.
 */
export async function clearDraft(
  accountId: string,
  roomId: string,
  own?: readonly string[],
  label = defaultChatLabel(roomId),
): Promise<boolean> {
  startedChatRevision += 1;
  let stays = false;
  await ask(
    keyOf(accountId, roomId),
    async () => {
      stays = await (own === undefined
        ? core.clearDraft(accountId, roomId)
        : core.clearDraft(accountId, roomId, own));
    },
    label,
  );
  return stays;
}

/**
 * Keep `body` where the chat has no draft by then, and leave one that it has: what another window's
 * message took away is put back, and what was written there stays. A write that waits is newer.
 */
export function keepDraft(
  accountId: string,
  roomId: string,
  body: string,
  label = defaultChatLabel(roomId),
): Promise<void> {
  startedChatRevision += 1;
  const key = keyOf(accountId, roomId);
  return (
    chats.get(key)?.next?.written ?? ask(key, () => core.keepDraft(accountId, roomId, body), label)
  );
}

/** The chat's draft, as the last write that was asked for here leaves it. */
export async function loadDraft(accountId: string, roomId: string): Promise<string | null> {
  const chat = chats.get(keyOf(accountId, roomId));
  if (chat?.next) await ended(chat.next.written);
  // Its writing is still to come, though it began.
  else if (chat?.steps) await chat.over;
  return await core.loadDraft(accountId, roomId);
}

/** Settles once Rust has answered every write that was asked for: whether it has them all. */
export async function draftsWritten(): Promise<boolean> {
  const last = [...chats.values()].map(({ over, next }) =>
    next === null ? over : ended(next.written),
  );
  await Promise.all(last);
  return failed.size === 0;
}

/** Structured failed chat drafts, optionally filtered to one active turn. */
export function failedChatDrafts(forTurn?: Turn): FailedDraftVm[] {
  const out: FailedDraftVm[] = [];
  for (const entry of failed.values()) {
    if (forTurn !== undefined && entry.turn !== forTurn) continue;
    out.push({ id: entry.id, name: entry.label, reason: entry.reason });
  }
  return out;
}

/** Deduplicated human-readable names of chat drafts whose last write failed. */
export function failedDraftNames(forTurn?: Turn): string[] {
  return [...new Set(failedChatDrafts(forTurn).map((entry) => entry.name))];
}

/** Test-only. */
export function resetDraftWritesForTest(): void {
  chats.clear();
  failed.clear();
  failedFollowers.clear();
  beginFollowers.clear();
  queuedChatRevision = 0;
  startedChatRevision = 0;
}
