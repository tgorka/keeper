/** What the window knows of the notes vaults, and when it asks again: a phone or a tablet knows them a moment after its first page. */
import { waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import type { NoteVaultVm } from "@/lib/ipc/client";

const listeners = new Map<string, () => void>();
const notesVaults = vi.fn<() => Promise<NoteVaultVm[]>>();

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, heard: () => void) => {
    listeners.set(event, heard);
    return () => listeners.delete(event);
  },
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  notesVaults: () => notesVaults(),
  notesVaultActive: async () => null,
  notesVaultSetActive: async () => {},
}));

import {
  ensureNotesVaultsHydrated,
  notesVaultsStore,
  resetNotesVaultsStoreForTest,
} from "@/lib/stores/notes-vaults";

const VAULT = { id: "v1", name: "tgdrive" } as NoteVaultVm;
const NOT_READ = {
  code: "internal",
  message: "keeper is still reading this device's drives.",
  accountId: null,
  retriable: true,
};
const changed = () => listeners.get("keeper://notes-vaults-changed")?.();

beforeEach(() => {
  listeners.clear();
  notesVaults.mockReset();
  resetNotesVaultsStoreForTest();
});

it("takes no first answer for the last: a vault that comes later is there and chosen", async () => {
  notesVaults.mockResolvedValue([]);
  await ensureNotesVaultsHydrated();
  expect(notesVaultsStore.getState().vaults).toEqual([]);

  notesVaults.mockResolvedValue([VAULT]);
  changed();
  await waitFor(() =>
    expect(notesVaultsStore.getState()).toMatchObject({ vaults: [VAULT], activeVaultId: "v1" }),
  );
});

it("knows of no vaults, and not that there are none, while keeper has not read the drives", async () => {
  notesVaults.mockRejectedValue(NOT_READ);
  await ensureNotesVaultsHydrated();
  expect(notesVaultsStore.getState()).toMatchObject({ vaults: null, error: NOT_READ.message });

  notesVaults.mockResolvedValue([VAULT]);
  changed();
  await waitFor(() =>
    expect(notesVaultsStore.getState()).toMatchObject({ vaults: [VAULT], error: null }),
  );
});

it("reads once more for all that was said during a read, and ends with the newest answer", async () => {
  let answer = (_: NoteVaultVm[]) => {};
  notesVaults.mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  );
  notesVaults.mockResolvedValue([VAULT]);
  const first = ensureNotesVaultsHydrated();
  await waitFor(() => expect(listeners.size).toBe(1));
  for (let n = 0; n < 5; n += 1) changed();
  expect(notesVaults).toHaveBeenCalledTimes(1);
  answer([]);
  await first;
  expect(notesVaults).toHaveBeenCalledTimes(2);
  expect(notesVaultsStore.getState().vaults).toEqual([VAULT]);
});
