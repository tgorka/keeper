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

/** What a registered writer may tell of itself where its words can change, or be dropped, while others are written. */
export interface RegisteredDraftWriterOptions {
  /** Whether this writer has words now that it was not asked to write yet. */
  hasPending?: () => boolean;
  /**
   * Called as a flush begins. The answer is called once every writer has settled: whether nothing was
   * dropped unconfirmed meanwhile, and nothing waits.
   */
  beginDrain?: () => () => boolean;
}

interface RegisteredWriter {
  write: (reason: FlushReason) => unknown;
  options?: RegisteredDraftWriterOptions;
}

/** What writes the draft a composer still waits to write, by composer. */
const waiting = new Set<RegisteredWriter>();

/** `write` writes what its composer still waits to write, whenever {@link writeAllNow} asks, until the answer is called. */
export function writesWhenAsked(
  write: (reason: FlushReason) => unknown,
  options?: RegisteredDraftWriterOptions,
): () => void {
  const entry: RegisteredWriter = { write, options };
  waiting.add(entry);
  return () => {
    waiting.delete(entry);
  };
}

/** Whether a registered writer has words that it was not asked to write yet. */
export function hasPendingRegisteredWrites(): boolean {
  return [...waiting].some((entry) => entry.options?.hasPending?.() === true);
}

/**
 * Watch every registered writer that can drop words. The answer says, once all is written, whether none
 * dropped any unconfirmed since, and none has words waiting.
 */
export function beginWriteAllDrain(): () => boolean {
  const finalizers = [...waiting].flatMap((entry) => entry.options?.beginDrain?.() ?? []);
  return () => !hasPendingRegisteredWrites() && finalizers.every((confirmed) => confirmed());
}

/** How often writers with new words are asked again in one flush, so that it ends. */
const MAX_DRAIN_ROUNDS = 64;

/**
 * Hand everything over that still waits, and once more what was refused before: keeper quits or locks.
 * Settles once each that answers with a promise is over, and those that have new words by then were asked
 * again. `false` where a writer answers `false`: its words are in this page alone, and nobody may say
 * that all is written. A failure is its writer's own to tell ({@link draftsWritten}).
 */
export async function writeAllNow(reason: FlushReason = "quit"): Promise<boolean> {
  const refused = [...failed];
  const confirmed = await askWriters(reason);
  for (const [key, entry] of refused) {
    // What was asked for since is newer (or already in flight).
    if (failed.get(key) === entry && !chats.has(key)) {
      ask(key, entry.write, entry.label, entry.turn).catch(logFailure("drafts.again"));
    }
  }
  return confirmed;
}

/** Ask every writer in this very moment, and again those that have new words once all have settled. */
async function askWriters(reason: FlushReason): Promise<boolean> {
  const finalize = beginWriteAllDrain();
  let asked = [...waiting];
  for (let round = 0; round <= MAX_DRAIN_ROUNDS && asked.length > 0; round += 1) {
    // One that throws as it is asked has failed as any other, and keeps none of the rest from writing.
    const results = await Promise.allSettled(asked.map(async (entry) => await entry.write(reason)));
    if (results.some((said) => said.status === "fulfilled" && said.value === false)) return false;
    asked = [...waiting].filter((entry) => entry.options?.hasPending?.() === true);
  }
  return finalize();
}

type Write = () => Promise<void>;
interface Next {
  write: Write;
  label: string;
  turn: Turn;
  written: Promise<void>;
}
interface Chat {
  /** The write under way is over, whatever came of it. */
  over: Promise<void>;
  /** The newest write asked for since, and its end. */
  next: Next | null;
}
interface FailedChat {
  id: string;
  write: Write;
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

/** Monotonic revision of queued or started chat draft writes. */
export function chatDraftRevision(): number {
  return queuedChatRevision + startedChatRevision;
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

function begin(key: string, write: Write, label: string, turn: Turn): Promise<void> {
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
          label,
          reason: chatErrorReason(raw),
          turn,
        });
        notifyFailed();
      }
    },
  );
  const chat: Chat = { over: ended(written), next: null };
  chats.set(key, chat);
  void chat.over.then(() => {
    if (chat.next === null) chats.delete(key);
  });
  return written;
}

function ask(key: string, write: Write, label: string, turn = turnNow()): Promise<void> {
  const chat = chats.get(key);
  if (chat === undefined) return begin(key, write, label, turn);
  if (chat.next !== null) {
    chat.next.write = write;
    chat.next.label = label;
    chat.next.turn = turn;
    return chat.next.written;
  }
  const next: Next = {
    write,
    label,
    turn,
    written: chat.over.then(() => begin(key, next.write, next.label, next.turn)),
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

/**
 * Delete the chat's draft where it reads as one of `own`: it was sent, or emptied. What another window
 * wrote there stays, and Rust decides that as it deletes. Whether one stays.
 */
export async function clearDraft(
  accountId: string,
  roomId: string,
  own: readonly string[],
  label = defaultChatLabel(roomId),
): Promise<boolean> {
  startedChatRevision += 1;
  let stays = false;
  await ask(
    keyOf(accountId, roomId),
    async () => {
      stays = await core.clearDraft(accountId, roomId, own);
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
  const waits = chats.get(keyOf(accountId, roomId))?.next;
  if (waits) await ended(waits.written);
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
  queuedChatRevision = 0;
  startedChatRevision = 0;
}
