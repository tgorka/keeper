/**
 * Per-thread draft and pending-command persistence across restarts (C2-REQ-10, C2-REQ-12).
 *
 * A draft survives closing and reopening keeper, and is NEVER dispatched automatically on
 * restore (INV-2, CV/AD-3). When a send fails mid-flight (e.g. dropped connection), we also
 * remember the `(text, commandId, messageId)` tuple so retrying the same text sends the exact
 * same `commandId` and T3 applies it at most once.
 */

import { justStored, type NotOnDisk } from "@/lib/work-at-close";

const DRAFT_PREFIX = "keeper:companion-chat-draft:";
const PENDING_PREFIX = "keeper:companion-chat-pending:";
const HANDOVER_PREFIX = "keeper:companion-chat-handover:";
const MAX_APPLIED_HANDOVERS = 32;

export interface PendingSend {
  text: string;
  commandId: string;
  messageId: string;
}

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

export function readChatDraft(threadId: string): string {
  try {
    return storage()?.getItem(`${DRAFT_PREFIX}${threadId}`) ?? "";
  } catch {
    return "";
  }
}

/** Whether the draft is on this device as `text`, and not in this page alone. */
export function isChatDraftKept(threadId: string, text: string): boolean {
  if (text === "") return true;
  return storage() !== fallbackStore && readChatDraft(threadId) === text;
}

/** The draft for as long as it is in this page alone. */
export const chatDraftHere = (threadId: string, text: string): NotOnDisk[] =>
  isChatDraftKept(threadId, text) ? [] : [{ key: `${DRAFT_PREFIX}${threadId}` }];

export function writeChatDraft(threadId: string, text: string): void {
  try {
    const store = storage();
    if (!store) return;
    if (text.length === 0) {
      store.removeItem(`${DRAFT_PREFIX}${threadId}`);
    } else {
      store.setItem(`${DRAFT_PREFIX}${threadId}`, text);
      justStored(`${DRAFT_PREFIX}${threadId}`);
    }
  } catch {
    // Storage unavailable or full; keep the draft in memory.
  }
}

export function clearChatDraft(threadId: string): void {
  try {
    storage()?.removeItem(`${DRAFT_PREFIX}${threadId}`);
  } catch {
    // Ignore storage errors.
  }
}

export function readPendingSend(threadId: string): PendingSend | null {
  try {
    const raw = storage()?.getItem(`${PENDING_PREFIX}${threadId}`);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (
      typeof parsed === "object" &&
      parsed !== null &&
      typeof (parsed as Record<string, unknown>).text === "string" &&
      typeof (parsed as Record<string, unknown>).commandId === "string" &&
      typeof (parsed as Record<string, unknown>).messageId === "string"
    ) {
      const p = parsed as PendingSend;
      return { text: p.text, commandId: p.commandId, messageId: p.messageId };
    }
    return null;
  } catch {
    return null;
  }
}

export function writePendingSend(threadId: string, pending: PendingSend): void {
  try {
    storage()?.setItem(`${PENDING_PREFIX}${threadId}`, JSON.stringify(pending));
  } catch {
    // Ignore storage errors.
  }
}

export function clearPendingSend(threadId: string): void {
  try {
    storage()?.removeItem(`${PENDING_PREFIX}${threadId}`);
  } catch {
    // Ignore storage errors.
  }
}

/** Put handed-over text below any existing saved draft without dropping either. */
export function mergeDraftText(existing: string, incoming: string): string {
  if (incoming.trim().length === 0) return existing;
  if (existing.trim().length === 0) return incoming;
  return `${existing.trimEnd()}\n\n${incoming}`;
}

/**
 * Clear only what was sent from the composer draft, preserving anything the
 * person appended or rewrote while `companion.send` was in flight.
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

function readHandoverTokens(threadId: string): string[] {
  try {
    const raw = storage()?.getItem(`${HANDOVER_PREFIX}${threadId}`);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function hasAppliedHandover(threadId: string, token: string): boolean {
  return readHandoverTokens(threadId).includes(token);
}

export function markAppliedHandover(threadId: string, token: string): void {
  try {
    const existing = readHandoverTokens(threadId);
    if (existing.includes(token)) return;
    const next = [...existing, token].slice(-MAX_APPLIED_HANDOVERS);
    storage()?.setItem(`${HANDOVER_PREFIX}${threadId}`, JSON.stringify(next));
  } catch {
    // Ignore storage errors.
  }
}

export function clearAppliedHandovers(threadId: string): void {
  try {
    storage()?.removeItem(`${HANDOVER_PREFIX}${threadId}`);
  } catch {
    // Ignore storage errors.
  }
}

/** Mint a new client command/message id (UUID v4 where crypto is available). */
export function mintCommandId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `keeper-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`;
}
