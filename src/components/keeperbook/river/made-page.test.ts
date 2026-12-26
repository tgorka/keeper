/** A page made this moment goes to the map only when the drive has it, whoever closed it in between (story 3.4). */
import { beforeEach, expect, it, vi } from "vitest";
import { goToView } from "@/lib/go-to-view";
import { type JournalHead, journalStore, ownerOf } from "@/lib/keeperbook/session/journal-store";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { entryOfMade, openMade } from "./made-page";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/go-to-view", () => ({ goToView: vi.fn() }));
vi.mock("@/lib/keeperbook/session/principal", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/keeperbook/session/principal")>()),
  principalNow: () => "device",
}));
vi.mock("@/lib/keeperbook/session/journal-store", async (importOriginal) => {
  const { MemoryDisk } = await import("@/lib/keeperbook/session/memory-store");
  const disk = new MemoryDisk();
  return {
    ...(await importOriginal<typeof import("@/lib/keeperbook/session/journal-store")>()),
    journalStore: () => disk,
  };
});

const PAGE = {
  server: "https://hq.example",
  domain: "team",
  entryId: "queued-1",
  title: "Untitled 1",
};

/** What this device keeps of the page: it is open nowhere, as after the sender of waiting work passed by. */
async function kept(more: Partial<JournalHead>) {
  const { server, domain, entryId, title } = PAGE;
  const owner = ownerOf("device", server, domain, entryId);
  const head: JournalHead = {
    id: `${owner}\nwriter`,
    owner,
    principal: "device",
    server,
    domain,
    entryId,
    writer: "writer",
    title,
    place: { drive: "main", path: "wiki/notebooks/Fieldwork/Untitled 1.page.html" },
    unborn: true,
    gone: false,
    mark: "b1",
    handed: [],
    live: 0,
    within: 0,
    erased: {},
    strays: [],
    changedMs: 1,
    ...more,
  };
  await journalStore().write({ heads: [head] });
}

beforeEach(() => {
  vi.mocked(goToView).mockReset();
  keeperbookStore.getState().closePage();
});

it("waits in the queue: it has a name, and opens in Keeperbook itself", async () => {
  await kept({});
  const open = vi.fn();
  await openMade(PAGE, { gone: () => false, open }, 50);
  expect(open).not.toHaveBeenCalled();
  expect(keeperbookStore.getState().page).toEqual(PAGE);
  expect(goToView).toHaveBeenCalledWith("keeperbook");
});

it("leaves whoever went on where they are, with a connection and without one", async () => {
  await kept({});
  let gone = false;
  const open = vi.fn();
  const waiting = openMade(PAGE, { gone: () => gone, open }, 5000);
  gone = true;
  await waiting;
  await kept({ unborn: false });
  await openMade(PAGE, { gone: () => gone, open }, 5000);
  expect(open).not.toHaveBeenCalled();
  expect(goToView).not.toHaveBeenCalled();
  expect(keeperbookStore.getState().page).toBeNull();
});

it("goes to the map as soon as the drive has it", async () => {
  await kept({});
  const entry = entryOfMade(PAGE, 5000);
  await kept({ unborn: false });
  expect(await entry).toBe("queued-1");
});

it("is not kept back by a page of another drive that has the same name", async () => {
  await kept({ domain: "home" });
  expect(await entryOfMade(PAGE, 50)).toBe("queued-1");
});
