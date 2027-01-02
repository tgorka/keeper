/** The shelf's data over the fake drive (KB/AD-13; K3-REQ-01, K3-REQ-02, OKR-2). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { withPrivacy } from "@/lib/notes/one/notes-index";
import type { Notebook, Shelf } from "../shelf";
import { FakeDrive, TARGET } from "./fake-drive";
import { ownerOf } from "./journal-store";
import { MemoryDisk, MemoryLocks } from "./memory-store";
import { LINGER_MS } from "./open-page";
import { band, page, pid, stroke, strokeElement } from "./page-fixture";
import type { OpenedPage } from "./page-session";
import { createSender, ROUND_MS } from "./send-waiting";
import { createShelf } from "./shelf-data";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const PLACE = { ...TARGET, drive: "main" };
const BOOKS = "wiki/notebooks";
let drive: FakeDrive;
let disk: MemoryDisk;
let locks: MemoryLocks;
let principal: string | null;
let memory: Map<string, string>;
let pagesMade = 0;

const shelfOf = (over: Partial<Parameters<typeof createShelf>[1]> = {}): Shelf => {
  const client = drive.client;
  const call = client.call.bind(client) as (id: string, input: unknown) => Promise<unknown>;
  const withDomains = {
    ...client,
    call: async (id: string, input: unknown) =>
      id === "app.domains" ? { domains: [TARGET] } : call(id, input),
  } as typeof client;
  return createShelf(withDomains, {
    store: disk,
    locks,
    principal: () => principal,
    reads: drive.reads,
    newText: ({ title }) => {
      pagesMade += 1;
      return page([band(`n${pagesMade}`)], title);
    },
    roots: async () => [{ domain: "alpha", drive: "main", writable: true }],
    memory: {
      getItem: (key) => memory.get(key) ?? null,
      setItem: (key, value) => void memory.set(key, value),
    },
    ...over,
  });
};
/** What sends the work of closed pages, beside the shelf. */
const senderOf = () =>
  createSender(drive.client, {
    store: disk,
    locks,
    principal: () => principal,
    reads: drive.reads,
    follow: () => () => {},
  });
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
const book = async (shelf: Shelf, name: string): Promise<Notebook> => {
  const found = (await shelf.notebooks(PLACE)).find((one) => one.name === name);
  if (found === undefined) throw new Error(`no notebook ${name}`);
  return found;
};
const paths = () => [...drive.files.values()].map((file) => file.path).sort();

beforeEach(async () => {
  vi.useFakeTimers();
  await import("@/components/viewers/live/live-file");
  drive = new FakeDrive();
  disk = new MemoryDisk();
  locks = new MemoryLocks();
  principal = "me";
  memory = new Map();
  for (const folder of ["wiki", BOOKS, `${BOOKS}/Work`, `${BOOKS}/Home`]) drive.folders.add(folder);
});

afterEach(async () => {
  await pass(LINGER_MS + 1_000);
  vi.useRealTimers();
});

