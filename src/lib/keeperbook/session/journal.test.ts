/** The journal alone: what is kept, what counts as kept, and the one door out (INV-1, UX §7). */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PageAct } from "../acts";
import { Journal, type JournalStart, orphansOf } from "./journal";
import { ownerOf } from "./journal-store";
import { MemoryDisk, MemoryLocks } from "./memory-store";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const START: JournalStart = {
  principal: "me",
  server: "s",
  domain: "d",
  entryId: "p",
  writer: "w1",
  title: "One",
  place: { drive: "main", path: "One.page.html" },
  unborn: false,
  gone: false,
  mark: null,
};
const OWNER = ownerOf("me", "s", "d", "p");
const act = (id: string): PageAct => ({
  elements: [{ id, before: null, after: { band: "b", line: `<${id}>` } }],
});
const on = (text: string) => ({ text, revision: "1", ahead: false, erased: {} });
let disk: MemoryDisk;
let locks: MemoryLocks;
const open = (more: Partial<JournalStart> = {}) =>
  new Journal(disk, { ...START, ...more }, () => {});
const found = () => orphansOf(disk, locks, OWNER, "me");

beforeEach(() => {
  disk = new MemoryDisk();
  locks = new MemoryLocks();
});

describe("what is kept", () => {
  it("says kept only once the newest act's own write has completed (finding 2)", async () => {
    vi.useFakeTimers();
    disk.slowMs = 20;
    const journal = open();
    expect(journal.kept).toBe(true);
    journal.act(act("a"), on("text"));
    expect(journal.kept).toBe(false);
    await vi.advanceTimersByTimeAsync(10);
    journal.act(act("b"), on("text a"));
    await vi.advanceTimersByTimeAsync(12);
    // The first is there, the newest is not.
    expect(disk.acts.size).toBe(1);
    expect(journal.kept).toBe(false);
    await vi.advanceTimersByTimeAsync(20);
    expect(journal.kept).toBe(true);
    vi.useRealTimers();
  });

  it("a failed write is told, and the next one writes all that is missing", async () => {
    const journal = open();
    disk.broken = true;
    journal.act(act("a"), on("text"));
    await journal.settled();
    expect(journal).toMatchObject({ kept: false, failed: true });
    disk.broken = false;
    journal.act(act("b"), on("text a"));
    await journal.settled();
    expect(journal).toMatchObject({ kept: true, failed: false });
    expect(disk.elements).toEqual(["a", "b"]);
    expect(disk.texts.size).toBe(1);
  });

  it("two windows never write over each other's work (finding 1)", async () => {
    const [one, two] = [open(), open({ writer: "w2" })];
    one.act(act("a"), on("text"));
    two.act(act("b"), on("text"));
    await Promise.all([one.settled(), two.settled()]);
    expect(
      (await found()).flatMap(({ acts }) => acts.map(({ act }) => act.elements[0].id)),
    ).toEqual(["a", "b"]);
  });
});

describe("the one door out", () => {
  it("shortens a journal up to what arrived, and no further", async () => {
    const journal = open();
    for (const id of ["a", "b", "c"]) journal.act(act(id), on("text"));
    void journal.hand(2);
    journal.handed(2, { contentId: "sha256:x", how: "waiting" });
    journal.confirmed(2);
    await journal.settled();
    expect(journal.unsent.map(({ g }) => g)).toEqual([3]);
    expect(journal.head.handed).toEqual([]);
    expect(disk.elements).toEqual(["c"]);
    journal.confirmed(1);
    expect(journal.unsent).toHaveLength(1);
    // The page as it was then would bring back what was erased since: the next act brings its own.
    journal.act(act("d"), on("text c"));
    await journal.settled();
    expect([...disk.texts.values()].map(({ text }) => text)).toEqual(["text c"]);
    journal.confirmed(4);
    await journal.settled();
    expect([disk.headsKept.size, disk.texts.size, disk.acts.size]).toEqual([0, 0, 0]);
  });

  it("nothing but `confirmed` and `forget` takes an act away", async () => {
    const journal = open();
    journal.act(act("a"), on("text"));
    await journal.hand(1);
    for (const how of ["waiting", "sending"] as const) {
      journal.handed(1, { contentId: "sha256:x", how });
      await journal.settled();
      expect(disk.elements).toEqual(["a"]);
    }
    journal.handed(1, null);
    journal.update({ gone: true, title: "Two" });
    await journal.keepText(on("text a"));
    expect(disk.elements).toEqual(["a"]);
    expect([...disk.headsKept.values()][0]).toMatchObject({ gone: true, title: "Two" });
  });

  it("folds letters typed on into one act, but never into one that may be somewhere already", async () => {
    const line = (words: string) => ({ band: "b", line: `<div id="t">${words}</div>` });
    const typed = (before: string, after: string): PageAct => ({
      elements: [{ id: "t", before: line(before), after: line(after) }],
    });
    const journal = open();
    journal.act(typed("", "a"), on(""));
    journal.act(typed("a", "ab"), on("a"));
    await journal.settled();
    expect(journal.unsent).toHaveLength(1);
    expect(disk.acts.size).toBe(1);
    expect(journal.unsent[0].act).toEqual(typed("", "ab"));
    // The kept page holds it now.
    await journal.keepText(on("ab"));
    journal.act(typed("ab", "abc"), on("ab"));
    expect(journal.unsent).toHaveLength(2);
    await journal.hand(journal.latest);
    journal.act(typed("abc", "abcd"), on("abc"));
    expect(journal.unsent).toHaveLength(3);
  });

  it("a refusal says nothing of an earlier try whose answer was lost", async () => {
    const journal = open();
    journal.act(act("a"), on("text"));
    await journal.hand(1);
    expect(journal.mayBeThere(1)).toBe(true);
    // No answer. The next try is refused: perhaps because the first one landed.
    await journal.hand(1);
    journal.handed(1, null);
    expect(journal.mayBeThere(1)).toBe(true);
    await journal.hand(1);
    journal.handed(1, { contentId: "sha256:x", how: "waiting" });
    expect(journal.head.handed).toHaveLength(2);
    journal.confirmed(1);
    expect(journal.head.handed).toEqual([]);
    journal.act(act("b"), on("text a"));
    await journal.hand(2);
    journal.handed(2, null);
    expect(journal.mayBeThere(2)).toBe(false);
  });

  it("knows before the bytes go that they may arrive", async () => {
    const journal = open();
    journal.act(act("a"), on("text"));
    await journal.hand(1);
    expect([...disk.headsKept.values()][0].handed).toEqual([
      { g: 1, since: 0, contentId: null, digest: null, how: "sending" },
    ]);
  });
});

