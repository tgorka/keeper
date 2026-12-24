/**
 * Device-local memory of which room a person last used beside a given file
 * (epic-rooms story 6.7; C6-REQ-16, CV/AD-8, CV/AD-10).
 *
 * Mirrors `file-conversation-storage.ts`: stored per device in `localStorage`
 * with an in-memory fallback and capped at 200 files. Never synced.
 */
import type { DomainVm } from "@/lib/core/gen/operations";

const STORAGE_KEY = "keeper:file-rooms:v1";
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

interface StoredFileRoom {
  roomId: string;
  atMs: number;
}

function readAll(): Record<string, StoredFileRoom> {
  try {
    const raw = storage().getItem(STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    const out: Record<string, StoredFileRoom> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (
        typeof v === "object" &&
        v !== null &&
        typeof (v as Record<string, unknown>).roomId === "string" &&
        (v as Record<string, unknown>).roomId !== ""
      ) {
        const rec = v as { roomId: string; atMs?: unknown };
        out[k] = {
          roomId: rec.roomId,
          atMs: typeof rec.atMs === "number" ? rec.atMs : 0,
        };
      }
    }
    return out;
  } catch {
    return {};
  }
}

function writeAll(map: Record<string, StoredFileRoom>): void {
  try {
    const entries = Object.entries(map)
      .sort((a, b) => b[1].atMs - a[1].atMs)
      .slice(0, MAX_REMEMBERED_FILES);
    storage().setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // Ignore storage errors.
  }
}

export function fileRoomKey(target: DomainVm, entryId: string): string {
  return `${target.server}\u0000${target.domain}\u0000${entryId}`;
}

export function readFileRoom(key: string): string | null {
  if (key.trim() === "") return null;
  return readAll()[key]?.roomId ?? null;
}

export function writeFileRoom(key: string, roomId: string): void {
  if (key.trim() === "" || roomId.trim() === "") return;
  const all = readAll();
  all[key] = { roomId, atMs: Date.now() };
  writeAll(all);
}

export function clearFileRoom(key: string): void {
  if (key.trim() === "") return;
  const all = readAll();
  if (!(key in all)) return;
  delete all[key];
  writeAll(all);
}

export function resetFileRoomsForTest(): void {
  try {
    storage().removeItem(STORAGE_KEY);
  } catch {
    // Ignore storage errors.
  }
  memoryFallback.delete(STORAGE_KEY);
}