describe("what lies on the shelf", () => {
  it("lists notebooks by name and pages latest first, conflict copies as such", async () => {
    const at = (id: string, path: string, revision: number) => {
      const file = drive.file(id, path, page([band(id)]));
      file.revision = revision;
      drive.replicate(id);
    };
    at("a", `${BOOKS}/Work/Old.page.html`, 1);
    at("b", `${BOOKS}/Home/New.page.html`, 9);
    at("c", `${BOOKS}/Work/Old.page.sync-conflict-20261225-101112-t.html`, 5);
    at("d", `${BOOKS}/Work/plain.html`, 7);
    at("e", `${BOOKS}/Loose.page.html`, 3);
    const shelf = shelfOf();
    expect((await shelf.notebooks(PLACE)).map((one) => one.name)).toEqual(["Home", "Work"]);
    const all = await shelf.pages(PLACE, null);
    expect(all.map((one) => [one.id, one.title, one.notebook?.name ?? null])).toEqual([
      ["b", "New", "Home"],
      ["c", "Old", "Work"],
      ["e", "Loose", null],
      ["a", "Old", "Work"],
    ]);
    expect(all.map((one) => one.conflictCopy)).toEqual([false, true, false, false]);
    const work = await shelf.pages(PLACE, await book(shelf, "Work"));
    expect(work.map((one) => one.id)).toEqual(["c", "a"]);
  });

  it("puts a page first that was just written on, though its file is not saved yet", async () => {
    drive.file("a", `${BOOKS}/Work/One.page.html`, page([band("x")]));
    drive.file("b", `${BOOKS}/Work/Two.page.html`, page([band("y")])).revision = 5;
    drive.replicate("b");
    const shelf = shelfOf();
    const [, one] = await shelf.pages(PLACE, null);
    expect(one.id).toBe("a");
    const session = await shelf.open(one);
    await pass(100);
    session.model.apply({ kind: "add", elements: [strokeElement("mine", "x")] });
    // Somebody else stays on it: the live text is saved to the file later.
    const ada = { actor_id: "a", client_id: "c", display_name: "Ada", anchor: null, head: null };
    await pass(1_000);
    drive.follow("a", { peers: [ada] });
    // The live text cannot be saved just now.
    drive.onCall = (operation) => {
      if (operation !== "files.live_checkpoint") return;
      throw { code: "UNAVAILABLE", reason: "offline", message: "", retryable: true };
    };
    void session.close();
    await pass(LINGER_MS + 200);
    expect(drive.files.get("a")?.text).not.toContain(stroke("mine"));
    expect((await shelf.pages(PLACE, null)).map(({ id }) => id)).toEqual(["a", "b"]);
  });

  it("names the drives that may be written, and none where none is held", async () => {
    const roots = async () => [
      { domain: "alpha", drive: "main", writable: true },
      { domain: "alpha", drive: "archive", writable: false },
      { domain: "alpha", drive: "logs", writable: true },
      { domain: "unknown", drive: "main", writable: true },
    ];
    expect(await shelfOf({ roots }).drives()).toEqual([PLACE]);
    expect(await shelfOf({ roots: async () => [] }).drives()).toEqual([]);
    drive.held = false;
    await expect(shelfOf().notebooks(PLACE)).rejects.toMatchObject({ reason: "no_drive" });
  });

  it("finds ordinary notes without a map, by walking the wiki", async () => {
    drive.folders.add("wiki/deep");
    drive.file("n1", "wiki/One.md", "# One");
    drive.file("n2", "wiki/deep/Two.md", "# Two");
    drive.file("n3", "wiki/deep/picture.png", "");
    const shelf = shelfOf();
    const found = await shelf.notes(PLACE);
    expect(found.map((one) => one.title).sort()).toEqual(["One", "Two"]);
    expect(await shelf.noteText(found[0])).toMatch(/^# /);
  });

  it("marks what the notes index knows to be private, and waits for a vault that is still read", async () => {
    drive.folders.add("wiki/deep");
    drive.file("n1", "wiki/One.md", "# One");
    drive.file("n2", "wiki/deep/Two.md", "#private");
    drive.file("n3", "README.md", "");
    drive.graph = true;
    drive.tags.set("n1", ["walk"]);
    const vault = { id: "v", profileId: "p", subfolder: "Wiki" };
    let indexed = false;
    const index = {
      vaults: async () => [{ vault, place: PLACE, indexed }],
      privatePaths: async () => new Set(["deep/Two.md"]),
    };
    const shelf = shelfOf({
      markPrivate: (notes, place) => withPrivacy(notes, place, index),
    });
    const tags = async () =>
      Object.fromEntries((await shelf.notes(PLACE)).map((one) => [one.title, one.tags]));
    expect(await tags()).toEqual({ README: undefined });
    indexed = true;
    expect(await tags()).toEqual({ README: undefined, One: ["walk"], Two: ["private"] });
    // Rather no notes than one too many.
    index.privatePaths = () => Promise.reject(new Error("the index is broken"));
    await expect(shelf.notes(PLACE)).rejects.toThrow();
  });

  it("sends the cached `known` mark on graph.notes refreshes and isolates caches per principal", async () => {
    drive.graph = true;
    const seenKnown: (string | undefined)[] = [];
    let version = "mark-1";
    let items = [{ entry: "n1", path: "wiki/One.md", changed_ms: 10, here: true, node: null }];
    const client = {
      ...drive.client,
      call: async (operation: string, input: unknown) => {
        if (operation === "app.domains") return { domains: [TARGET] };
        if (operation === "graph.notes") {
          const bag = input as { known?: string };
          seenKnown.push(bag.known);
          if (bag.known === version) {
            return {
              ok: true,
              mark: version,
              unchanged: true,
              placed: true,
              notes: [],
              next: null,
            };
          }
          return {
            ok: true,
            mark: version,
            unchanged: false,
            placed: true,
            notes: items,
            next: null,
          };
        }
        return drive.client.call(operation as never, input as never);
      },
    } as typeof drive.client;
    const shelf = createShelf(client, {
      store: disk,
      locks,
      principal: () => principal,
      reads: drive.reads,
      roots: async () => [{ domain: "alpha", drive: "main", writable: true }],
    });

    // First call sends no `known` mark and caches mark-1.
    expect((await shelf.notes(PLACE)).map((one) => one.title)).toEqual(["One"]);
    // Second call sends `known: "mark-1"` and gets `unchanged: true`, returning cached notes.
    expect((await shelf.notes(PLACE)).map((one) => one.title)).toEqual(["One"]);
    expect(seenKnown).toEqual([undefined, "mark-1"]);

    // When the map advances to mark-2, `unchanged: false` replaces the cache.
    version = "mark-2";
    items = [
      ...items,
      { entry: "n2", path: "wiki/Two.md", changed_ms: 20, here: true, node: null },
    ];
    expect((await shelf.notes(PLACE)).map((one) => one.title)).toEqual(["Two", "One"]);
    expect((await shelf.notes(PLACE)).map((one) => one.title)).toEqual(["Two", "One"]);
    expect(seenKnown).toEqual([undefined, "mark-1", "mark-1", "mark-2"]);

    // Another principal does not reuse the first principal's cached mark or notes.
    principal = "other";
    expect((await shelf.notes(PLACE)).map((one) => one.title)).toEqual(["Two", "One"]);
    expect(seenKnown[seenKnown.length - 1]).toBeUndefined();
  });
});

describe("a new page", () => {
  it("is there at once, before the network answers, and then on the drive", async () => {
    const shelf = shelfOf();
    drive.offline = true;
    const made = await shelf.createPage(PLACE, await book(shelf, "Work"));
    expect(made).toMatchObject({ title: "Untitled 1", notebook: { name: "Work" } });
    const session = await shelf.open(made);
    session.model.apply({
      kind: "add",
      elements: [strokeElement("first", `n${pagesMade}`)],
    });
    await session.flush();
    expect(drive.files.size).toBe(0);
    expect((await shelf.pages(PLACE, null)).map((one) => one.title)).toEqual(["Untitled 1"]);
    expect(disk.elements).toEqual([pid("first")]);

    drive.back();
    await pass(60_000);
    expect(paths()).toEqual([`${BOOKS}/Work/Untitled 1.page.html`]);
    const kept = drive.live.values().next().value?.text ?? [...drive.files.values()][0].text;
    expect(kept).toContain(stroke("first"));
    expect(session.state).toMatchObject({ save: "saved", notice: null });
    void session.close();
    await pass(LINGER_MS + 100);
    expect([...drive.files.values()][0].text).toContain(stroke("first"));
    expect(disk.work).toBe(0);
  });

  it("is live as soon as its file is there, and sends what was written meanwhile", async () => {
    const shelf = shelfOf();
    const made = await shelf.createPage(PLACE, await book(shelf, "Work"));
    const session = await shelf.open(made);
    session.model.apply({ kind: "add", elements: [strokeElement("early", `n${pagesMade}`)] });
    await pass(1_000);
    expect(session.state).toMatchObject({ live: true, save: "saved" });
    expect([...drive.live.values()][0].text).toContain(stroke("early"));
    void session.close();
  });

  it("takes the lowest free number, counting pages that wait on this device", async () => {
    const shelf = shelfOf();
    drive.file("a", `${BOOKS}/Work/untitled 1.page.html`, page([band("x")]));
    drive.file("c", `${BOOKS}/Work/Untitled 3.page.html`, page([band("y")]));
    const work = await book(shelf, "Work");
    expect((await shelf.createPage(PLACE, work)).title).toBe("Untitled 2");
    expect((await shelf.createPage(PLACE, work)).title).toBe("Untitled 4");
  });

  it("goes to the notebook used last, and makes the first one with the first page", async () => {
    const shelf = shelfOf();
    await shelf.createPage(PLACE, await book(shelf, "Home"));
    expect((await shelf.createPage(PLACE, null)).notebook?.name).toBe("Home");
    // Its file is made a moment later, and would be made in the emptied drive.
    await pass(3_000);

    drive.folders.clear();
    drive.folders.add("");
    drive.files.clear();
    await pass(3_000);
    const first = await shelf.createPage(PLACE, null);
    expect(first.notebook?.name).toBe("My notebook");
    await pass(3_000);
    expect(paths()).toEqual([`${BOOKS}/My notebook/Untitled 1.page.html`]);
  });

  it("keeps to the ruling chosen last in its notebook, dots at first", async () => {
    const asked: string[] = [];
    const shelf = shelfOf({
      newText: ({ title, template }) => {
        asked.push(template);
        return page([band("q")], title);
      },
    });
    const work = await book(shelf, "Work");
    await shelf.createPage(PLACE, work);
    await shelf.createPage(PLACE, work, "grid");
    await shelf.createPage(PLACE, work);
    await shelf.createPage(PLACE, await book(shelf, "Home"));
    expect(asked).toEqual(["dots", "grid", "grid", "dots"]);
  });

  it("never writes over a page that took its name meanwhile", async () => {
    const shelf = shelfOf();
    const theirs = page([band("theirs", stroke("t"))]);
    const made = shelf.createPage(PLACE, await book(shelf, "Work"));
    drive.file("t1", `${BOOKS}/Work/Untitled 1.page.html`, theirs);
    await made;
    await pass(5_000);
    expect(drive.files.get("t1")?.text).toBe(theirs);
    expect(paths()).toHaveLength(2);
  });

  it("left by an earlier start is sent", async () => {
    const text = page([band("old", stroke("kept"))], "Untitled 7");
    const path = `${BOOKS}/Work/Untitled 7.page.html`;
    drive.offline = true;
    const earlier = shelfOf({ newText: () => text });
    await earlier.createPage(PLACE, await book(earlier, "Work"), undefined, "Untitled 7");
    // Killed before anything was sent: the page is on this device alone.
    drive.calls.length = 0;
    await pass(100);
    expect(drive.files.size).toBe(0);
    drive.back();
    const sender = senderOf();
    await pass(40_000);
    expect(paths()).toEqual([path]);
    expect([...drive.files.values()][0].text).toBe(text);
    expect(disk.work).toBe(0);
    sender.stop();
  });
});

describe("the shelf's acts", () => {
  it("makes a notebook, refuses a blank and a taken name", async () => {
    const shelf = shelfOf();
    expect(await shelf.createNotebook(PLACE, " Trips/2026 ")).toMatchObject({ name: "Trips-2026" });
    expect(drive.folders.has(`${BOOKS}/Trips-2026`)).toBe(true);
    await expect(shelf.createNotebook(PLACE, "  ")).rejects.toMatchObject({
      reason: "name_invalid",
      message: "Enter a name.",
    });
    await expect(shelf.createNotebook(PLACE, "WORK")).rejects.toMatchObject({
      reason: "name_taken",
      message: "This name is already in use.",
    });
    drive.offline = true;
    await expect(shelf.createNotebook(PLACE, "Later")).rejects.toMatchObject({ reason: "offline" });
  });

  it("removes a page, with what waited of it here", async () => {
    const shelf = shelfOf();
    drive.file("a", `${BOOKS}/Work/One.page.html`, page([band("x")]));
    const [one] = await shelf.pages(PLACE, null);
    await shelf.remove(one);
    expect(drive.files.size).toBe(0);
    await pass(60_000);
    expect(drive.files.size).toBe(0);
    expect(disk.work).toBe(0);
  });

  it("gives a page's picture as this device has it, and never fetches one", async () => {
    const shelf = shelfOf();
    drive.file("a", `${BOOKS}/Work/One.page.html`, page([band("x")]));
    drive.folders.add(`${BOOKS}/Work/assets`);
    const here = drive.file("pic", `${BOOKS}/Work/assets/abc.webp`, "bytes");
    const [one] = await shelf.pages(PLACE, null);
    const blob = await shelf.pageImage?.(one, "assets/abc.webp");
    expect(blob?.type).toBe("image/webp");
    expect(blob?.size).toBe(5);
    drive.forget(here.id);
    const asked = drive.count("files.get");
    expect(await shelf.pageImage?.(one, "assets/abc.webp")).toBeNull();
    expect(await shelf.pageImage?.(one, "../secret.webp")).toBeNull();
    expect(drive.count("files.get")).toBe(asked);
  });

  it("goes on from a full page under the name it is given, numbered where that is taken", async () => {
    const shelf = shelfOf();
    const work = await book(shelf, "Work");
    expect((await shelf.createPage(PLACE, work, "ruled", "One · 2")).title).toBe("One · 2");
    expect((await shelf.createPage(PLACE, work, "ruled", "One · 2")).title).toBe("One · 2 2");
  });

  it("copies to another drive of the domain where the page's own may not be written, with its pictures", async () => {
    const roots = async () => [
      { domain: "alpha", drive: "main", writable: false },
      { domain: "alpha", drive: "other", writable: true },
      { domain: "beta", drive: "main", writable: true },
    ];
    // The fake has one tree for all drives, so the copy goes to another notebook of it.
    memory.set(`keeperbook.notebook.${TARGET.server}|alpha|other`, `${BOOKS}/Home`);
    const shelf = shelfOf({ roots });
    drive.folders.add(`${BOOKS}/Work/assets`);
    drive.file("pic", `${BOOKS}/Work/assets/abc.webp`, "bytes");
    const image = `<img id="${pid("pic")}" class="i" data-r="1" style="left:0px;top:0px;width:10px;height:10px" src="assets/abc.webp" alt="">`;
    drive.file("a", `${BOOKS}/Work/One.page.html`, page([band("x", image)]));
    const [one] = await shelf.pages(PLACE, null);
    const session = await shelf.open(one);
    const copy = await shelf.saveCopy(session, PLACE, "One");
    expect(copy).toMatchObject({ domain: "alpha", drive: "other" });
    await pass(3_000);
    const puts = drive.calls.filter(({ operation }) => operation === "files.put");
    expect(puts.map(({ input }) => [input.drive, input.path])).toContainEqual([
      "other",
      `${BOOKS}/Home/assets/abc.webp`,
    ]);
    void session.close();
  });

  it("saves a copy beside the page, as a page of its own, with what was not sent", async () => {
    const shelf = shelfOf();
    drive.knowsLive = false;
    drive.file("a", `${BOOKS}/Work/One.page.html`, page([band("x", stroke("s1"))]));
    const [one] = await shelf.pages(PLACE, null);
    const session = await shelf.open(one);
    const elements = [strokeElement("mine", "x")];
    session.model.apply({ kind: "add", elements });
    const copy = await shelf.saveCopy(session, PLACE, "One");
    expect(copy?.title).toBe("One 2");
    await pass(3_000);
    const text = [...drive.files.values()].find((file) =>
      file.path.endsWith("One 2.page.html"),
    )?.text;
    expect(text).toContain(stroke("mine"));
    expect(text).toContain("<title>One 2</title>");
    expect(text).not.toContain(`<section id="${pid("x")}">`);
    void session.close();
    await pass(1_000);
    const none = shelfOf({ roots: async () => [] });
    expect(await none.saveCopy(session, PLACE, "One")).toBeNull();
  });

  it("sends a picture its page left behind, and calls the page unsaved until then", async () => {
    drive.file("a", `${BOOKS}/Work/One.page.html`, page([band("x")]));
    const shelf = shelfOf();
    const [one] = await shelf.pages(PLACE, null);
    const session = (await shelf.open(one)) as OpenedPage;
    await pass(0);
    drive.onCall = (operation) => {
      if (operation === "files.put") throw { code: "UNAVAILABLE", reason: "offline", message: "" };
    };
    const blob = new Blob(["pixels"], { type: "image/png" });
    const owner = ownerOf("me", TARGET.server, TARGET.domain, "a");
    await disk.write({ pictures: [{ owner, src: "assets/p.png", blob }] });
    void session.close();
    await pass(1_000);
    expect(disk.kept).toEqual([]);
    expect((await shelf.pages(PLACE, null))[0].state).toBe("unsaved");
    let told = 0;
    const stop = shelf.subscribe(() => {
      told += 1;
    });
    const sender = senderOf();
    await pass(1_000);
    drive.onCall = null;
    told = 0;
    await pass(ROUND_MS * 3);
    expect(paths()).toContain(`${BOOKS}/Work/assets/p.png`);
    expect(disk.picturesKept.size).toBe(0);
    expect(told).toBeGreaterThan(1);
    expect((await shelf.pages(PLACE, null))[0].state).toBe("saved");
    sender.stop();
    stop();
  });
});