describe("moving and taking over", () => {
  it("a new entry has the journal and the pictures before the old one loses them (finding 17)", async () => {
    const journal = open({ entryId: "new-1", unborn: true });
    journal.act(act("a"), on("text"));
    const from = journal.head.owner;
    await disk.write({
      pictures: [{ owner: from, src: "assets/a.png", blob: new Blob(["x"]) }],
    });
    disk.broken = true;
    expect(await journal.moveTo("p", on("text a"))).toBe(false);
    expect([...disk.headsKept.values()].map(({ entryId }) => entryId)).toEqual(["new-1"]);
    expect(disk.elements).toEqual(["a"]);
    expect((await disk.pictures(from)).length).toBe(1);
    disk.broken = false;
    await journal.again(on("text a"));
    // The step that failed is done as a whole: two journals of one page would make it twice.
    expect([...disk.headsKept.values()].map(({ entryId }) => entryId)).toEqual(["p"]);
    expect(disk.elements).toEqual(["a"]);
    expect((await disk.pictures(OWNER)).length).toBe(1);
  });

  it("takes over a window that is no more, never one that lives", async () => {
    const release = await locks.hold("w1");
    const old = open();
    old.act(act("a"), on("text"));
    await old.settled();
    expect(await found()).toEqual([]);
    release();
    const orphans = await found();
    const mine = open({ writer: "w2" });
    mine.act(act("b"), on("text"));
    await mine.adopt(orphans, on("text a b"));
    expect(mine.unsent.map(({ g }) => g)).toEqual([1, 2]);
    expect([...disk.headsKept.values()].map(({ writer }) => writer)).toEqual(["w2"]);
    expect(disk.elements.sort()).toEqual(["a", "b"]);
  });

  it("what one window gave away confirms nothing of another's, taken over by the same", async () => {
    for (const [writer, id] of [
      ["w1", "a"],
      ["w2", "b"],
    ]) {
      const old = open({ writer });
      old.act(act(id), on("text"));
      await old.hand(1);
      old.handed(1, { contentId: `sha256:${id}`, how: "waiting" });
      await old.settled();
    }
    const mine = open({ writer: "w3" });
    await mine.adopt(await found(), on("text a b"));
    const second = mine.head.handed.find(({ contentId }) => contentId === "sha256:b");
    expect(second).toMatchObject({ g: 2, since: 1 });
    mine.confirmed(2, 1);
    await mine.settled();
    expect(disk.elements).toEqual(["a"]);
    expect(mine.head.handed).toHaveLength(1);
  });

  it("a takeover that cannot be written leaves the old journal where it is", async () => {
    const old = open();
    old.act(act("a"), on("text"));
    await old.settled();
    const orphans = await found();
    disk.broken = true;
    const mine = open({ writer: "w2" });
    await mine.adopt(orphans, on("text a"));
    expect(mine.kept).toBe(false);
    expect([...disk.headsKept.values()].map(({ writer }) => writer)).toEqual(["w1"]);
    disk.broken = false;
    mine.act(act("b"), on("text a"));
    await mine.settled();
    expect(mine.kept).toBe(true);
    expect([...disk.headsKept.values()].map(({ writer }) => writer)).toEqual(["w2"]);
    expect(disk.elements).toEqual(["a", "b"]);
  });

  it("another account finds nothing, the same one finds all (finding 19)", async () => {
    const journal = open();
    journal.act(act("a"), on("text"));
    await journal.settled();
    expect(await orphansOf(disk, locks, ownerOf("you", "s", "d", "p"), "you")).toEqual([]);
    expect(await disk.heads("you")).toEqual([]);
    expect(await found()).toHaveLength(1);
  });

  it("a kill loses only what was never said to be kept", async () => {
    vi.useFakeTimers();
    disk.slowMs = 10;
    const journal = open();
    journal.act(act("a"), on("text"));
    await vi.advanceTimersByTimeAsync(12);
    expect(journal.kept).toBe(true);
    journal.act(act("b"), on("text a"));
    expect(journal.kept).toBe(false);
    disk.kill();
    await vi.advanceTimersByTimeAsync(50);
    expect(disk.elements).toEqual(["a"]);
    vi.useRealTimers();
  });
});
