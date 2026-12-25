/** The nodes of pages (story 3.4), over the fake drive and its graph, which answers as `keeper-graph` and the server do. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { domainsMoved } from "@/lib/domains-moved";
import type { Shelf } from "../shelf";
import { FakeDrive, TARGET } from "./fake-drive";
import type { FollowLink } from "./link";
import { MemoryDisk, MemoryLocks } from "./memory-store";
import { AT_ONCE } from "./on-the-map";
import { LINGER_MS } from "./open-page";
import { band, page } from "./page-fixture";
import type { OpenedPage } from "./page-session";
import { createSender, type Sender } from "./send-waiting";
import { createShelf } from "./shelf-data";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const PLACE = { ...TARGET, drive: "main" };
const WORK = "wiki/notebooks/Work";
const linked: FollowLink = (told) => {
  told(() => true);
  return () => {};
};

let laptop: FakeDrive;
let senders: Sender[] = [];
let made = 0;

function shelfOf(device: FakeDrive, follow: FollowLink = linked, writable = true): Shelf {
  const { client } = device;
  const call = client.call.bind(client) as (id: string, input: unknown) => Promise<unknown>;
  const withDomains = {
    ...client,
    call: async (id: string, input: unknown) =>
      id === "app.domains" ? { domains: [TARGET] } : call(id, input),
  } as typeof client;
  const kept = {
    store: new MemoryDisk(),
    locks: new MemoryLocks(),
    principal: () => "me",
    reads: device.reads,
  };
  // As in every window that used Keeperbook (`keep-sending.ts`): closed pages reach their drive by it.
  senders.push(createSender(withDomains, { ...kept, follow }));
  return createShelf(withDomains, {
    ...kept,
    newText: ({ title }) => {
      made += 1;
      return page([band(`m${made}`)], title);
    },
    roots: async () => [{ domain: "alpha", drive: "main", writable }],
    memory: null,
    follow,
  });
}

const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const nodes = () => [...laptop.nodes.values()].map(({ title }) => title);
const edits = (device: FakeDrive) =>
  device.calls
    .filter(({ operation }) => operation === "graph.edit")
    .map(({ input }) => input.edit as { kind: string; said?: { title: string }; title?: string });
const work = async (shelf: Shelf) => {
  const found = (await shelf.notebooks(PLACE)).find(({ name }) => name === "Work");
  if (found === undefined) throw new Error("no notebook");
  return found;
};
/** Lists the pages and lets what follows from that be done. */
const look = async (shelf: Shelf) => {
  const pages = await shelf.pages(PLACE, null);
  await pass(50);
  return pages;
};

beforeEach(async () => {
  vi.useFakeTimers();
  await import("@/components/viewers/live/live-file");
  laptop = new FakeDrive();
  laptop.graph = true;
  for (const folder of ["wiki", "wiki/notebooks", WORK, "inbox"]) laptop.folders.add(folder);
});

afterEach(async () => {
  for (const sender of senders) sender.stop();
  senders = [];
  await pass(LINGER_MS + 1_000);
  vi.useRealTimers();
});

