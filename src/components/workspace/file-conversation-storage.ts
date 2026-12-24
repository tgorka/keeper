/**
 * Per-device memory of which local T3 conversation a file was last talked about in,
 * plus pure resolution of which conversation opens beside an open file
 * (epic-open-and-read, story 1.5; CV/AD-5, CV/AD-8).
 *
 * Resolution precedence:
 * 1. The conversation this file was last talked about in on this device;
 * 2. Else the device's pinned conversation when it is on the local T3 server;
 * 3. Else a choice of recent local conversations or starting a new one (with any
 *    pinned conversation on a linked machine offered plainly in T3's window).
 */
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";

const STORAGE_KEY = "keeper:file-conversations:v1";
const MAX_REMEMBERED_FILES = 200;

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
    // Fall back to in-memory map if localStorage is unavailable.
  }
  return fallbackStore;
}

interface StoredRecord {
  threadId: string;
  atMs: number;
}

function readAll(): Record<string, StoredRecord> {
  try {
    const raw = storage().getItem(STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    const out: Record<string, StoredRecord> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (
        typeof v === "object" &&
        v !== null &&
        typeof (v as Record<string, unknown>).threadId === "string" &&
        (v as Record<string, unknown>).threadId !== ""
      ) {
        const rec = v as { threadId: string; atMs?: unknown };
        out[k] = {
          threadId: rec.threadId,
          atMs: typeof rec.atMs === "number" ? rec.atMs : 0,
        };
      }
    }
    return out;
  } catch {
    return {};
  }
}

function writeAll(map: Record<string, StoredRecord>): void {
  try {
    const entries = Object.entries(map)
      .sort((a, b) => b[1].atMs - a[1].atMs)
      .slice(0, MAX_REMEMBERED_FILES);
    storage().setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // Ignore storage errors.
  }
}

export function readFileConversation(fileLink: string): string | null {
  if (fileLink.trim() === "") return null;
  return readAll()[fileLink]?.threadId ?? null;
}

export function writeFileConversation(fileLink: string, threadId: string): void {
  if (fileLink.trim() === "" || threadId.trim() === "") return;
  const all = readAll();
  all[fileLink] = { threadId, atMs: Date.now() };
  writeAll(all);
}

export function clearFileConversation(fileLink: string): void {
  if (fileLink.trim() === "") return;
  const all = readAll();
  if (!(fileLink in all)) return;
  delete all[fileLink];
  writeAll(all);
}

export function resetFileConversationsForTest(): void {
  try {
    storage().removeItem(STORAGE_KEY);
  } catch {
    // Ignore storage errors.
  }
  memoryFallback.delete(STORAGE_KEY);
}

/**
 * Whether `pinned` lives on this device's local T3 server.
 *
 * A pinned conversation with `environmentId === null` is local. When `environmentId` is present,
 * it is local only if it matches the local environment prefix of local `companion.threads` rows
 * (`project.key` starts with `<environmentId>/`). Any other `environmentId` is a linked machine
 * that keeper's docked chat cannot address directly (CV/AD-3, CV/AD-5).
 */
export function isPinnedLocal(
  pinned: PinnedConversationVm | null,
  localThreads: readonly ThreadRowVm[],
): boolean {
  if (pinned === null) return false;
  if (pinned.environmentId === null || pinned.environmentId.trim() === "") {
    return true;
  }
  const localEnvs = new Set(
    localThreads
      .map((row) => row.project.key.split("/")[0]?.trim() ?? "")
      .filter((env) => env !== ""),
  );
  return localEnvs.size > 0 && localEnvs.has(pinned.environmentId);
}

export type ResolvedFileConversation =
  | { kind: "thread"; threadId: string; source: "file" | "pinned" }
  | { kind: "choose"; linkedPinned: PinnedConversationVm | null };

/** Resolve which conversation opens beside a file on this device. */
export function resolveInitialConversation(input: {
  lastThreadId: string | null;
  pinned: PinnedConversationVm | null;
  localThreads: readonly ThreadRowVm[];
}): ResolvedFileConversation {
  const { lastThreadId, pinned, localThreads } = input;
  if (lastThreadId !== null && lastThreadId.trim() !== "") {
    return { kind: "thread", threadId: lastThreadId, source: "file" };
  }
  if (pinned !== null && isPinnedLocal(pinned, localThreads)) {
    return { kind: "thread", threadId: pinned.threadId, source: "pinned" };
  }
  return {
    kind: "choose",
    linkedPinned: pinned !== null && !isPinnedLocal(pinned, localThreads) ? pinned : null,
  };
}
