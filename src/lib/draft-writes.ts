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
  const written = write();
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

/** Delete the chat's draft: it was sent, or emptied. */
export function clearDraft(accountId: string, roomId: string): Promise<void> {
  return ask(keyOf(accountId, roomId), () => core.clearDraft(accountId, roomId));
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
