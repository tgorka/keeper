/**
 * Test-only: what stands in for keeper around a page on the real map. A mock holds for the file that asks for it, so each test
 * file asks by itself: `vi.mock("@/lib/ipc/client", async (real) => (await import("./test/page-mocks")).ipc(await real()));`
 */
import { vi } from "vitest";
import type { FakeDrive } from "@/lib/keeperbook/session/fake-drive";

/** The drive whose files are read, and whether one may write there. */
export const at = { drive: null as FakeDrive | null, writable: true };

export function ipc(real: object) {
  const reads = () => (at.drive as FakeDrive).reads;
  return {
    ...real,
    connectionOrigin: vi.fn(async () => null),
    settingsPublication: vi.fn(async () => null),
    journeyHoldClose: vi.fn(async () => {}),
    filesReadonlyGet: vi.fn(),
    filesUnreadableDrafts: vi.fn(async () => []),
    filesReadonlyText: (domain: string, id: string) => reads().text(domain, id),
    filesReadonlyBytes: (domain: string, id: string) => reads().bytes(domain, id),
    filesReadonlyRoots: async () => [
      { domain: "neuradrive", drive: "main", write: { writable: at.writable, reason: null } },
    ],
    hqStatusSubscribe: vi.fn(async (told: (status: unknown) => void) => {
      told({ databases: [{ name: "neuradrive", state: "connected" }] });
      return "status";
    }),
    hqStatusUnsubscribe: vi.fn(async () => {}),
    hqDomainsSubscribe: vi.fn(async () => "domains"),
    hqDomainsUnsubscribe: vi.fn(async () => {}),
  };
}

/** One disk for the file's tests, as a window has one. */
export async function journals(real: object) {
  const { MemoryDisk, MemoryLocks } = await import("@/lib/keeperbook/session/memory-store");
  const [disk, locks] = [new MemoryDisk(), new MemoryLocks()];
  return { ...real, journalStore: () => disk, journalLocks: () => locks };
}
