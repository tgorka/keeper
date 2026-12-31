/**
 * Per-room unsent draft persistence on this device (epic-rooms story 6.3).
 *
 * A draft survives closing a room or being removed while connected (so the
 * person can still copy what they wrote), and is NEVER auto-sent on restore.
 * Sending clears only the sent text, keeping anything typed while `rooms.send`
 * was in flight.
 */

import { justStored, type NotOnDisk, saysWhatItHolds } from "@/lib/work-at-close";

const ROOM_DRAFT_PREFIX = "keeper:room-draft:";

interface SimpleStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

const memoryFallback = new Map<string, string>();
const fallbackStore: SimpleStorage = {
  getItem: (key) => memoryFallback.get(key) ?? null,
  setItem: (key, value) => {
    memoryFallback.set(key, value);
  },
  removeItem: (key) => {
    memoryFallback.delete(key);
  },
};

function storage(): SimpleStorage {
  try {
    const candidate = typeof window !== "undefined" ? window.localStorage : undefined;
    if (
      candidate &&
      typeof candidate.getItem === "function" &&
      typeof candidate.setItem === "function" &&
      typeof candidate.removeItem === "function"
    ) {
      return candidate;
    }
  } catch {
    // Fall back to in-memory map if localStorage throws.
  }
  return fallbackStore;
}

/** Room drafts held in memory alone because the browser's store did not take them. */
export function unkeptRoomDrafts(): NotOnDisk[] {
  const here: NotOnDisk[] = [];
  for (const [key, value] of memoryFallback) {
    if (value.length > 0) here.push({ key });
  }
  return here;
}

saysWhatItHolds(unkeptRoomDrafts);

export function roomDraftKey(target: { server: string; domain: string }, roomId: string): string {
  return `${target.server}\u0000${target.domain}\u0000${roomId}`;
}

export function readRoomDraft(key: string): string {
  const fullKey = `${ROOM_DRAFT_PREFIX}${key}`;
  if (memoryFallback.has(fullKey)) {
    return memoryFallback.get(fullKey) ?? "";
  }
  try {
    return storage().getItem(fullKey) ?? "";
  } catch {
    return memoryFallback.get(fullKey) ?? "";
  }
}

/** Whether the draft is on this device as `text`, and not in this page alone. */
export function isRoomDraftKept(key: string, text: string): boolean {
  if (text === "") return true;
  const fullKey = `${ROOM_DRAFT_PREFIX}${key}`;
  if (memoryFallback.has(fullKey)) return false;
  const store = storage();
  if (store === fallbackStore) return false;
  try {
    return store.getItem(fullKey) === text;
  } catch {
    return false;
  }
}

/** The draft for as long as it is in this page alone. */
export const roomDraftHere = (key: string, text: string): NotOnDisk[] =>
  isRoomDraftKept(key, text) ? [] : [{ key: `${ROOM_DRAFT_PREFIX}${key}` }];

export function writeRoomDraft(key: string, text: string): void {
  const fullKey = `${ROOM_DRAFT_PREFIX}${key}`;
  if (text.length === 0) {
    memoryFallback.delete(fullKey);
    try {
      const store = storage();
      if (store !== fallbackStore) {
        store.removeItem(fullKey);
      }
    } catch {
      // Best-effort cleanup.
    }
    return;
  }
  try {
    const store = storage();
    if (store === fallbackStore) {
      memoryFallback.set(fullKey, text);
      return;
    }
    store.setItem(fullKey, text);
    memoryFallback.delete(fullKey);
    justStored(fullKey);
  } catch {
    memoryFallback.set(fullKey, text);
  }
}

export function clearRoomDraft(key: string): void {
  writeRoomDraft(key, "");
}

/**
 * Clear only what was sent from the composer draft, preserving anything the
 * person appended or rewrote while `rooms.send` was in flight.
 */
export function clearSentFromDraft(current: string, sentRaw: string, sentTrimmed: string): string {
  if (current === sentRaw || current.trim() === sentTrimmed) {
    return "";
  }
  if (sentRaw.length > 0 && current.startsWith(sentRaw)) {
    return current.slice(sentRaw.length).replace(/^\s+/, "");
  }
  const leadingTrimmed = current.trimStart();
  if (sentTrimmed.length > 0 && leadingTrimmed.startsWith(sentTrimmed)) {
    return leadingTrimmed.slice(sentTrimmed.length).replace(/^\s+/, "");
  }
  return current;
}

/**
 * Append a handed-over draft (e.g. passage comments, story 6.7) below any
 * existing unsent text in a room's composer. Deduplicated per `(roomKey, handoverId)`
 * so the same hand-over is never placed twice, and NEVER auto-sent.
 */
const appliedRoomHandovers = new Map<string, Set<string>>();

export function placeHandoverInRoomDraft(
  roomKey: string,
  currentDraft: string,
  handoverText: string,
  handoverId?: string,
): { nextDraft: string; placed: boolean } {
  const incoming = handoverText.trim();
  if (incoming === "") return { nextDraft: currentDraft, placed: false };
  if (handoverId) {
    let seen = appliedRoomHandovers.get(roomKey);
    if (!seen) {
      seen = new Set<string>();
      appliedRoomHandovers.set(roomKey, seen);
    }
    if (seen.has(handoverId)) {
      return { nextDraft: currentDraft, placed: true };
    }
    seen.add(handoverId);
  }
  const existing = currentDraft.trimEnd();
  const nextDraft = existing === "" ? incoming : `${existing}\n\n${incoming}`;
  writeRoomDraft(roomKey, nextDraft);
  return { nextDraft, placed: true };
}

/** Test-only helper to reset both memory fallback and localStorage room drafts. */
export function clearAllRoomDraftsForTest(): void {
  memoryFallback.clear();
  appliedRoomHandovers.clear();
  try {
    const candidate = typeof window !== "undefined" ? window.localStorage : undefined;
    if (candidate && typeof candidate.removeItem === "function") {
      const toDelete: string[] = [];
      for (let i = 0; i < candidate.length; i += 1) {
        const k = candidate.key(i);
        if (k?.startsWith(ROOM_DRAFT_PREFIX)) toDelete.push(k);
      }
      for (const k of toDelete) candidate.removeItem(k);
    }
  } catch {
    // Ignore storage errors in tests.
  }
}