describe("a page made on a computer", () => {
  it("has a node called as the page is once its file is there, and only one", async () => {
    const shelf = shelfOf(laptop);
    const one = await shelf.createPage(PLACE, await work(shelf));
    await pass(3_000);
    expect(nodes()).toEqual(["Untitled 1"]);
    await look(shelf);
    await look(shelf);
    expect(edits(laptop)).toEqual([
      { kind: "add_entry", entry_id: expect.any(String), said: { title: "Untitled 1" } },
    ]);
    const [listed] = await shelf.pages(PLACE, null);
    expect(listed).toMatchObject({ title: one.title, nodeId: "node-1" });
  });

  it("is there at once without a connection, and gets its node when its file is made", async () => {
    const shelf = shelfOf(laptop);
    const book = await work(shelf);
    laptop.offline = true;
    const one = await shelf.createPage(PLACE, book);
    expect(one.title).toBe("Untitled 1");
    await pass(5_000);
    expect(edits(laptop)).toEqual([]);
    // The device's queue takes it to the server.
    laptop.offline = false;
    laptop.letGo();
    await pass(60_000);
    expect(nodes()).toEqual(["Untitled 1"]);
    expect(edits(laptop)).toHaveLength(1);
  });

  it("is not held up by a graph that does not answer", async () => {
    const shelf = shelfOf(laptop);
    laptop.onCall = (operation) => {
      if (operation === "graph.edit") throw new Error("no answer");
    };
    const session = (await shelf.open(
      await shelf.createPage(PLACE, await work(shelf)),
    )) as OpenedPage;
    await pass(3_000);
    expect(session.state).toMatchObject({ save: "saved", notice: null });
    // It is tried again, for as long as the listing says it has none.
    laptop.onCall = null;
    await pass(61_000);
    await look(shelf);
    expect(nodes()).toEqual(["Untitled 1"]);
    void session.close();
  });

  it("gives a saved copy a node of its own", async () => {
    laptop.file("a", `${WORK}/One.page.html`, page([band("a")], "One"));
    const shelf = shelfOf(laptop);
    const [one] = await look(shelf);
    const session = await shelf.open(one);
    const copying = shelf.saveCopy(session, PLACE, "One");
    await pass(3_000);
    expect((await copying)?.title).toBe("One 2");
    expect(nodes().sort()).toEqual(["One", "One 2"]);
    void session.close();
  });
});

describe("a page without a node", () => {
  it("gets none on a tablet, which has no graph, and is asked about once", async () => {
    laptop.graph = false;
    const shelf = shelfOf(laptop);
    const session = (await shelf.open(
      await shelf.createPage(PLACE, await work(shelf)),
    )) as OpenedPage;
    await pass(3_000);
    expect(session.state.save).toBe("saved");
    for (let i = 0; i < 3; i += 1) await look(shelf);
    expect(edits(laptop)).toHaveLength(1);
    // The device was given the graph since.
    laptop.graph = true;
    domainsMoved();
    await pass(10 * 60_000);
    await look(shelf);
    expect(nodes()).toEqual(["Untitled 1"]);
    void session.close();
  });

  it("gets one from the first computer that lists it, quietly", async () => {
    laptop.file("a", `${WORK}/From the tablet.page.html`, page([band("a")]));
    await look(shelfOf(laptop));
    expect(nodes()).toEqual(["From the tablet"]);
  });

  it("ends with one node when two computers list it at the same time", async () => {
    laptop.file("a", `${WORK}/Both.page.html`, page([band("a")]));
    const other = laptop.twin();
    other.graph = true;
    // Neither has heard of the other's node when it asks.
    laptop.lagging = true;
    other.lagging = true;
    const shelves = [shelfOf(laptop), shelfOf(other)];
    await Promise.all(shelves.map(look));
    expect(edits(laptop)).toHaveLength(1);
    expect(edits(other)).toHaveLength(1);
    expect(nodes()).toEqual(["Both"]);
    laptop.lagging = false;
    other.lagging = false;
    const [[mine], [theirs]] = await Promise.all(shelves.map(look));
    expect(mine.nodeId).toBe("node-1");
    expect(theirs.nodeId).toBe("node-1");
    expect(edits(other)).toHaveLength(1);
  });

  it("waits while the server is not reached: no edit is left to be refused later", async () => {
    laptop.file("a", `${WORK}/Later.page.html`, page([band("a")]));
    let up = false;
    const shelf = shelfOf(laptop, (told) => {
      told(() => up);
      return () => {};
    });
    await look(shelf);
    expect(edits(laptop)).toEqual([]);
    up = true;
    await look(shelf);
    expect(nodes()).toEqual(["Later"]);
  });

  it("is left alone where it is a clashed copy, no page, or was taken off the map", async () => {
    laptop.file("a", `${WORK}/A.page.sync-conflict-20261225-101112-t.html`, page([band("a")]));
    laptop.file("b", `${WORK}/plain.html`, "<p>no page</p>");
    laptop.file("c", `${WORK}/Gone.page.html`, page([band("c")]));
    laptop.nodes.set("c", { id: "node-c", title: "Gone", lifecycle: "archived" });
    await look(shelfOf(laptop));
    expect(edits(laptop)).toEqual([]);
  });

  it("is asked for ever more seldom where the server refuses, and never where nobody may write", async () => {
    laptop.file("a", `${WORK}/Mine.page.html`, page([band("a")]));
    laptop.onCall = (operation) => {
      if (operation === "graph.edit") throw new Error("refused");
    };
    const shelf = shelfOf(laptop);
    // An open shelf looks every half minute.
    for (let i = 0; i < 120; i += 1) {
      await look(shelf);
      await pass(30_000);
    }
    const asked = edits(laptop).length;
    expect(asked).toBeGreaterThan(3);
    expect(asked).toBeLessThan(9);

    const guest = laptop.twin();
    guest.graph = true;
    await look(shelfOf(guest, linked, false));
    expect(edits(guest)).toEqual([]);
  });

  it("is brought onto the map a few at a time", async () => {
    for (let i = 0; i < AT_ONCE + 3; i += 1) {
      laptop.file(`p${i}`, `${WORK}/Page ${i}.page.html`, page([band(`p${i}`)]));
    }
    const shelf = shelfOf(laptop);
    await look(shelf);
    expect(nodes()).toHaveLength(AT_ONCE);
    await look(shelf);
    expect(nodes()).toHaveLength(AT_ONCE + 3);
  });
});

