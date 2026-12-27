/**
 * The writes of a chat's one kept draft, in the order they were asked for (Story 7.1; Companion E05 S2).
 *
 * One write of a chat is under way at a time. What is asked for meanwhile waits, and only the newest of
 * it is written then: a composer may ask at every change of its text, and nothing older lands after
 * something newer. While none is under way, a write leaves the page as it is asked for.
 */
import { createContext } from "react";
import * as core from "@/lib/ipc/client";

/**
 * Whether each change of a draft in this window goes to Rust as it is made, and not shortly after. The
 * messages window's does: it may close at any moment, and keeper with it, and no text waits here then.
 */
export const DraftsAtOnce = createContext(false);

/** Optional hooks for registered shutdown writers that may accumulate new edits or discards while sibling writers settle. */
export interface RegisteredDraftWriterOptions {
  /** Whether this writer currently has new pending work to drain. */
  hasPending?: () => boolean;
  /**
   * Called at the start of a shutdown drain; returns a finalizer invoked once all writers settle
   * to confirm no intervening unconfirmed discard or pending work remains.
   */
  beginDrain?: () => () => boolean;
}

interface RegisteredWriter {
  write: () => unknown;
  options?: RegisteredDraftWriterOptions;
}

/** What writes the draft a composer still waits to write, by composer. */
const waiting = new Set<RegisteredWriter>();

/** `write` writes what its composer still waits to write, whenever {@link writeAllNow} asks, until the answer is called. */
export function writesWhenAsked(
  write: () => unknown,
  options?: RegisteredDraftWriterOptions,
): () => void {
  const entry: RegisteredWriter = { write, options };
  waiting.add(entry);
  return () => {
    waiting.delete(entry);
  };
}

/** Whether any registered shutdown writer reports new pending work still to drain. */
export function hasPendingRegisteredWrites(): boolean {
  for (const entry of waiting) {
    if (entry.options?.hasPending?.() === true) {
      return true;
    }
  }
  return false;
}

/**
 * Capture shutdown-window tracking across every registered writer that supports it. Calling the
 * returned finalizer returns `true` only when no unconfirmed discard occurred during the window
 * and no registered writer still reports pending work.
 */
export function beginWriteAllDrain(): () => boolean {
  const finalizers: (() => boolean)[] = [];
  for (const entry of waiting) {
    const fin = entry.options?.beginDrain?.();
    if (fin !== undefined) {
      finalizers.push(fin);
    }
  }
  return () => {
    if (hasPendingRegisteredWrites()) {
      return false;
    }
    for (const fin of finalizers) {
      if (!fin()) {
        return false;
      }
    }
    return true;
  };
}

/**
 * Thrown by a writer registered with {@link writesWhenAsked} when persistence was not confirmed by
 * Rust (e.g. vault locked or storage error) and the window must not acknowledge shutdown completion.
 */
export class DraftWriteUnconfirmedError extends Error {
  readonly unconfirmed = true;
  constructor(message = "draft write not confirmed") {
    super(message);
    this.name = "DraftWriteUnconfirmedError";
  }
}

/** Whether `error` explicitly signals an unconfirmed draft write. */
export function isDraftWriteUnconfirmedError(error: unknown): error is DraftWriteUnconfirmedError {
  return error instanceof DraftWriteUnconfirmedError;
}

function resultsConfirmed(results: readonly PromiseSettledResult<unknown>[]): boolean {
  for (const result of results) {
    if (result.status === "fulfilled" && result.value === false) {
      return false;
    }
    if (result.status === "rejected" && isDraftWriteUnconfirmedError(result.reason)) {
      return false;
    }
  }
  return true;
}

/** Upper bound on post-settlement re-drain rounds to guarantee termination. */
const MAX_DRAIN_ROUNDS = 64;

