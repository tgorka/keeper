/**
 * Per-device memory of which local T3 conversation a file was last talked about in,
 * plus pure resolution of which conversation opens beside an open file
 * (epic-open-and-read, story 1.5; CV/AD-5, CV/AD-8).
 *
 * Resolution precedence:
 * 1. The conversation this file was last talked about in on this device;
 * 2. Else the device's pinned conversation when it is known to be on the local T3 server;
 * 3. Else a choice of recent local conversations or starting a new one (offering a linked-machine
 *    pinned conversation in T3's window, and saying neither local nor linked when this machine's
 *    environment is not yet known).
 */
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";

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

/** The file has another name since, as the node the map got for it: its conversation goes on under that one. */
export function carryFileConversation(from: string, to: string): void {
  const all = readAll();
  const its = all[from];
  if (its === undefined || from === to || to.trim() === "") return;
  delete all[from];
  const there = all[to];
  if (there === undefined || there.atMs < its.atMs) all[to] = its;
  writeAll(all);
}

/** Of files the map had no node for: their names are none of links (`src/lib/leaf-key.ts`). */
const WITHOUT_NODE = /^(entry|note) /;

/**
 * The conversation kept by `keptAs()`, or by a name the file had `before` it had that one: closed before the map got
 * its node, nobody carried it over. Those names have to be looked up, so only while any is kept so.
 */
export async function findFileConversation(
  keptAs: () => string,
  before: (() => Promise<readonly string[]>) | undefined,
): Promise<string | null> {
  const own = readFileConversation(keptAs());
  if (own !== null || before === undefined) return own;
  if (!Object.keys(readAll()).some((name) => WITHOUT_NODE.test(name))) return null;
  for (const name of await before()) carryFileConversation(name, keptAs());
  return readFileConversation(keptAs());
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

/** Optional `environmentId` field supplied by story 2.6 on `ThreadsPageVm` or `CompanionStatusVm`. */
export type WithOptionalEnvironmentId<T> = T & { environmentId?: string | null };

export interface LocalEnvironmentContext {
  threadsPage?: WithOptionalEnvironmentId<ThreadsPageVm> | null;
  status?: WithOptionalEnvironmentId<CompanionStatusVm> | null;
  localThreads?: readonly ThreadRowVm[];
}

/**
 * Determine this machine's T3 environment id in priority order:
 * 1. `threadsPage.environmentId` (supplied by story 2.6 on `companion.threads`);
 * 2. `status.environmentId` if provided by `companion.status`;
 * 3. The environment prefix of a local `ThreadRowVm.project.key` (`<env>/<projectId>`).
 * Returns `null` when nothing tells keeper this machine's environment yet.
 */
export function readLocalEnvironmentId(context: LocalEnvironmentContext): string | null {
  const fromPage = context.threadsPage?.environmentId?.trim();
  if (fromPage) return fromPage;

  const fromStatus = context.status?.environmentId?.trim();
  if (fromStatus) return fromStatus;

  const rows = context.localThreads ?? context.threadsPage?.rows ?? [];
  for (const row of rows) {
    const slash = row.project.key.indexOf("/");
    if (slash > 0) {
      const env = row.project.key.slice(0, slash).trim();
      if (env !== "") return env;
    }
  }
  return null;
}

/** Where a pinned conversation lives relative to this device's local T3 server. */
export type PinnedLocality = "local" | "linked" | "unknown";

/**
 * Classify whether `pinned` is on this device's local T3 server, on a linked machine,
 * or not yet determinable (never guesses `"linked"` when no local environment id is known).
 */
export function classifyPinnedLocality(
  pinned: PinnedConversationVm,
  context: LocalEnvironmentContext,
): PinnedLocality {
  const pinnedEnv = pinned.environmentId?.trim() ?? "";
  if (pinnedEnv === "") {
    return "local";
  }
  const localEnv = readLocalEnvironmentId(context);
  if (localEnv === null) {
    return "unknown";
  }
  return pinnedEnv === localEnv ? "local" : "linked";
}

export type ResolvedFileConversation =
  | { kind: "thread"; threadId: string; source: "file" | "pinned" }
  | {
      kind: "choose";
      pinnedLocality: PinnedLocality | null;
      noticePinned: PinnedConversationVm | null;
    };

/** Resolve which conversation opens beside a file on this device. */
export function resolveInitialConversation(input: {
  lastThreadId: string | null;
  pinned: PinnedConversationVm | null;
  threadsPage?: WithOptionalEnvironmentId<ThreadsPageVm> | null;
  status?: WithOptionalEnvironmentId<CompanionStatusVm> | null;
  localThreads: readonly ThreadRowVm[];
}): ResolvedFileConversation {
  const { lastThreadId, pinned, threadsPage, status, localThreads } = input;
  if (lastThreadId !== null && lastThreadId.trim() !== "") {
    return { kind: "thread", threadId: lastThreadId, source: "file" };
  }
  if (pinned !== null) {
    const locality = classifyPinnedLocality(pinned, { threadsPage, status, localThreads });
    if (locality === "local") {
      return { kind: "thread", threadId: pinned.threadId, source: "pinned" };
    }
    return { kind: "choose", pinnedLocality: locality, noticePinned: pinned };
  }
  return { kind: "choose", pinnedLocality: null, noticePinned: null };
}