describe("the title of a page's node", () => {
  it("follows a rename", async () => {
    laptop.file("a", `${WORK}/North.page.html`, page([band("a")], "North"));
    const shelf = shelfOf(laptop);
    const [one] = await look(shelf);
    const renaming = shelf.rename(one, "South");
    await pass(3_000);
    await renaming;
    expect(nodes()).toEqual(["South"]);
  });

  it("follows one that was made where there is no graph", async () => {
    laptop.file("a", `${WORK}/South.page.html`, page([band("a")], "South"));
    laptop.nodes.set("a", { id: "node-a", title: "North", lifecycle: "active" });
    await look(shelfOf(laptop));
    expect(edits(laptop)).toEqual([{ kind: "set_title", node_id: "node-a", title: "South" }]);
    expect(nodes()).toEqual(["South"]);
  });

  it("loses the file's suffix where the import had given it the whole name", async () => {
    laptop.file("a", `${WORK}/Old.page.html`, page([band("a")]));
    laptop.nodes.set("a", { id: "node-a", title: "Old.page.html", lifecycle: "active" });
    await look(shelfOf(laptop));
    expect(nodes()).toEqual(["Old"]);
  });
});

it("never puts the words of a page, or its ink, into the graph", async () => {
  const shelf = shelfOf(laptop);
  await shelf.createPage(PLACE, await work(shelf));
  await pass(3_000);
  for (const edit of edits(laptop)) {
    expect(Object.keys(edit).sort()).toEqual(["entry_id", "kind", "said"]);
    expect(edit.said).toEqual({ title: "Untitled 1" });
  }
});

it("reads a page for the river from this device alone (K3-REQ-04)", async () => {
  laptop.file("a", `${WORK}/One.page.html`, page([band("a")], "One"));
  const shelf = shelfOf(laptop);
  const [one] = await look(shelf);
  laptop.calls.length = 0;
  expect(await shelf.pageHere?.(one)).toContain("<title>One</title>");
  expect(laptop.calls).toEqual([]);
  // No copy here: that is the answer, and nothing is fetched for it.
  expect(await shelf.pageHere?.({ ...one, id: "elsewhere" })).toBeNull();
  expect(laptop.calls).toEqual([]);
  // One that waits for its drive is here as it was written.
  laptop.offline = true;
  const waiting = await shelf.createPage(PLACE, await work(shelf));
  expect(await shelf.pageHere?.(waiting)).toContain("<title>Untitled 1</title>");
});