/**
 * Hand everything over that still waits: keeper quits. Settles once each that answers with a
 * promise is over, re-draining any writers that accumulated new pending edits while sibling
 * writers were settling. Resolves `false` when any registered writer explicitly signals an
 * unconfirmed write (returning `false`, rejecting with {@link DraftWriteUnconfirmedError}, or
 * reporting an intervening unconfirmed discard), so shutdown does not acknowledge completion while
 * unsaved text remains in memory only; generic rejections from other writers still settle and
 * return `true`.
 */
export async function writeAllNow(): Promise<boolean> {
  const finalize = beginWriteAllDrain();
  const initialResults = await Promise.allSettled([...waiting].map((entry) => entry.write()));
  if (!resultsConfirmed(initialResults)) {
    return false;
  }
  for (let round = 0; round < MAX_DRAIN_ROUNDS; round += 1) {
    const pending = [...waiting].filter((entry) => entry.options?.hasPending?.() === true);
    if (pending.length === 0) {
      break;
    }
    const retryResults = await Promise.allSettled(pending.map((entry) => entry.write()));
    if (!resultsConfirmed(retryResults)) {
      return false;
    }
  }
  return finalize();
}

type Write = () => Promise<void>;
interface Next {
  write: Write;
  written: Promise<void>;
}
interface Chat {
  /** The write under way is over, whatever came of it. */
  over: Promise<void>;
  /** The newest write asked for since, and its end. */
  next: Next | null;
}

const chats = new Map<string, Chat>();
const keyOf = (accountId: string, roomId: string) => `${accountId}\u0000${roomId}`;

/** Settles as `written` ends, however it does. A failure is whose the write is: they have `written`. */
const ended = (written: Promise<void>) =>
  new Promise<void>((ok) => {
    written.then(ok, () => ok());
  });

function begin(key: string, write: Write): Promise<void> {
  // Begun in this very moment; one that cannot be begun has failed as any other.
  const written = (async () => await write())();
  const chat: Chat = { over: ended(written), next: null };
  chats.set(key, chat);
  void chat.over.then(() => {
    if (chat.next === null) chats.delete(key);
  });
  return written;
}

function ask(key: string, write: Write): Promise<void> {
  const chat = chats.get(key);
  if (chat === undefined) return begin(key, write);
  if (chat.next !== null) {
    chat.next.write = write;
    return chat.next.written;
  }
  const next: Next = { write, written: chat.over.then(() => begin(key, next.write)) };
  chat.next = next;
  return next.written;
}

/** Write `body` as the chat's draft; settles with the write that holds it, or one asked for after it. */
export function saveDraft(accountId: string, roomId: string, body: string): Promise<void> {
  return ask(keyOf(accountId, roomId), () => core.saveDraft(accountId, roomId, body));
}

/**
 * Delete the chat's draft where it reads as one of `own`: it was sent, or emptied. What another window
 * wrote there stays, and Rust decides that as it deletes. Whether one stays.
 */
export async function clearDraft(
  accountId: string,
  roomId: string,
  own: readonly string[],
): Promise<boolean> {
  let stays = false;
  await ask(keyOf(accountId, roomId), async () => {
    stays = await core.clearDraft(accountId, roomId, own);
  });
  return stays;
}

/**
 * Keep `body` where the chat has no draft by then, and leave one that it has: what another window's
 * message took away is put back, and what was written there stays. A write that waits is newer.
 */
export function keepDraft(accountId: string, roomId: string, body: string): Promise<void> {
  const key = keyOf(accountId, roomId);
  return chats.get(key)?.next?.written ?? ask(key, () => core.keepDraft(accountId, roomId, body));
}

/** The chat's draft, as the last write that was asked for here leaves it. */
export async function loadDraft(accountId: string, roomId: string): Promise<string | null> {
  const waits = chats.get(keyOf(accountId, roomId))?.next;
  if (waits) await ended(waits.written);
  return await core.loadDraft(accountId, roomId);
}

/** Settles once Rust has answered every write that was asked for. */
export async function draftsWritten(): Promise<void> {
  const last = [...chats.values()].map(({ over, next }) =>
    next === null ? over : ended(next.written),
  );
  await Promise.all(last);
}
