/**
 * Several drives as one map ({@link Atlas}) over the fixture's three: `tgdrive`, whose graph root
 * holds its folders itself, and `neuradrive` and `makidrive`, wrapped in a folder of their name.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import type {
  Cypher,
  DomainVm,
  GraphCypherOutput,
  GraphCypherProblemVm,
  GraphFindInput,
  GraphRiverInput,
  GraphRiverNodeVm,
} from "@/lib/core/gen/operations";
import {
  ALPHA_DOMAIN,
  BETA_DOMAIN,
  bumpRiverRevision,
  findNodes,
  growRiver,
  HOME_DOMAIN,
  HOME_IDS,
  MODULE_IDS,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  resetRiverFixture,
  riverFrame,
  riverNode,
  shapeRiver,
  TEAM_DOMAIN,
  TEAM_IDS,
  TOPIC_DRIVES,
  topicRiver,
} from "../../../dev/river-fixture";
import {
  ALL_DRIVES,
  type AskedWhere,
  Atlas,
  type AtlasAnswer,
  type AtlasAsk,
  type AtlasQuestion,
  driveKey,
  isDriveFolder,
  sameFolder,
  weave,
  withoutDriveFolder,
} from "./atlas";

interface Asked {
  operation: string;
  input: GraphRiverInput & GraphFindInput;
}

function open(
  drives: readonly DomainVm[] = RIVER_DRIVES,
  broken: string[] | readonly string[] = [],
  reason = "graph_unavailable",
) {
  const asked: Asked[] = [];
  const call = async (operation: string, input: unknown) => {
    asked.push({ operation, input: input as Asked["input"] });
    const { domain } = (input as GraphRiverInput).target;
    if (broken.includes(domain)) {
      throw { code: "UNAVAILABLE", reason, message: "no", retryable: true };
    }
    return operation === "graph.river"
      ? riverFrame(input as GraphRiverInput)
      : findNodes(input as GraphFindInput);
  };
  const client = { call } as unknown as Pick<CoreClient, "call">;
  return { atlas: new Atlas(client, drives), asked };
}

const ASK: AtlasAsk = {
  focus: null,
  page: 0,
  pageSize: 4,
  minPriority: "normal",
  selected: null,
  hidden: [],
};
const titles = (nodes: readonly GraphRiverNodeVm[]) => nodes.map((node) => node.title);
const domains = (atlas: Atlas, id: string) => atlas.drivesOf(id).map((drive) => drive.domain);

/** Every stone under `focus`, page by page. */
async function children(atlas: Atlas, ask: Partial<AtlasAsk> = {}) {
  const out: GraphRiverNodeVm[] = [];
  for (let page = 0; page < 10; page += 1) {
    const frame = await atlas.river({ ...ASK, ...ask, page });
    const drawn = frame.stones.filter((stone) => stone.role === "child");
    if (drawn.length === 0) break;
    out.push(...drawn.map((stone) => stone.node));
  }
  return out;
}

/** Every hit of a question, page by page. */
async function everyHit(atlas: Atlas, question: AtlasQuestion) {
  const ids: string[] = [];
  const named: string[] = [];
  let count = 0;
  let after: string | null = null;
  do {
    const page: AtlasAnswer = await atlas.search({ ...question, after });
    ids.push(...page.hits.map((hit) => hit.node.id));
    named.push(...titles(page.hits.map((hit) => hit.node)));
    count = page.count;
    after = page.next;
  } while (after !== null && ids.length < 5_000);
  return { ids, titles: named, count };
}

beforeEach(() => resetRiverFixture());
afterEach(() => vi.restoreAllMocks());

describe("a drive's own folder", () => {
  const node = (title: string, kind = "Collection") => ({ title, kind }) as GraphRiverNodeVm;

  it("is the one named as the drive, a remark in brackets aside", () => {
    expect(isDriveFolder(node("tgdrive"), node("tgdrive"))).toBe(true);
    expect(isDriveFolder(node("makidrive"), node("Makidrive (dysk)"))).toBe(true);
    expect(isDriveFolder(node("makidrive"), node("settings"))).toBe(false);
    expect(isDriveFolder(node("makidrive"), node("makidrive-old"))).toBe(false);
    expect(isDriveFolder(node("makidrive"), node("makidrive", "Concept"))).toBe(false);
  });

  it("is left out of a path", () => {
    const path = [node("makidrive"), node("makidrive (dysk)"), node("settings")];
    expect(titles(withoutDriveFolder(path))).toEqual(["makidrive", "settings"]);
    expect(titles(withoutDriveFolder(path.slice(2)))).toEqual(["settings"]);
  });
});

describe("weave", () => {
  it("keeps both orders, what only one list has standing before the next they share", () => {
    expect(weave(["inbox", "notes", "agents", "temp"], ["inbox", "wiki", "agents"])).toEqual([
      "inbox",
      "notes",
      "wiki",
      "agents",
      "temp",
    ]);
    expect(weave(["a"], ["b", "c"])).toEqual(["a", "b", "c"]);
    expect(weave(["a", "b"], ["b", "a"])).toEqual(["a", "b"]);
  });
});

describe("the root of several drives", () => {
  it("holds what is at the top of every drive, no folder of a drive's own name, one stone a name", async () => {
    const { atlas } = open();
    const frame = await atlas.river(ASK);
    expect(titles(frame.path)).toEqual([ALL_DRIVES]);
    expect(frame.parent).toBeNull();
    expect(atlas.isRoot(frame.focus)).toBe(true);
    expect(domains(atlas, frame.focus)).toEqual(["tgdrive", "neuradrive", "makidrive"]);

    const all = await children(atlas);
    expect(titles(all)).toEqual([
      // By priority, lower first, in either drive.
      "Notes",
      "Session records",
      "Inbox",
      "Agents",
      // Then those without one, by title.
      "Company wiki",
      "Consumed media",
      "Own media",
      "Professional output",
      "Tasks",
      "settings",
    ]);
    const at = Object.fromEntries(all.map((node) => [node.title, domains(atlas, node.id)]));
    expect(at.Notes).toEqual(["tgdrive"]);
    expect(at["Session records"]).toEqual(["tgdrive", "neuradrive"]);
    expect(at.Agents).toEqual(["tgdrive", "neuradrive"]);
    expect(at.settings).toEqual(["neuradrive", "makidrive"]);
    const bank = frame.banks[0];
    // Fourteen: the four low ones are counted, not drawn.
    expect([bank.total, bank.below_priority]).toEqual([14, 4]);
    const root = frame.stones.find((stone) => stone.role === "current");
    expect([root?.collections, root?.entries]).toEqual([14, 4]);
  });

  it("lists its folders once and every drive's files", async () => {
    const { atlas } = open();
    const { focus } = await atlas.river(ASK);
    const page = await atlas.search({ collection: focus, direct: true, sort: "order", limit: 100 });
    expect(page.next).toBeNull();
    expect(page.count).toBe(18);
    expect(page.hits).toHaveLength(18);
    expect(new Set(page.hits.map((hit) => hit.node.id)).size).toBe(18);
    expect(titles(page.hits.slice(14).map((hit) => hit.node))).toEqual([
      "README",
      "Todo",
      "Keys",
      "Working in neuradrive",
    ]);
    expect(domains(atlas, page.hits[17].node.id)).toEqual(["neuradrive"]);
  });

  it("leaves out a drive whose graph is not here, and says which", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const { atlas, asked } = open(RIVER_DRIVES, ["neuradrive"]);
    const frame = await atlas.river(ASK);
    expect(atlas.missing.map((drive) => drive.domain)).toEqual(["neuradrive"]);
    expect(domains(atlas, frame.focus)).toEqual(["tgdrive", "makidrive"]);
    const before = asked.length;
    await atlas.river(ASK);
    // Not asked again on every step, but once more after a Retry.
    expect(asked.slice(before).some(({ input }) => input.target.domain === "neuradrive")).toBe(
      false,
    );
    atlas.forget();
    await atlas.river(ASK);
    expect(asked[asked.length - 1]).toBeDefined();
    expect(asked.filter(({ input }) => input.target.domain === "neuradrive")).toHaveLength(2);
  });

  it("names a drive that is here and could not be read, and draws the rest", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const { atlas } = open(RIVER_DRIVES, ["neuradrive"], "storage_unavailable");
    const frame = await atlas.river(ASK);
    expect(frame.failed).toEqual(["neuradrive"]);
    expect(domains(atlas, frame.focus)).toEqual(["tgdrive", "makidrive"]);
    // One whose graph is not on this device is missing, which is no failure.
    const away = await open(RIVER_DRIVES, ["neuradrive"]).atlas.river(ASK);
    expect(away.failed).toEqual([]);
  });

  it("fails when no drive answers", async () => {
    const { atlas } = open(
      RIVER_DRIVES,
      RIVER_DRIVES.map((drive) => drive.domain),
    );
    await expect(atlas.river(ASK)).rejects.toMatchObject({ reason: "graph_unavailable" });
  });
});

describe("a folder of one name in several drives", () => {
  it("is one stone with everything of both, and its folders of one name are one again", async () => {
    const { atlas } = open();
    const root = await children(atlas);
    const agents = root.find((node) => node.title === "Agents")?.id ?? "";
    const frame = await atlas.river({ ...ASK, focus: agents });
    expect(titles(frame.path)).toEqual([ALL_DRIVES, "Agents"]);
    expect(frame.parent).toBe(frame.path[0].id);
    const drawn = frame.stones.filter((stone) => stone.role === "child");
    expect(titles(drawn.map((stone) => stone.node))).toEqual(["Nixi", "Templates", "Workflows"]);
    expect(domains(atlas, drawn[0].node.id)).toEqual(["tgdrive"]);
    expect(domains(atlas, drawn[2].node.id)).toEqual(["tgdrive", "neuradrive"]);
    const contains = frame.edges.map((edge) => [edge.from_stone, edge.to_stone]);
    expect(contains).toContainEqual([frame.focus, drawn[2].node.id]);
    expect(contains).toContainEqual([frame.parent, frame.focus]);
  });

  it("is reached whole from either drive's own node", async () => {
    const { atlas } = open();
    const frame = await atlas.river({ ...ASK, focus: atlas.idOf(TEAM_DOMAIN, TEAM_IDS.sessions) });
    expect(domains(atlas, frame.focus)).toEqual(["tgdrive", "neuradrive"]);
    const page = await atlas.search({
      collection: frame.focus,
      direct: true,
      sort: "order",
      limit: 100,
    });
    expect(titles(page.hits.map((hit) => hit.node)).sort()).toEqual([
      "Dawn survey",
      "Harbor review",
      "Standup",
    ]);
  });

  it("merges a sort the drives can be compared by", async () => {
    const { atlas } = open();
    const { focus } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, RIVER_IDS.sessions),
    });
    const page = await atlas.search({ collection: focus, direct: true, sort: "date", limit: 100 });
    expect(titles(page.hits.map((hit) => hit.node))).toEqual([
      "Standup",
      "Dawn survey",
      "Harbor review",
    ]);
  });

  it("never joins two folders of one drive", async () => {
    // tgdrive has an Inbox at its top and another in Notes; neither is the other.
    const { atlas } = open();
    const focus = atlas.idOf(RIVER_DOMAIN, RIVER_IDS.notes);
    const notes = await atlas.river({ ...ASK, focus });
    // Notes is tgdrive's alone, so its ids are its drive's own.
    expect(notes.focus).toBe(RIVER_IDS.notes);
    const under = await children(atlas, { focus });
    expect(under.find((node) => node.title === "Inbox")?.id).toBe("n-notes-inbox");
  });

  it("stands on what is left when one drive's folder is gone", async () => {
    const { atlas } = open();
    const [, sessions] = await children(atlas);
    const gone = atlas.idOf(RIVER_DOMAIN, "n-gone");
    const frame = await atlas.river({ ...ASK, focus: `${gone}+${sessions.id.split("+")[1]}` });
    expect(frame.focus).toBe(sessions.id);
  });
});

describe("what a folder of several drives stands for (D-109)", () => {
  it("is the first drive's word, but a folder in any drive on the map is more than the graph alone", async () => {
    const stands = async (hidden: readonly string[] = []) => {
      const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
      const { stones } = await atlas.river({ ...ASK, hidden });
      return stones.find(({ node }) => node.title === "Session records")?.node.stands_for;
    };
    const directory = (id: string, path: string) =>
      Object.assign(riverNode(id)?.properties ?? {}, { "okf:directory": path });
    expect(await stands()).toBe("graph");
    directory(TEAM_IDS.sessions, "sessions");
    expect(await stands()).toBe("folder");
    // The drive that has it as a folder is off the map.
    expect(await stands([driveKey(TEAM_DOMAIN)])).toBe("graph");
    // The first drive's word stands where it is another.
    Object.assign(riverNode(RIVER_IDS.root) ?? {}, { module: "settings" });
    directory(RIVER_IDS.sessions, "sessions");
    expect(await stands()).toBe("setting");
  });
});

describe("the order of what a stone holds (D-54)", () => {
  /** A folder of one name in two drives, with what each holds; its id on the map. */
  function shelf(atlas: Atlas): string {
    growRiver.folder("a-shelf", "Shelf", RIVER_IDS.root);
    growRiver.folder("b-shelf", "Shelf", TEAM_IDS.folder);
    growRiver.file("a-shelf", "a-plain", "plain page");
    growRiver.folder("a-late", "late", "a-shelf", { priority: 99 });
    growRiver.folder("a-mid", "mid", "a-shelf", { priority: 50 });
    growRiver.folder("b-early", "early", "b-shelf", { priority: 0 });
    growRiver.folder("b-any", "any", "b-shelf");
    growRiver.file("b-shelf", "b-first", "first page", undefined, { priority: 1 });
    return atlas.idOf(TEAM_DOMAIN, "b-shelf");
  }
  const LISTED = ["early", "first page", "mid", "late", "any", "plain page"];

  it("is by priority, lower first, then by title, and what has none comes last", async () => {
    const { atlas } = open();
    const frame = await atlas.river({ ...ASK, focus: shelf(atlas), minPriority: "low" });
    const drawn = frame.stones.filter((stone) => stone.role === "child");
    expect(titles(drawn.map((stone) => stone.node))).toEqual(["early", "mid", "late", "any"]);
    // Its first rows too, folder or file, whichever drive has them.
    const current = frame.stones.find((stone) => stone.role === "current");
    expect(titles(current?.rows.map((row) => row.node) ?? [])).toEqual(["early", "first page"]);
    const list = { collection: frame.focus, direct: true, limit: 100 };
    expect((await atlas.search(list)).hits.map((hit) => hit.node.title)).toEqual(LISTED);
    expect((await everyHit(atlas, { ...list, limit: 2 })).titles).toEqual(LISTED);
    // In the drives' own order the priority still goes first, then the folders, drive by drive.
    expect((await everyHit(atlas, { ...list, limit: 2, sort: "order" })).titles).toEqual([
      "early",
      "first page",
      "mid",
      "late",
      "any",
      "plain page",
    ]);
    // A low one is hidden until it is asked for, and a stone without a priority is not low.
    const usual = await children(atlas, { focus: frame.focus });
    expect(titles(usual)).toEqual(["early", "mid", "any"]);
  });

  /**
   * A stone of two drives with 130 files each and two folders, whose titles run against the drives'
   * own orders; `a` and `b` are the priorities of each drive's last file, past every first page.
   */
  function pile(a?: number, b?: number, view?: { mode?: "names"; rows?: number; sort?: string }) {
    growRiver.folder("a-pile", "Pile", RIVER_IDS.root, view === undefined ? {} : { view });
    growRiver.folder("b-pile", "Pile", TEAM_IDS.folder);
    for (const [drive, priority] of [
      ["a", a],
      ["b", b],
    ] as const) {
      growRiver.folder(`${drive}-z`, "zulu", `${drive}-pile`);
      growRiver.folder(`${drive}-y`, `${drive} yankee`, `${drive}-pile`);
      for (let i = 0; i < 130; i += 1)
        growRiver.file(`${drive}-pile`, `${drive}-${i}`, `${drive} ${129 - i + 100}`, undefined, {
          priority: i === 129 ? priority : undefined,
        });
    }
  }
  const run = (drive: string, from: number, to: number) =>
    Array.from(
      { length: Math.abs(to - from) + 1 },
      (_, i) => `${drive} ${from + Math.sign(to - from) * i}`,
    );
  /** All of the stone in pages, its first rows, and its folders on the bank, each read by itself. */
  async function piled() {
    const reads = async (what: (atlas: Atlas, focus: string) => Promise<string[]>) => {
      const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
      const { focus } = await atlas.river(ASK);
      const pile = (await atlas.search({ collection: focus, direct: true })).hits.find(
        ({ node }) => node.title === "Pile",
      );
      return what(atlas, pile?.node.id ?? "");
    };
    return {
      list: await reads(
        async (atlas, id) =>
          (await everyHit(atlas, { collection: id, direct: true, limit: 100 })).titles,
      ),
      rows: await reads(async (atlas, id) => {
        const { stones } = await atlas.river({ ...ASK, focus: id });
        return titles(stones[0].rows.map(({ node }) => node));
      }),
      bank: await reads(async (atlas, id) => titles(await children(atlas, { focus: id }))),
    };
  }

  it("is by priority, lower first, then last updated DESC across drives, then by title", async () => {
    pile();
    const all = [...run("a", 100, 229), "a yankee", ...run("b", 100, 229), "b yankee", "zulu"];
    expect(await piled()).toEqual({
      list: all,
      rows: ["a 100", "a 101"],
      bank: ["a yankee", "b yankee", "zulu"],
    });
  });

  it("keeps priority first in every drive and interleaves cross-drive items by updated_ms DESC", async () => {
    growRiver.folder("a-rec", "Recordings", RIVER_IDS.root);
    growRiver.folder("b-rec", "Recordings", TEAM_IDS.folder);
    // Priority always leads, even with the oldest updated_ms.
    growRiver.file("a-rec", "a-pin", "Pinned old", undefined, { priority: 10, updatedMs: 1_000 });
    growRiver.file("b-rec", "b-pin", "Pinned none", undefined, { priority: 50 });
    // Merged folder: takes max updated_ms across visible drives (b-sub: 5_000 > a-sub: 1_500).
    growRiver.folder("a-sub", "Shared dir", "a-rec", { updatedMs: 1_500 });
    growRiver.folder("b-sub", "Shared dir", "b-rec", { updatedMs: 5_000 });
    // Unnumbered files across drives ordered by updated_ms DESC, exact ties by title ASC, missing last.
    growRiver.file("b-rec", "b-newest", "Team newest", undefined, { updatedMs: 6_000 });
    growRiver.file("a-rec", "a-tie-b", "Tie beta", undefined, { updatedMs: 4_000 });
    growRiver.file("b-rec", "b-tie-a", "Tie alpha", undefined, { updatedMs: 4_000 });
    growRiver.file("a-rec", "a-older", "Mine older", undefined, { updatedMs: 2_000 });
    growRiver.file("b-rec", "b-none-z", "No time z");
    growRiver.file("a-rec", "a-none-a", "No time a");

    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus, stones } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, "a-rec"),
    });
    expect(stones[0].view.sort).toBe("updated");
    expect(stones[0].view.sort_chosen).toBe(false);
    const expected = [
      "Pinned old",
      "Pinned none",
      "Team newest",
      "Shared dir",
      "Tie alpha",
      "Tie beta",
      "Mine older",
      "No time a",
      "No time z",
    ];
    expect((await everyHit(atlas, { collection: focus, direct: true, limit: 2 })).titles).toEqual(
      expected,
    );
    expect(titles(stones[0].rows.map(({ node }) => node))).toEqual(expected.slice(0, 2));
    // Default cross-drive search without explicit sort also orders by updated_ms DESC.
    const found = await atlas.search({ text: "Tie", limit: 100 });
    expect(titles(found.hits.map(({ node }) => node))).toEqual(["Tie alpha", "Tie beta"]);
    const recFound = await atlas.search({ text: "Team newest", limit: 100 });
    expect(recFound.hits[0]?.node.updated_ms).toBe(6_000);
  });

  it("harmonises drives when one drive saved another sort and hides hidden-drive timestamps", async () => {
    // Drive A has unsaved default (`updated`), Drive B saved `title`: multi-drive listing uses
    // Drive A's sort (`updated`) for every drive so multi-page merges stay ordered consistently.
    growRiver.folder("a-mix", "Mix", RIVER_IDS.root);
    growRiver.folder("b-mix", "Mix", TEAM_IDS.folder, { view: { sort: "title" } });
    growRiver.file("a-mix", "a-old", "Alpha old", undefined, { updatedMs: 1_000 });
    growRiver.file("b-mix", "b-new", "Zebra new", undefined, { updatedMs: 9_000 });
    growRiver.file("b-mix", "b-mid", "Middle", undefined, { updatedMs: 5_000 });
    // Shared subfolder where Drive A has `updatedMs` and Drive B has none: hiding Drive A must
    // not leak Drive A's timestamp onto the stone.
    growRiver.folder("a-leak", "Leak", "a-mix", { updatedMs: 8_000 });
    growRiver.folder("b-leak", "Leak", "b-mix");

    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus, stones } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, "a-mix"),
    });
    expect(stones[0].view.sort).toBe("updated");
    expect((await everyHit(atlas, { collection: focus, direct: true, limit: 2 })).titles).toEqual([
      "Zebra new",
      "Leak",
      "Middle",
      "Alpha old",
    ]);
    // With Drive A hidden, only Drive B remains (which saved `sort: "title"`), and `Leak` drops
    // Drive A's hidden `updated_ms` both in Drive B's saved sort and under explicit `updated`.
    const hidden = [driveKey(RIVER_DOMAIN)];
    const visibleOnly = await everyHit(atlas, {
      collection: focus,
      direct: true,
      limit: 2,
      hidden,
    });
    expect(visibleOnly.titles).toEqual(["Leak", "Middle", "Zebra new"]);
    const visiblePage = await atlas.search({ collection: focus, direct: true, limit: 10, hidden });
    expect(
      visiblePage.hits.find(({ node }) => node.title === "Leak")?.node.updated_ms,
    ).toBeUndefined();
    const visibleUpdated = await everyHit(atlas, {
      collection: focus,
      direct: true,
      limit: 2,
      sort: "updated",
      hidden,
    });
    expect(visibleUpdated.titles).toEqual(["Zebra new", "Middle", "Leak"]);
    const visibleUpdatedPage = await atlas.search({
      collection: focus,
      direct: true,
      limit: 10,
      sort: "updated",
      hidden,
    });
    expect(
      visibleUpdatedPage.hits.find(({ node }) => node.title === "Leak")?.node.updated_ms,
    ).toBeUndefined();

    // `All drives` root defaults to `updated` across drives too.
    growRiver.file(RIVER_IDS.root, "f-root-old", "Zeta root", undefined, { updatedMs: 1_000 });
    growRiver.file(TEAM_IDS.folder, "tf-root-new", "Alpha team root", undefined, {
      updatedMs: 9_500,
    });
    atlas.forget();
    const rootFrame = await atlas.river(ASK);
    expect(rootFrame.stones[0].view.sort).toBe("updated");
    const rootList = await everyHit(atlas, {
      collection: rootFrame.focus,
      direct: true,
      limit: 50,
    });
    expect(rootList.titles.indexOf("Alpha team root")).toBeLessThan(
      rootList.titles.indexOf("Zeta root"),
    );
  });

  it("puts numbered members first over both drives regardless of which drive holds them", async () => {
    pile(99, 40);
    const all = [...run("a", 101, 229), "a yankee", ...run("b", 101, 229), "b yankee", "zulu"];
    expect(await piled()).toEqual({
      list: ["b 100", "a 100", ...all],
      rows: ["b 100", "a 101"],
      bank: ["a yankee", "b yankee", "zulu"],
    });
  });

  it("stays a sort that was saved, and not one that a saved view does not name", async () => {
    pile(undefined, undefined, { rows: 2, sort: "title" });
    expect(await piled()).toEqual({
      list: [...run("a", 100, 229), "a yankee", ...run("b", 100, 229), "b yankee", "zulu"],
      rows: ["a 100", "a 101"],
      bank: ["a yankee", "b yankee", "zulu"],
    });
    resetRiverFixture();
    pile(5, 40, { sort: "order" });
    const ordered = await piled();
    expect(ordered.list.slice(0, 5)).toEqual(["a 100", "b 100", "zulu", "a yankee", "b yankee"]);
    expect(ordered.list.slice(5, 7)).toEqual(["a 229", "a 228"]);
    expect(ordered.rows).toEqual(["a 100", "b 100"]);
    expect(ordered.bank).toEqual(["zulu", "a yankee", "b yankee"]);
    resetRiverFixture();
    pile(undefined, undefined, { rows: 2 });
    const unnamed = await piled();
    expect(unnamed.list.slice(0, 3)).toEqual(["a 100", "a 101", "a 102"]);
    expect(unnamed.rows).toEqual(["a 100", "a 101"]);
  });

  it("shows a stone's first rows by the sort saved on it, whichever drive has them", async () => {
    growRiver.folder("a-few", "Few", RIVER_IDS.root, { view: { rows: 3, sort: "title" } });
    growRiver.folder("b-few", "Few", TEAM_IDS.folder);
    for (const title of ["m two", "m one"]) growRiver.file("a-few", `a-${title}`, title);
    for (const title of ["z", "y", "x", "b", "a"]) growRiver.file("b-few", `b-${title}`, title);
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus, stones } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, "a-few"),
    });
    const { titles: list } = await everyHit(atlas, { collection: focus, direct: true });
    expect(list).toEqual(["a", "b", "m one", "m two", "x", "y", "z"]);
    expect(titles(stones[0].rows.map(({ node }) => node))).toEqual(list.slice(0, 3));
  });

  it("is that of the drives on the map alone", async () => {
    growRiver.folder("a-set", "Set", RIVER_IDS.root);
    growRiver.folder("b-set", "Set", TEAM_IDS.folder);
    for (const [title, updatedMs] of [
      ["one", 300],
      ["two", 200],
      ["three", 100],
    ] as const)
      growRiver.folder(`a-${title}`, title, "a-set", { updatedMs });
    for (const [title, updatedMs] of [
      ["three", 30],
      ["two", 20],
      ["one", 10],
    ] as const)
      growRiver.folder(`b-${title}`, title, "b-set", { updatedMs });
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const focus = (await atlas.river({ ...ASK, focus: atlas.idOf(RIVER_DOMAIN, "a-set") })).focus;
    const both = await children(atlas, { focus });
    expect(titles(both)).toEqual(["one", "two", "three"]);
    const hidden = [driveKey(RIVER_DOMAIN)];
    const left = await children(atlas, { focus, hidden });
    expect(titles(left)).toEqual(["three", "two", "one"]);
    // The stones are the same ones.
    expect(left.map(({ id }) => id).sort()).toEqual(both.map(({ id }) => id).sort());
    const { hits } = await atlas.search({ collection: focus, direct: true, hidden });
    expect(titles(hits.map(({ node }) => node))).toEqual(["three", "two", "one"]);
  });

  it("is the first page's on every page, though a drive with a saved sort comes back", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    pile(undefined, undefined, { sort: "title" });
    const broken: string[] = [];
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN], broken);
    const { focus } = await atlas.river({ ...ASK, focus: atlas.idOf(RIVER_DOMAIN, "a-pile") });
    atlas.forget(RIVER_DOMAIN);
    broken.push("tgdrive");
    const ask = { collection: focus, direct: true, limit: 100 };
    const first = await atlas.search(ask);
    expect(first.failed).toEqual(["tgdrive"]);
    broken.length = 0;
    const given = first.hits.map((hit) => hit.node.id);
    for (let after = first.next; after !== null; ) {
      const page: AtlasAnswer = await atlas.search({ ...ask, after });
      given.push(...page.hits.map((hit) => hit.node.id));
      after = page.next;
    }
    const theirs = given.filter((id) => /^b-\d+$/.test(id));
    expect([theirs.length, new Set(theirs).size]).toEqual([130, 130]);
  });

  it("follows a date over folders and files of every drive, and a property in each drive", async () => {
    growRiver.folder("a-log", "Log", RIVER_IDS.root);
    growRiver.folder("b-log", "Log", TEAM_IDS.folder);
    growRiver.folder("a-none", "Alpha", "a-log");
    growRiver.folder("b-new", "Gamma", "b-log", { date: "2026-12-25" });
    growRiver.folder("a-old", "Beta", "a-log", { date: "2026-12-20" });
    for (const [id, title, date, rank] of [
      ["a-1", "a second", "2026-10-01", "2"],
      ["a-2", "a first", "2026-11-01", "1"],
      ["b-1", "b second", "2026-10-15", "2"],
      ["b-2", "b first", "2026-12-22", "1"],
    ] as const)
      growRiver.file(id.startsWith("a") ? "a-log" : "b-log", id, title, date, {
        properties: { "my:rank": rank },
      });
    const { atlas } = open();
    const { focus } = await atlas.river({ ...ASK, focus: atlas.idOf(RIVER_DOMAIN, "a-log") });
    const listed = async (sort: string) =>
      (await everyHit(atlas, { collection: focus, direct: true, limit: 3, sort })).titles;
    expect(await listed("date")).toEqual([
      "Gamma",
      "b first",
      "Beta",
      "a first",
      "b second",
      "a second",
      "Alpha",
    ]);
    // Nothing says how two drives' ranks compare: each keeps its own order.
    expect((await listed("my:rank")).slice(3)).toEqual([
      "a first",
      "a second",
      "b first",
      "b second",
    ]);
  });

  it("gives nothing twice when a drive fails on one page and is back on the next", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const broken: string[] = [];
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN], broken);
    growRiver.folder("a-shelf", "Shelf", RIVER_IDS.root);
    growRiver.folder("b-shelf", "Shelf", TEAM_IDS.folder);
    for (let i = 0; i < 7; i += 1) {
      growRiver.folder(`a-${i}`, `Box ${i}`, "a-shelf");
      growRiver.folder(`b-${i}`, `Box ${i}`, "b-shelf");
    }
    const { focus } = await atlas.river({ ...ASK, focus: atlas.idOf(RIVER_DOMAIN, "a-shelf") });
    const ask = { collection: focus, direct: true, limit: 3 };
    atlas.forget(TEAM_DOMAIN);
    broken.push("neuradrive");
    const first = await atlas.search(ask);
    expect(first.failed).toEqual(["neuradrive"]);
    broken.length = 0;
    const given = titles(first.hits.map((hit) => hit.node));
    for (let after = first.next; after !== null; ) {
      const page: AtlasAnswer = await atlas.search({ ...ask, after });
      given.push(...titles(page.hits.map((hit) => hit.node)));
      after = page.next;
    }
    expect(given).toEqual([0, 1, 2, 3, 4, 5, 6].map((i) => `Box ${i}`));
  });

  it("is the drive's own where one drive has the stone", async () => {
    const { atlas } = open();
    shelf(atlas);
    growRiver.folder("a-alone", "Alone", RIVER_IDS.root);
    for (const [id, title, priority] of [
      ["f1", "b", undefined],
      ["f2", "a", undefined],
      ["f3", "c", 7],
    ] as const)
      growRiver.file("a-alone", id, title, undefined, { priority });
    await atlas.river(ASK);
    const listed = async (sort?: string) => {
      const answer = await atlas.search({ collection: "a-alone", direct: true, sort });
      return titles(answer.hits.map((hit) => hit.node));
    };
    expect(await listed()).toEqual(["c", "a", "b"]);
    expect(await listed("order")).toEqual(["c", "b", "a"]);
  });
});

describe("folders two drives share", () => {
  it.each([
    ["renamed", () => growRiver.rename(TEAM_IDS.agents, "Crew"), "Crew", "neuradrive"],
    ["deleted", () => growRiver.remove(TEAM_IDS.agents), "Agents", "tgdrive"],
  ])("holds one drive's folders alone once the other's is %s", async (_, move, name, drive) => {
    const { atlas } = open();
    const children = async (focus: string | null) =>
      (await atlas.river({ ...ASK, focus, pageSize: 40, minPriority: "low" })).stones
        .filter(({ role }) => role === "child")
        .map(({ node }) => node);
    const called = (nodes: GraphRiverNodeVm[], title: string) =>
      nodes.find((node) => node.title === title)?.id as string;
    const both = called(await children(null), "Agents");
    expect(domains(atlas, called(await children(both), "Workflows"))).toHaveLength(2);

    move();
    bumpRiverRevision();
    atlas.forget(TEAM_DOMAIN);
    const alone = called(await children(called(await children(null), name)), "Workflows");
    expect(domains(atlas, alone)).toEqual([drive]);
    // Opened, it is that drive's too, and not the folder they shared.
    const frame = await atlas.river({ ...ASK, focus: alone });
    expect(domains(atlas, frame.focus)).toEqual([drive]);
    expect(titles(frame.path)).toEqual([ALL_DRIVES, name, "Workflows"]);
  });
});

describe("a module of several drives (D-54)", () => {
  beforeEach(() => shapeRiver());

  it("is one stone whatever its titles, in the order of the modules' numbers", async () => {
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const all = await children(atlas, { minPriority: "low" });
    expect(all.map((node) => [node.title, node.module, domains(atlas, node.id)])).toEqual([
      ["inbox", "inbox", ["tgdrive", "neuradrive"]],
      ["calendar", "calendar", ["tgdrive"]],
      ["tasks", "tasks", ["tgdrive"]],
      ["wiki", "wiki", ["tgdrive", "neuradrive"]],
      ["media", "media", ["tgdrive", "neuradrive"]],
      ["settings", "settings", ["tgdrive"]],
      ["temp", "temp", ["tgdrive"]],
      ["a loose folder", null, ["tgdrive"]],
    ]);
  });

  it("is reached whole from either drive, and holds what both hold", async () => {
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    for (const at of [
      atlas.idOf(RIVER_DOMAIN, MODULE_IDS.wiki),
      atlas.idOf(TEAM_DOMAIN, MODULE_IDS.teamWiki),
    ]) {
      const frame = await atlas.river({ ...ASK, focus: at });
      expect(titles(frame.path)).toEqual([ALL_DRIVES, "wiki"]);
      expect(domains(atlas, frame.focus)).toEqual(["tgdrive", "neuradrive"]);
      const page = await atlas.search({ collection: frame.focus, direct: true, limit: 100 });
      // Priority first, then default `updated` (missing timestamps tie-break by title).
      expect(titles(page.hits.map((hit) => hit.node))).toEqual([
        "Start here",
        "Harbor notes",
        "journal",
        "product",
        "study",
      ]);
      expect(page.count).toBe(5);
    }
    // A module inside a module as well.
    const media = await atlas.river({ ...ASK, focus: atlas.idOf(RIVER_DOMAIN, MODULE_IDS.media) });
    const [recordings] = media.stones.filter((stone) => stone.role === "child");
    expect(domains(atlas, recordings.node.id)).toEqual(["tgdrive", "neuradrive"]);
    expect(recordings.entries).toBe(2);
  });

  it("takes in a folder of its name that is no module, and never one of its own drive", async () => {
    growRiver.folder("t-handbook", "Handbook", RIVER_IDS.root);
    growRiver.folder("h-handbook", "handbook", HOME_IDS.folder);
    const { atlas } = open();
    const all = await children(atlas, { minPriority: "low" });
    const at = (title: string) =>
      all.filter((node) => node.title === title).map((node) => domains(atlas, node.id));
    expect(at("wiki")).toEqual([["tgdrive", "neuradrive", "makidrive"]]);
    expect(at("Handbook")).toEqual([["tgdrive"]]);
  });

  it("is never one with another module of its name", async () => {
    growRiver.folder("t-files", "Files", RIVER_IDS.root, { module: "files", priority: 60 });
    growRiver.folder("n-files", "Files", TEAM_IDS.folder, { module: "photos", priority: 45 });
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const all = await children(atlas);
    const files = all.filter((node) => node.title === "Files");
    expect(files.map((node) => [node.module, domains(atlas, node.id)])).toEqual([
      ["photos", ["neuradrive"]],
      ["files", ["tgdrive"]],
    ]);
  });

  it("has the lowest number of the drives on the map", async () => {
    growRiver.folder("n-music", "Music", TEAM_IDS.folder, { module: "music", priority: 5 });
    growRiver.folder("t-music", "Music", RIVER_IDS.root, { module: "music", priority: 35 });
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const music = (nodes: GraphRiverNodeVm[]) => {
      const at = nodes.findIndex((node) => node.module === "music");
      return [at, nodes[at].priority_number, nodes[at].priority];
    };
    expect(music(await children(atlas))).toEqual([1, 5, "high"]);
    // Without the drive that says 5 it stands where the other has it.
    const hidden = [driveKey(TEAM_DOMAIN)];
    expect(music(await children(atlas, { hidden }))).toEqual([4, 35, "normal"]);
  });

  it("has the band of its number, though a folder of its name has none", async () => {
    growRiver.folder("n-old", "Attic", TEAM_IDS.folder, { module: "attic", priority: 80 });
    growRiver.folder("t-old", "attic", RIVER_IDS.root);
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const attic = (nodes: GraphRiverNodeVm[]) => nodes.find((node) => node.module === "attic");
    expect(attic(await children(atlas))).toBeUndefined();
    const node = attic(await children(atlas, { minPriority: "low" }));
    expect([node?.title, node?.priority_number, node?.priority]).toEqual(["attic", 80, "low"]);
  });

  it("is listed under its own title and number behind a filter, and once over the pages", async () => {
    growRiver.folder("t-far", "zebra", RIVER_IDS.root, { module: "zoo", priority: 90 });
    growRiver.folder("n-far", "abacus", TEAM_IDS.folder, { module: "zoo", priority: 5 });
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus } = await atlas.river(ASK);
    const only = { collection: focus, direct: true, kind: "Collection" };
    const found = await everyHit(atlas, { ...only, limit: 3 });
    expect(found.titles).toEqual([
      "inbox",
      "zebra",
      "calendar",
      "tasks",
      "wiki",
      "media",
      "settings",
      "temp",
      "a loose folder",
    ]);
    // Found by its words, it is called what they found.
    const named = await atlas.search({ text: "handbook", limit: 100 });
    expect(named.hits.map((hit) => [hit.node.title, domains(atlas, hit.node.id)])).toEqual([
      ["Handbook", ["tgdrive", "neuradrive"]],
    ]);
  });

  it("keeps its id after a drive moved, while another is off the map", async () => {
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, MODULE_IDS.wiki),
    });
    const ask = { collection: focus, direct: true, hidden: [driveKey(TEAM_DOMAIN)] };
    const journal = async () =>
      (await atlas.search(ask)).hits.find((hit) => hit.node.title === "journal")?.node.id;
    const id = await journal();
    expect(domains(atlas, id ?? "")).toEqual(["tgdrive", "neuradrive"]);
    atlas.forget();
    expect(await journal()).toBe(id);
  });

  it("is the same stone under every sort, where one drive has the module twice", async () => {
    growRiver.folder("t-zine", "zine", MODULE_IDS.wiki, { module: "paper", date: "2026-12-24" });
    growRiver.folder("t-book", "book", MODULE_IDS.wiki, { module: "paper", date: "2026-01-01" });
    growRiver.folder("n-print", "print", MODULE_IDS.teamWiki, { module: "paper" });
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, MODULE_IDS.wiki),
    });
    for (const sort of ["updated", "title", "date", "order"]) {
      const { ids } = await everyHit(atlas, { collection: focus, direct: true, sort });
      const papers = ids.filter((id) => /t-zine|t-book|n-print/.test(id));
      expect([sort, papers.sort()]).toEqual([sort, ["t-book+n-print", "t-zine"]]);
    }
  });

  it("is listed once, at its place, however far apart the drives have it", async () => {
    for (let i = 0; i < 130; i += 1) {
      const name = `page ${String(i).padStart(3, "0")}`;
      growRiver.file(MODULE_IDS.wiki, `wa-${i}`, name);
      growRiver.file(MODULE_IDS.teamWiki, `wb-${i}`, name);
    }
    growRiver.folder("wa-topic", "zebra", MODULE_IDS.wiki, { module: "study" });
    growRiver.folder("wb-topic", "abacus", MODULE_IDS.teamWiki, { module: "study" });
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const { focus } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, MODULE_IDS.wiki),
    });
    const listed = await everyHit(atlas, {
      collection: focus,
      direct: true,
      limit: 60,
      sort: "title",
    });
    expect([listed.ids.length, new Set(listed.ids).size, listed.count]).toEqual([266, 266, 266]);
    // The first drive's title is the stone's, and its place in the list.
    expect(listed.titles[265]).toBe("zebra");
    expect(listed.titles).not.toContain("abacus");
  });

  it("is found at the top by any of its titles, and is no drive's own folder", async () => {
    const { atlas } = open([RIVER_DOMAIN, TEAM_DOMAIN]);
    const at = [
      { drive: RIVER_DOMAIN, id: MODULE_IDS.wiki },
      { drive: TEAM_DOMAIN, id: MODULE_IDS.teamWiki },
    ];
    expect(await atlas.topFolder("wiki")).toEqual(at);
    expect(await atlas.topFolder("handbook")).toEqual(at);
    const node = (title: string, module?: string) =>
      ({ title, kind: "Collection", module }) as GraphRiverNodeVm;
    expect(isDriveFolder(node("wiki"), node("wiki"))).toBe(true);
    expect(isDriveFolder(node("wiki"), node("wiki", "wiki"))).toBe(false);
  });
});

describe("a topic of several drives (D-63)", () => {
  beforeEach(() => topicRiver());
  /** The frame of a stone, or of a node by its own id: an `a-` one is `alpha`'s. */
  const at = (atlas: Atlas, id: string) => {
    if (!id.includes("+")) atlas.idOf(id.startsWith("b") ? BETA_DOMAIN : ALPHA_DOMAIN, id);
    return atlas.river({ ...ASK, focus: id });
  };
  const list = (atlas: Atlas, collection: string, ask: Partial<AtlasQuestion> = {}) =>
    atlas.search({ collection, direct: true, limit: 100, ...ask });
  const drawn = (frame: Awaited<ReturnType<Atlas["river"]>>) =>
    frame.stones.filter((stone) => stone.role === "child");

  it("is one stone whatever its titles, and so is its subtopic, with each row's drive", async () => {
    const { atlas } = open(TOPIC_DRIVES);
    const frame = await at(atlas, "b-events");
    expect(titles(frame.path)).toEqual([ALL_DRIVES, "wiki", "Events"]);
    expect(domains(atlas, frame.focus)).toEqual(["alpha", "beta"]);
    const topic = frame.path[2];
    expect([topic.tag, topic.priority_number]).toEqual(["events", 10]);
    const [subtopic] = drawn(frame);
    expect([subtopic.node.title, subtopic.node.tag]).toEqual(["Hackathons", "events/hackathons"]);
    expect(domains(atlas, subtopic.node.id)).toEqual(["alpha", "beta"]);
    expect(subtopic.entries).toBe(8);
    // The rows of the opened subtopic carry two marks.
    const page = await list(atlas, subtopic.node.id);
    expect(page.count).toBe(8);
    const marks = new Set(page.hits.flatMap(({ node }) => domains(atlas, node.id)));
    expect([...marks].sort()).toEqual(["alpha", "beta"]);
    expect(page.hits.every(({ node }) => domains(atlas, node.id).length === 1)).toBe(true);
  });

  it("asks each drive for its own part alone", async () => {
    const { atlas, asked } = open(TOPIC_DRIVES);
    const { focus } = await at(atlas, "a-events");
    await list(atlas, focus);
    for (const { operation, input } of asked) {
      expect(["graph.river", "graph.find"]).toContain(operation);
      const named = operation === "graph.river" ? input.focus : input.collection;
      const drive = input.target.domain === "alpha" ? "a-" : "b-";
      expect(named == null || named.startsWith(drive)).toBe(true);
    }
    const rivers = asked.filter(({ input }) => input.focus?.endsWith("-events"));
    expect(new Set(rivers.map(({ input }) => input.target.domain))).toEqual(
      new Set(["alpha", "beta"]),
    );
  });

  it("stands on the drive that answers, and names the one that does not", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const broken: string[] = [];
    const { atlas } = open(TOPIC_DRIVES, broken, "graph_failed");
    const { focus } = await at(atlas, "a-hackathons");
    broken.push("beta");
    atlas.forget(BETA_DOMAIN);
    const frame = await at(atlas, focus);
    expect([frame.focus.split("+")[0], frame.failed]).toEqual(["a-hackathons", ["beta"]]);
    const page = await list(atlas, focus);
    expect(page.failed).toEqual(["beta"]);
    expect(titles(page.hits.map((hit) => hit.node))).toEqual([
      "Book the hall",
      "Floor plan",
      "How to run a hackathon",
      "Names for the teams",
      "Opening talk",
    ]);
  });

  it("is the same topic by its tag before any name, and never another of its name", async () => {
    growRiver.folder("a-talks", "Meetups", "a-wiki", { topic: "talks" });
    growRiver.folder("b-talks", "Evenings", "b-wiki", { topic: "talks" });
    // Two topics of one name are two; one that is none joins the first that has its name.
    growRiver.folder("a-study", "Study", "a-wiki", { topic: "study" });
    growRiver.folder("b-study", "Study", "b-wiki", { topic: "courses" });
    growRiver.folder("a-plain", "Evenings", "a-wiki");
    growRiver.folder("a-journal", "Journal", "a-wiki", { topic: "journal" });
    growRiver.folder("b-journal", "journal", "b-wiki");
    const { atlas } = open(TOPIC_DRIVES);
    const all = await children(atlas, { focus: atlas.idOf(ALPHA_DOMAIN, "a-wiki") });
    // Priority first (`Events`), then default `updated` (missing timestamps tie-break by title).
    expect(all.map((node) => [node.title, node.tag, domains(atlas, node.id)])).toEqual([
      ["Events", "events", ["alpha", "beta"]],
      ["Evenings", null, ["alpha"]],
      ["Journal", "journal", ["alpha", "beta"]],
      ["Meetups", "talks", ["alpha", "beta"]],
      ["Study", "courses", ["beta"]],
      ["Study", "study", ["alpha"]],
      ["guides", null, ["alpha"]],
    ]);
  });

  it("lets a module decide before a topic, and a topic before a name", () => {
    const node = (title: string, module: string | null, tag: string | null) =>
      ({ title, module, tag, kind: "Collection" }) as GraphRiverNodeVm;
    expect(sameFolder(node("a", "wiki", "x"), node("b", "wiki", "y"))).toBe(true);
    expect(sameFolder(node("a", "wiki", "x"), node("a", "media", "x"))).toBe(false);
    expect(sameFolder(node("a", "wiki", "x"), node("b", null, "x"))).toBe(true);
    expect(sameFolder(node("a", null, "x"), node("a", null, "y"))).toBe(false);
    expect(sameFolder(node("a", null, "x"), node("A", null, null))).toBe(true);
    expect(sameFolder(node("a", null, "x"), node("b", null, null))).toBe(false);
    // A folder that says it is a topic is no drive's own, whatever it is called.
    expect(isDriveFolder(node("a", null, null), node("a", null, "x"))).toBe(false);
  });

  it("says of each row the module it lies in, as its drive has it", async () => {
    const { atlas } = open(TOPIC_DRIVES);
    const { focus } = await at(atlas, "a-hackathons");
    const page = await list(atlas, focus);
    const lying = page.hits.map(({ node, module }) => [
      node.title,
      module?.node.module ?? null,
      module?.node.title,
      module?.drive.domain,
    ]);
    expect(lying).toEqual([
      ["Book the hall", "tasks", "tasks", "alpha"],
      ["After the event", "wiki", "handbook", "beta"],
      ["Budget", "files", "files", "beta"],
      ["Call with the sponsors", "recordings", "calls", "beta"],
      ["Floor plan", "files", "files", "alpha"],
      ["How to run a hackathon", "wiki", "wiki", "alpha"],
      ["Names for the teams", null, undefined, undefined],
      ["Opening talk", "recordings", "recordings", "alpha"],
    ]);
    // A folder of both says it too, by the first drive on the map.
    const topic = await at(atlas, "a-events");
    const subtopic = async (hidden: string[]) =>
      (await list(atlas, topic.focus, { hidden })).hits.find(({ node }) => node.tag != null);
    expect((await subtopic([]))?.module?.node.title).toBe("wiki");
    expect((await subtopic([driveKey(ALPHA_DOMAIN)]))?.module?.node.title).toBe("handbook");
  });

  it("joins no folder it only tags by an edge, and has it as the stone it is where it lies", async () => {
    // `Posters` lies in both drives' files; `Drafts` in the files of one and the media of the other.
    const tags = ["events"];
    growRiver.folder("a-drafts", "Drafts", "a-files", { tags });
    growRiver.folder("b-drafts", "Drafts", "b-media", { tags });
    const { atlas } = open(TOPIC_DRIVES);
    const frame = await at(atlas, "a-events");
    const tagged = drawn(frame).filter((stone) => stone.tagged);
    const seen = [
      ["Drafts", ["alpha"]],
      ["Drafts", ["beta"]],
      ["Posters", ["alpha", "beta"]],
    ];
    expect(tagged.map(({ node }) => [node.title, domains(atlas, node.id)])).toEqual(seen);
    expect(tagged[2].entries).toBe(2);
    expect(frame.edges.map(({ from, to }) => [from, to])).toEqual([
      [frame.parent, frame.focus],
      [frame.focus, drawn(frame).find((stone) => !stone.tagged)?.node.id],
    ]);
    // It is entered where it lies.
    const inside = await at(atlas, tagged[2].node.id);
    expect(inside.focus).toBe(tagged[2].node.id);
    expect(titles(inside.path)).toEqual([ALL_DRIVES, "files", "Posters"]);
    expect(inside.edges.map(({ to }) => to)).toEqual([inside.focus]);
    const draft = await at(atlas, tagged[1].node.id);
    expect(titles(draft.path)).toEqual([ALL_DRIVES, "media", "Drafts"]);
    // The whole list has the same ones, and a filter finds them so.
    for (const ask of [{}, { kind: "Collection" }]) {
      const { hits } = await list(atlas, frame.focus, ask);
      const folders = hits.filter((hit) => hit.tagged && hit.node.kind === "Collection");
      expect(folders.map(({ node }) => [node.title, domains(atlas, node.id)])).toEqual(seen);
    }
  });

  it("has one id for a folder it tags in one drive, whatever its own place makes of it", async () => {
    // Both drives' files hold it; only one drive's carries the tag.
    growRiver.folder("a-drafts", "Drafts", "a-files", { tags: ["events"] });
    growRiver.folder("b-drafts", "Drafts", "b-files");
    growRiver.file("a-drafts", "af-draft", "First draft");
    growRiver.link("af-draft", "af-season");
    const { atlas } = open(TOPIC_DRIVES);
    const home = await at(atlas, "a-files");
    expect(drawn(home).map(({ node }) => node.id)).toContain("a-drafts+b-drafts");
    const { focus } = await at(atlas, "a-events");
    const selected = atlas.idOf(ALPHA_DOMAIN, "af-season");
    const frame = await atlas.river({ ...ASK, focus, selected });
    const drafts = frame.stones.filter(({ node }) => node.title === "Drafts");
    // Drawn once, also as the folder a link of the selected row comes from.
    expect(drafts.map(({ node, tagged }) => [node.id, tagged])).toEqual([["a-drafts", true]]);
    expect(frame.edges.map(({ from_stone }) => from_stone)).toContain("a-drafts");
    for (const ask of [{}, { kind: "Collection" }, { hidden: [driveKey(BETA_DOMAIN)] }]) {
      const { hits } = await list(atlas, focus, ask);
      expect(hits.find(({ node }) => node.title === "Drafts")?.node.id).toBe("a-drafts");
    }
    // So it is where one drive alone has the topic.
    growRiver.folder("a-alone", "Alone", "a-wiki", { topic: "events" });
    atlas.forget();
    const alone = await at(atlas, "a-alone");
    expect(alone.focus).toBe("a-alone");
    expect(drawn(alone).map(({ node }) => node.id)).toContain("a-drafts");
  });

  it("says the module of what a folder that is no topic brings to it", async () => {
    growRiver.folder("a-journal", "Journal", "a-wiki", { topic: "journal" });
    growRiver.file("a-tasks", "af-review", "Review", undefined, { tags: ["journal"] });
    growRiver.folder("b-journal", "journal", "b-wiki");
    growRiver.file("b-journal", "bf-day", "Tuesday");
    growRiver.folder("b-days", "days", "b-journal");
    const { atlas } = open(TOPIC_DRIVES);
    const { focus } = await at(atlas, "a-journal");
    const page = await list(atlas, focus);
    expect(page.hits.map(({ node, module }) => [node.title, module?.node.title])).toEqual([
      // Nothing has a priority or updated_ms: default `updated` falls back to title.
      ["Review", "tasks"],
      ["Tuesday", "handbook"],
      ["days", "handbook"],
    ]);
  });

  it("has a folder it only tags alone where its place cannot be read", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const { atlas } = open(TOPIC_DRIVES);
    const { focus } = await at(atlas, "a-events");
    const call = atlas.client.call as (operation: string, input: unknown) => Promise<unknown>;
    vi.spyOn(atlas.client, "call").mockImplementation(((operation: string, input: unknown) =>
      (input as GraphRiverInput).focus === "b-posters"
        ? Promise.reject(new Error("no"))
        : call(operation, input)) as typeof atlas.client.call);
    atlas.forget();
    const page = await list(atlas, focus);
    const posters = page.hits.filter(({ node }) => node.title === "Posters");
    expect(posters.map(({ node }) => domains(atlas, node.id))).toEqual([["alpha"], ["beta"]]);
  });

  it("is joined to what it contains in one drive's frame too", async () => {
    const { atlas } = open([ALPHA_DOMAIN]);
    const frame = await at(atlas, "a-events");
    expect(drawn(frame).map(({ node, tagged }) => [node.title, tagged])).toEqual([
      ["Hackathons", false],
      ["Posters", true],
    ]);
    expect(frame.edges.map(({ to }) => to)).toEqual(["a-events", "a-hackathons"]);
  });
});

describe("a drive off the map", () => {
  const hidden = [driveKey(RIVER_DOMAIN)];

  it("takes its folders and files with it, and leaves every id as it was", async () => {
    const { atlas } = open();
    const whole = await children(atlas);
    const sessions = whole.find((node) => node.title === "Session records");
    const some = await children(atlas, { hidden });
    expect(titles(some)).toEqual(["Session records", "Company wiki", "agents", "settings"]);
    expect(some[0].id).toBe(sessions?.id);
    const frame = await atlas.river({ ...ASK, focus: sessions?.id ?? null, hidden });
    const current = frame.stones.find((stone) => stone.role === "current");
    expect([current?.collections, current?.entries]).toEqual([0, 1]);
    const found = await atlas.search({ text: "harbor", limit: 100, hidden });
    expect(found.hits).toEqual([]);
  });

  it("opens the root when it held the current stone alone", async () => {
    const { atlas } = open();
    const frame = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, RIVER_IDS.notes),
      hidden,
    });
    expect(atlas.isRoot(frame.focus)).toBe(true);
  });
});

describe("search", () => {
  it("asks every drive and lays the answers together, each with its path on the map", async () => {
    const { atlas } = open();
    await atlas.river(ASK);
    const found = await atlas.search({ text: "card", limit: 100, sort: "title" });
    expect(titles(found.hits.map((hit) => hit.node))).toEqual(["card.toml", "makidrive-card.toml"]);
    expect(found.count).toBe(2);
    expect(found.hits.map((hit) => domains(atlas, hit.node.id))).toEqual([
      ["neuradrive"],
      ["makidrive"],
    ]);
    for (const hit of found.hits) {
      expect(titles(hit.path)).toEqual([ALL_DRIVES, "settings"]);
      expect(domains(atlas, hit.collection?.id ?? "")).toEqual(["neuradrive", "makidrive"]);
    }
  });

  it("answers a folder two drives have once, and no drive's own folder", async () => {
    const { atlas } = open();
    const { focus } = await atlas.river(ASK);
    const folders = await atlas.search({ text: "session records", limit: 100 });
    expect(folders.hits).toHaveLength(1);
    expect(domains(atlas, folders.hits[0].node.id)).toEqual(["tgdrive", "neuradrive"]);
    const drives = await atlas.search({ text: "makidrive", limit: 100 });
    expect(titles(drives.hits.map((hit) => hit.node))).toEqual(["makidrive-card.toml"]);
    // Under the root is every drive whole.
    const under = await atlas.search({
      text: "card",
      collection: focus,
      direct: false,
      limit: 100,
    });
    expect(under.hits).toHaveLength(2);
  });

  it("pages through all of them, nothing twice and nothing missed", async () => {
    const { atlas } = open();
    await atlas.river(ASK);
    const seen: string[] = [];
    let after: string | null = null;
    let pages = 0;
    do {
      const page = await atlas.search({
        kind: "Resource",
        sort: "title",
        limit: 60,
        ...(after === null ? {} : { after }),
      });
      seen.push(...page.hits.map((hit) => hit.node.id));
      after = page.next;
      pages += 1;
    } while (after !== null && pages < 20);
    const every = RIVER_DRIVES.flatMap((target) => {
      const out: string[] = [];
      let next: string | null | undefined;
      do {
        const page = findNodes({
          target,
          kind: "Resource",
          sort: "title",
          limit: 100,
          ...(next == null ? {} : { after: next }),
        });
        out.push(...page.groups.flatMap((group) => group.hits.map((hit) => hit.node.id)));
        next = page.next;
      } while (next != null);
      return out;
    });
    expect(pages).toBeGreaterThan(2);
    expect(seen).toHaveLength(every.length);
    expect(new Set(seen)).toEqual(new Set(every));
  });

  it("loses none of many files of one name, whatever order their folders give them in", async () => {
    // `find.rs` breaks a tie of titles by id, and answers a page grouped by folder.
    for (const [drive, holder] of [
      ["a", RIVER_IDS.root],
      ["b", TEAM_IDS.folder],
    ]) {
      for (const half of [1, 0]) {
        const folder = growRiver.folder(`${drive}-many-${half}`, `Many ${half}`, holder);
        for (let i = 0; i < 60; i += 1) {
          const id = `${drive}-${String(i * 2 + half).padStart(3, "0")}`;
          growRiver.file(folder, id, "Same name");
        }
      }
    }
    const { atlas } = open();
    await atlas.river(ASK);
    const seen: string[] = [];
    let after: string | null = null;
    for (let page = 0; page < 20; page += 1) {
      const answer = await atlas.search({
        text: "same name",
        limit: 70,
        ...(after === null ? {} : { after }),
      });
      expect(answer.count).toBeGreaterThanOrEqual(answer.hits.length);
      seen.push(...answer.hits.map((hit) => hit.node.id));
      after = answer.next;
      if (after === null) break;
    }
    expect(seen).toHaveLength(240);
    expect(new Set(seen).size).toBe(240);
  });

  it("goes on when a drive comes or goes between two pages, and counts all along", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    for (let i = 0; i < 130; i += 1) {
      growRiver.file(RIVER_IDS.root, `many-t-${i}`, `Page ${i}`);
      growRiver.file(TEAM_IDS.folder, `many-n-${i}`, `Page ${i}`);
      growRiver.file(HOME_IDS.folder, `many-h-${i}`, `Page ${i}`);
    }
    const broken = ["neuradrive"];
    const { atlas } = open(RIVER_DRIVES, broken);
    await atlas.river(ASK);
    const seen: string[] = [];
    let after: string | null = null;
    for (let page = 0; page < 20; page += 1) {
      const answer = await atlas.search({
        text: "page",
        limit: 100,
        ...(after === null ? {} : { after }),
      });
      seen.push(...answer.hits.map((hit) => hit.node.id));
      // "320 of 300" is no count.
      expect(answer.count).toBeGreaterThanOrEqual(seen.length);
      after = answer.next;
      if (page === 0) {
        broken.length = 0;
        atlas.forget();
        await atlas.river(ASK);
      }
      if (after === null) break;
    }
    expect(seen).toHaveLength(390);
    expect(new Set(seen).size).toBe(390);
  });

  it("knows a folder two drives have after a drive moved, before the map is read again", async () => {
    const { atlas } = open();
    await atlas.river(ASK);
    atlas.forget();
    const found = await atlas.search({ text: "session records", limit: 100 });
    expect(found.hits.map((hit) => domains(atlas, hit.node.id))).toEqual([
      ["tgdrive", "neuradrive"],
    ]);
  });

  it("answers with the drives that can, and names the one that cannot", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const broken: string[] = [];
    const { atlas } = open(RIVER_DRIVES, broken, "storage_unavailable");
    const { focus } = await atlas.river(ASK);
    broken.push("neuradrive");
    const found = await atlas.search({ text: "card", limit: 100 });
    expect(titles(found.hits.map((hit) => hit.node))).toEqual(["makidrive-card.toml"]);
    expect([found.failed, found.next]).toEqual([["neuradrive"], null]);
    const listed = await atlas.search({ collection: focus, direct: true, limit: 100 });
    expect(listed.failed).toEqual(["neuradrive"]);
    expect(titles(listed.hits.map((hit) => hit.node))).toContain("README");
    // The files of the drive passed over are missing from every page of the list, and it says so.
    for (let i = 0; i < 150; i += 1) growRiver.file(HOME_IDS.folder, `hf-${i}`, `Paper ${i}`);
    atlas.forget(HOME_DOMAIN);
    const first = await atlas.search({ collection: focus, direct: true, limit: 60 });
    const second = await atlas.search({
      collection: focus,
      direct: true,
      limit: 60,
      after: first.next,
    });
    expect([first.failed, second.failed]).toEqual([["neuradrive"], ["neuradrive"]]);
    broken.push("tgdrive", "makidrive");
    await expect(atlas.search({ text: "card", limit: 100 })).rejects.toMatchObject({
      reason: "storage_unavailable",
    });
  });
});

describe("a large stone and a drive's namesake", () => {
  it("counts and lists every one of six hundred folders", async () => {
    for (let i = 0; i < 620; i += 1) {
      growRiver.folder(`w-${i}`, `Folder ${i}`, TEAM_IDS.sessions);
    }
    const { atlas } = open();
    const { focus, banks } = await atlas.river({
      ...ASK,
      focus: atlas.idOf(TEAM_DOMAIN, TEAM_IDS.sessions),
    });
    expect(banks[0].total).toBe(620);
    const ask = { collection: focus, direct: true, limit: 100 };
    const { ids, count } = await everyHit(atlas, ask);
    expect([ids.length, new Set(ids).size, count]).toEqual([623, 623, 623]);
    // In the drives' own order the folders stand before the files.
    const ordered = await everyHit(atlas, { ...ask, sort: "order" });
    expect([ordered.titles.length, ordered.count]).toEqual([623, 623]);
    expect(ordered.titles.slice(0, 2)).toEqual(["Folder 0", "Folder 1"]);
    expect(ordered.titles.slice(620)).toEqual(["Dawn survey", "Harbor review", "Standup"]);
  });

  it("opens a folder that only looks like the drive's own as the folder it is", async () => {
    growRiver.folder("h-old", "makidrive (old)", HOME_IDS.root);
    growRiver.folder("h-same", "makidrive", HOME_IDS.root);
    growRiver.file("h-old", "hf-old", "Old plan");
    const { atlas } = open();
    // The one named exactly as the drive is the drive's.
    expect(atlas.foldersOf((await atlas.river(ASK)).focus)[2]).toEqual({
      drive: HOME_DOMAIN,
      id: "h-same",
    });
    const frame = await atlas.river({ ...ASK, focus: atlas.idOf(HOME_DOMAIN, "h-old") });
    expect(titles(frame.path)).toEqual([ALL_DRIVES, "makidrive (old)"]);
  });
});

describe("incoming links", () => {
  it("are read in the selected row's drive and drawn from stones or source stones", async () => {
    const { atlas } = open();
    const frame = await atlas.river({
      ...ASK,
      focus: atlas.idOf(RIVER_DOMAIN, RIVER_IDS.y2026),
      selected: atlas.idOf(RIVER_DOMAIN, RIVER_IDS.harborWalk),
    });
    const sources = frame.stones.filter((stone) => stone.role === "source");
    expect(titles(sources.map((stone) => stone.node)).sort()).toEqual([
      "Events",
      "Session records",
      "Work",
    ]);
    const sessions = sources.find((stone) => stone.node.title === "Session records");
    // The source stone is the whole stone's, not one drive's folder.
    expect(domains(atlas, sessions?.node.id ?? "")).toEqual(["tgdrive", "neuradrive"]);
    expect(frame.edges.filter((edge) => edge.relation === "okf:links_to")).toHaveLength(3);
  });
});

describe("where something new goes", () => {
  it("is each drive's own folder at the root, and the folder itself anywhere else", async () => {
    const { atlas } = open();
    const { focus } = await atlas.river(ASK);
    expect(atlas.foldersOf(focus)).toEqual([
      { drive: RIVER_DOMAIN, id: RIVER_IDS.root },
      { drive: TEAM_DOMAIN, id: TEAM_IDS.folder },
      { drive: HOME_DOMAIN, id: HOME_IDS.folder },
    ]);
    const settings = (await children(atlas)).find((node) => node.title === "settings");
    expect(atlas.foldersOf(settings?.id ?? "")).toEqual([
      { drive: TEAM_DOMAIN, id: TEAM_IDS.settings },
      { drive: HOME_DOMAIN, id: HOME_IDS.settings },
    ]);
  });
});

describe("what several drives say of one stone (D-72)", () => {
  const drives = [RIVER_DOMAIN, TEAM_DOMAIN];
  beforeEach(() => shapeRiver());

  it("is the first drive's sentence, and every drive's overview once it is opened", async () => {
    const { atlas, asked } = open(drives);
    await atlas.river(ASK);
    const wiki = await atlas.river({ ...ASK, focus: `${MODULE_IDS.wiki}+${MODULE_IDS.teamWiki}` });
    expect(wiki.overviews).toEqual([]);
    const journal = wiki.stones.find(({ node }) => node.title === "journal");
    expect(journal?.sentence?.text).toMatch(/^A page for every day/);
    const frame = await atlas.river({ ...ASK, focus: journal?.node.id ?? null });
    expect(frame.overviews.map(({ drive, said }) => [drive.domain, said.stale])).toEqual([
      ["tgdrive", false],
      ["neuradrive", true],
    ]);
    // Nothing is asked of a drive for it: the stone's own parts say it.
    expect(asked.some(({ operation }) => operation === "graph.level")).toBe(false);
  });

  it("asks a drive that cannot answer once for a frame", async () => {
    const { atlas } = open(drives);
    await atlas.river(ASK);
    const wiki = await atlas.river({ ...ASK, focus: `${MODULE_IDS.wiki}+${MODULE_IDS.teamWiki}` });
    const journal = wiki.stones.find(({ node }) => node.title === "journal")?.node.id ?? null;
    atlas.forget(TEAM_DOMAIN);
    const answer = atlas.client.call.bind(atlas.client);
    let refused = 0;
    vi.spyOn(atlas.client, "call").mockImplementation((operation, input) => {
      if (operation !== "graph.river" || (input as GraphRiverInput).focus !== "mt-journal")
        return answer(operation, input);
      refused += 1;
      return Promise.reject(new Error("no"));
    });
    const frame = await atlas.river({ ...ASK, focus: journal });
    expect(frame.failed).toEqual(["neuradrive"]);
    expect(frame.overviews.map(({ drive }) => drive.domain)).toEqual(["tgdrive"]);
    expect(refused).toBe(1);
  });

  it("is nothing on All drives, though one drive alone is on the map", async () => {
    growRiver.say(RIVER_IDS.root, { description: "All I keep." });
    const said = async (atlas: Atlas, hidden: readonly string[] = []) => {
      const frame = await atlas.river({ ...ASK, hidden });
      const current = frame.stones.find(({ node }) => node.id === frame.focus);
      return [current?.node.title, current?.sentence?.text];
    };
    const { atlas } = open(drives);
    expect(await said(atlas)).toEqual([ALL_DRIVES, undefined]);
    expect(await said(atlas, [driveKey(TEAM_DOMAIN)])).toEqual([ALL_DRIVES, undefined]);
    // The only drive there is says its own.
    expect(await said(open([RIVER_DOMAIN]).atlas)).toEqual(["tgdrive", "All I keep."]);
  });
});

describe("one drive", () => {
  it("passes through as its drive answered", async () => {
    const { atlas, asked } = open([RIVER_DOMAIN]);
    const frame = await atlas.river(ASK);
    const own = riverFrame(asked[0].input);
    expect(frame).toEqual({
      ...own,
      overviews: [],
      revisions: { [driveKey(RIVER_DOMAIN)]: own.revision },
      failed: [],
    });
    expect(asked.filter(({ operation }) => operation === "graph.river")).toHaveLength(1);
    expect(atlas.several).toBe(false);
  });

  it("opens in its own folder under the drive's name", async () => {
    const { atlas } = open([HOME_DOMAIN]);
    const frame = await atlas.river(ASK);
    expect(titles(frame.path)).toEqual(["makidrive"]);
    expect(frame.parent).toBeNull();
    expect(titles(frame.stones.map((stone) => stone.node))).toEqual(["makidrive", "settings"]);
    expect(frame.edges.map((edge) => [edge.from_stone, edge.to_stone])).toEqual([
      [frame.focus, HOME_IDS.settings],
    ]);
    const below = await atlas.river({ ...ASK, focus: HOME_IDS.settings });
    expect(titles(below.path)).toEqual(["makidrive", "settings"]);
    const parent = below.stones.find((stone) => stone.role === "parent");
    expect(parent?.node).toMatchObject({ title: "makidrive", id: frame.focus });
    const page = await atlas.search({ collection: frame.focus, direct: true, limit: 100 });
    expect(titles(page.hits.map((hit) => hit.node))).toEqual(["settings"]);
  });
});

describe("what is kept", () => {
  it("is asked once for a revision, and again when a drive moves", async () => {
    const { atlas, asked } = open();
    await atlas.river(ASK);
    const first = asked.length;
    await atlas.river(ASK);
    expect(asked.length).toBe(first);
    bumpRiverRevision();
    atlas.forget(TEAM_DOMAIN);
    await atlas.river(ASK);
    const again = asked.slice(first).map(({ input }) => input.target.domain);
    expect(again.length).toBeGreaterThan(0);
    expect(new Set(again)).toEqual(new Set(["neuradrive"]));
  });

  it("gives two drives' nodes of one id different ids", () => {
    const { atlas } = open();
    const one = atlas.idOf(RIVER_DOMAIN, "same");
    const other = atlas.idOf(TEAM_DOMAIN, "same");
    expect(one).not.toBe(other);
    expect(atlas.placesOf(other)).toEqual([{ drive: TEAM_DOMAIN, id: "same" }]);
    expect(atlas.idOf(TEAM_DOMAIN, "same")).toBe(other);
  });
});

describe("a query of several drives", () => {
  const QUERY = "MATCH (b:Berth) WHERE b.depth > 3 RETURN b.name";
  const at = (word: string, message: string, replacement: string | null = null) => {
    const start = QUERY.indexOf(word);
    const problem: GraphCypherProblemVm = {
      message,
      start,
      end: start + word.length,
      unfinished: false,
      replacement,
    };
    return problem;
  };
  const noKind = at("Berth", "No kind is called `Berth` here: there are Collection and Resource.");
  const noKey = at("depth", "No property of a node is called `depth` here.");
  const slow = {
    ...at("MATCH", "This takes too long: the query was stopped after 5 seconds."),
  };
  /** The three drives, each answering a query with this problem, or with one row. */
  const answering = (problems: Record<string, GraphCypherProblemVm | "fails" | null>) => {
    const call = async (operation: string, input: unknown) => {
      if (operation !== "graph.cypher") {
        return operation === "graph.river"
          ? riverFrame(input as GraphRiverInput)
          : findNodes(input as GraphFindInput);
      }
      const { domain } = (input as Cypher).target;
      const problem = problems[domain] ?? null;
      if (problem === "fails") throw new Error("the replica is locked");
      const cell = { kind: "text" as const, text: domain, value: domain, nodes: [], relations: [] };
      return {
        ok: true,
        domain,
        revision: "1",
        columns: problem === null ? ["b.name"] : [],
        rows: problem === null ? [[cell]] : [],
        truncated: false,
        elapsed_ms: 2,
        problem,
      } satisfies GraphCypherOutput;
    };
    return new Atlas({ call } as unknown as Pick<CoreClient, "call">, RIVER_DRIVES);
  };
  const EVERYWHERE: AskedWhere = { drives: null, hidden: [], under: null };
  const ask = (atlas: Atlas, where = EVERYWHERE) =>
    atlas.cypherAll({ query: QUERY, ...where, limit: 200, limitUnder: 1000 });
  const [TG, NEURA, HOME] = [RIVER_DOMAIN, TEAM_DOMAIN, HOME_DOMAIN].map(({ domain }) => domain);

  it("shows the rows of the drives that have the name, and says which have not", async () => {
    const atlas = answering({ [TG]: noKind, [HOME]: noKind });
    const answer = await ask(atlas);
    expect(answer.problem).toBeNull();
    expect(answer.parts.map(({ drive }) => drive.domain)).toEqual([NEURA]);
    expect(answer.apart).toEqual([
      { domain: TG, lacks: "Berth", why: noKind.message, again: false },
      { domain: HOME, lacks: "Berth", why: noKind.message, again: false },
    ]);
    // Written, it is no mistake either.
    expect(await atlas.checkCypher(QUERY, EVERYWHERE)).toBeNull();
    // Nor is it where only drives that have it not are asked: it is not there.
    const there = { ...EVERYWHERE, drives: [driveKey(RIVER_DOMAIN), driveKey(HOME_DOMAIN)] };
    const narrowed = { ...noKind, message: `Not in ${TG} and ${HOME}.`, narrowed: true };
    expect(await atlas.checkCypher(QUERY, there)).toEqual(narrowed);
    expect((await ask(atlas, there)).problem).toEqual(narrowed);
    // Off the map, a drive that has it is not elsewhere on it.
    const hidden = { ...there, hidden: [driveKey(TEAM_DOMAIN)] };
    expect(await atlas.checkCypher(QUERY, hidden)).toEqual(noKind);
  });

  it("is no mistake while a drive that may have the name was not heard", async () => {
    const atlas = answering({ [TG]: noKind, [NEURA]: "fails", [HOME]: noKind });
    const { problem, parts, apart, failed } = await ask(atlas);
    expect([problem, parts, failed]).toEqual([null, [], [NEURA]]);
    expect(apart.map(({ domain, lacks }) => [domain, lacks])).toEqual([
      [TG, "Berth"],
      [HOME, "Berth"],
    ]);
    expect(await atlas.checkCypher(QUERY, EVERYWHERE)).toBeNull();
    // What is no name of a drive's is wrong wherever it is run.
    const goes = { ...at("name", "The query goes on."), unfinished: true };
    const written = answering({ [TG]: goes, [NEURA]: "fails", [HOME]: goes });
    expect((await ask(written)).problem).toEqual(goes);
  });

  it("says any other trouble of a drive as the drive says it", async () => {
    const twice = at("depth", "`depth` could be `my:depth` or `yr:depth`: write the one you mean.");
    const { apart, parts } = await ask(answering({ [NEURA]: slow, [HOME]: twice }));
    expect(parts).toHaveLength(1);
    expect(apart).toEqual([
      { domain: NEURA, lacks: null, why: slow.message, again: true },
      { domain: HOME, lacks: null, why: twice.message, again: false },
    ]);
  });

  it("is a mistake when every drive says so: the one that read furthest, and knows what was meant", async () => {
    const near = at("Berth", "No kind is called `Berth` here; did you mean `Berths`?", "Berths");
    const told = async (...three: GraphCypherProblemVm[]) => {
      const atlas = answering({ [TG]: three[0], [NEURA]: three[1], [HOME]: three[2] });
      const { problem, parts, apart } = await ask(atlas);
      expect([parts, apart]).toEqual([[], []]);
      expect(await atlas.checkCypher(QUERY, EVERYWHERE)).toEqual(problem);
      return problem;
    };
    expect(await told(noKind, noKind, noKind)).toEqual(noKind);
    expect(await told(noKind, near, noKind)).toEqual(near);
    // One has the kind, so what it says next is what is wrong.
    expect(await told(noKind, near, noKey)).toEqual(noKey);
    expect(await told(noKind, slow, noKey)).toEqual(slow);
    // It goes on, where the word begins a name.
    const goes = { ...at("name", "The query goes on."), unfinished: true };
    expect(await told(noKind, goes, noKind)).toEqual(goes);
  });
});

describe("navigation and Alt+K IPC efficiency", () => {
  it("avoids wasted graph.river/graph.find bursts across folder transitions and unrelated revision bumps", async () => {
    let rev = 1;
    const asked: { operation: string; input: Record<string, unknown> }[] = [];
    const call = async (operation: string, input: unknown) => {
      asked.push({ operation, input: input as Record<string, unknown> });
      if (operation === "graph.river") {
        return { ...riverFrame(input as GraphRiverInput), revision: String(rev) };
      }
      if (operation === "graph.find") {
        return { ...findNodes(input as GraphFindInput), revision: String(rev) };
      }
      throw new Error(`unexpected ${operation}`);
    };
    const atlas = new Atlas({ call } as unknown as Pick<CoreClient, "call">, RIVER_DRIVES);
    for (const drive of RIVER_DRIVES) atlas.setWatched(drive, true);

    // Warm initial root frame.
    const rootFrame = await atlas.river(ASK);
    const agents = rootFrame.stones.find((s) => s.role === "child" && s.node.title === "Agents");
    expect(agents).toBeDefined();

    // Simulate an unrelated background write bumping `rows` without a `graph.watch` tick.
    rev = 2;
    const beforeMulti = asked.length;
    const agentsFrame = await atlas.river({ ...ASK, focus: agents?.node.id ?? null });
    const multiCalls = asked.slice(beforeMulti);
    const multiRivers = multiCalls.filter((c) => c.operation === "graph.river");
    const multiFinds = multiCalls.filter((c) => c.operation === "graph.find");
    // Multi-drive stone navigation must NOT waste an extra budget:9 lead `graph.river` call or
    // wipe root/parent caches on unrelated revision bumps.
    expect(multiRivers.every((c) => c.input.budget === 1)).toBe(true);
    expect(multiRivers.length).toBeLessThanOrEqual(4);
    expect(multiFinds.length).toBeLessThanOrEqual(4);

    // Listing `agents` with `atlas.search()` at a different minPriority reuses cached stoneOf
    // without issuing extra `graph.river` calls.
    const beforeSearch = asked.length;
    await atlas.search({ collection: agentsFrame.focus, direct: true, limit: 100 });
    const searchRivers = asked.slice(beforeSearch).filter((c) => c.operation === "graph.river");
    expect(searchRivers).toHaveLength(0);

    // Navigating into a single-drive child of a multi-drive parent costs only 1 `graph.river` and
    // 0 `graph.find` calls (parent stone + children stay cached).
    const singleChild = agentsFrame.stones.find(
      (s) => s.role === "child" && atlas.drivesOf(s.node.id).length === 1,
    );
    expect(singleChild).toBeDefined();
    rev = 3;
    const beforeSingle = asked.length;
    await atlas.river({ ...ASK, focus: singleChild?.node.id ?? null });
    const singleCalls = asked.slice(beforeSingle);
    expect(singleCalls.filter((c) => c.operation === "graph.river")).toHaveLength(1);
    expect(singleCalls.filter((c) => c.operation === "graph.find")).toHaveLength(0);
  });

  it("shares per-drive graph.vocabulary across tags and Alt+K and issues zero graph.cypher calls on open", async () => {
    const asked: string[] = [];
    const call = async (operation: string, input: unknown) => {
      asked.push(operation);
      if (operation === "graph.vocabulary") {
        const { domain } = (input as { target: { domain: string } }).target;
        return {
          ok: true,
          domain,
          revision: "1",
          kinds: [{ name: "Resource", label: "file", count: 5 }],
          relations: [{ name: "contains", label: "contains", count: 5 }],
          joins: [],
          properties: [
            {
              key: "priority",
              label: "priority",
              kinds: ["Resource"],
              relations: [],
              value: "text",
              count: 5,
              samples: ["'normal'"],
            },
            {
              key: "`keeper:priority`",
              label: "priority",
              kinds: ["Resource"],
              relations: [],
              value: "number",
              count: 2,
              samples: ["20"],
            },
          ],
          tags: [{ text: "work", count: 2 }],
          functions: [],
        };
      }
      if (operation === "graph.cypher") {
        throw new Error("graph.cypher should not be called for priority vs keeper:priority");
      }
      return operation === "graph.river"
        ? riverFrame(input as GraphRiverInput)
        : findNodes(input as GraphFindInput);
    };
    const atlas = new Atlas({ call } as unknown as Pick<CoreClient, "call">, RIVER_DRIVES);
    const where: AskedWhere = { drives: null, hidden: [], under: null };

    // First Alt+K open reads each drive's vocabulary once and never calls `graph.cypher`.
    const first = await atlas.vocabulary(where);
    expect(first.properties.map((p) => p.key)).toEqual(["priority", "`keeper:priority`"]);
    expect(asked.filter((op) => op === "graph.vocabulary")).toHaveLength(3);
    expect(asked.filter((op) => op === "graph.cypher")).toHaveLength(0);

    // Reopening Alt+K and opening the tag filter both hit cache with 0 extra IPC calls.
    const second = await atlas.vocabulary(where);
    expect(second).toBe(first);
    const tags = await atlas.tags([]);
    expect(tags).toEqual([{ text: "work", count: 6 }]);
    expect(asked.filter((op) => op === "graph.vocabulary")).toHaveLength(3);
    expect(asked.filter((op) => op === "graph.cypher")).toHaveLength(0);

    // Forgetting one drive refreshes only that drive.
    atlas.forget(TEAM_DOMAIN);
    await atlas.vocabulary(where);
    expect(asked.filter((op) => op === "graph.vocabulary")).toHaveLength(4);
  });

  it("pins known.revision while watched, flushes pre-watch cache on setWatched(true), and never caches partial vocabulary failures", async () => {
    let rev = 1;
    let failTeamVocab = true;
    const asked: { operation: string; domain: string }[] = [];
    const call = async (operation: string, input: unknown) => {
      const domain = (input as { target: { domain: string } }).target.domain;
      asked.push({ operation, domain });
      if (operation === "graph.vocabulary") {
        if (domain === TEAM_DOMAIN.domain && failTeamVocab) {
          throw new Error("transient storage error");
        }
        return {
          ok: true,
          domain,
          revision: String(rev),
          kinds: [{ name: "Resource", label: "file", count: 5 }],
          relations: [],
          joins: [],
          properties: [],
          tags: [{ text: domain, count: 1 }],
          functions: [],
        };
      }
      if (operation === "graph.river") {
        return { ...riverFrame(input as GraphRiverInput), revision: String(rev) };
      }
      return { ...findNodes(input as GraphFindInput), revision: String(rev) };
    };
    const atlas = new Atlas({ call } as unknown as Pick<CoreClient, "call">, RIVER_DRIVES);

    // Pre-watch read caches rev "1". Enabling watch flushes pre-watch entries so a mutation
    // between the initial read and watch startup cannot stay stranded.
    await atlas.river(ASK);
    const beforeWatch = asked.length;
    for (const drive of RIVER_DRIVES) atlas.setWatched(drive, true);
    rev = 2;
    const postWatchRoot = await atlas.river(ASK);
    expect(asked.length).toBeGreaterThan(beforeWatch);
    expect(postWatchRoot.revisions[driveKey(RIVER_DOMAIN)]).toBe("2");

    // While watched, an unrelated revision bump ("3") keeps known.revision pinned at "2" so a
    // watch tick for "3" never sees `event.revision === read` and drops invalidation.
    rev = 3;
    const agents = postWatchRoot.stones.find(
      (s) => s.role === "child" && s.node.title === "Agents",
    );
    const agentsFrame = await atlas.river({ ...ASK, focus: agents?.node.id ?? null });
    expect(agentsFrame.revisions[driveKey(RIVER_DOMAIN)]).toBe("2");

    // Partial vocabulary failure (one drive fails) must not be cached on the merged entry.
    vi.spyOn(console, "error").mockImplementation(() => {});
    const where: AskedWhere = { drives: null, hidden: [], under: null };
    const partial = await atlas.vocabulary(where);
    expect(partial.tags.map((t) => t.text)).not.toContain(TEAM_DOMAIN.domain);
    failTeamVocab = false;
    const recovered = await atlas.vocabulary(where);
    expect(recovered.tags.map((t) => t.text)).toContain(TEAM_DOMAIN.domain);
  });

  it("preserves absent/unreadable state when setWatched(true) resolves concurrently with or after a failed river() read", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const teamKey = driveKey(TEAM_DOMAIN);

    // 1. Concurrent case: TEAM_DOMAIN fails and is already recorded in `absent` while RIVER_DOMAIN
    //    is still in flight; `setWatched(true)` resolving mid-flight must preserve `absent`/`failed`.
    let releaseHealthy = () => {};
    const holdHealthy = new Promise<void>((resolve) => {
      releaseHealthy = resolve;
    });
    const concurrentCall = async (operation: string, input: unknown) => {
      const { domain } = (input as GraphRiverInput).target;
      if (domain === TEAM_DOMAIN.domain) {
        throw {
          code: "UNAVAILABLE",
          reason: "storage_unavailable",
          message: "no",
          retryable: true,
        };
      }
      if (operation === "graph.river") {
        await holdHealthy;
        return riverFrame(input as GraphRiverInput);
      }
      return findNodes(input as GraphFindInput);
    };
    const atlas = new Atlas({ call: concurrentCall } as unknown as Pick<CoreClient, "call">, [
      RIVER_DOMAIN,
      TEAM_DOMAIN,
    ]);

    const pending = atlas.river(ASK);
    await vi.waitFor(() => expect(atlas.absent.has(teamKey)).toBe(true));
    atlas.setWatched(TEAM_DOMAIN, true);
    atlas.setWatched(RIVER_DOMAIN, true);
    expect(atlas.absent.has(teamKey)).toBe(true);
    releaseHealthy();

    const frame = await pending;
    expect(frame.failed).toEqual([TEAM_DOMAIN.domain]);
    expect(atlas.absent.has(teamKey)).toBe(true);

    // 2. Post-river() case on a fresh Atlas (storage_unavailable): `setWatched(true)` after
    //    `river()` completes must preserve `absent` and not re-query TEAM_DOMAIN.
    let storageCalls = 0;
    const postCall = async (operation: string, input: unknown) => {
      const { domain } = (input as GraphRiverInput).target;
      if (domain === TEAM_DOMAIN.domain) {
        storageCalls += 1;
        throw {
          code: "UNAVAILABLE",
          reason: "storage_unavailable",
          message: "no",
          retryable: true,
        };
      }
      return operation === "graph.river"
        ? riverFrame(input as GraphRiverInput)
        : findNodes(input as GraphFindInput);
    };
    const atlas2 = new Atlas({ call: postCall } as unknown as Pick<CoreClient, "call">, [
      RIVER_DOMAIN,
      TEAM_DOMAIN,
    ]);
    const initial2 = await atlas2.river(ASK);
    expect(initial2.failed).toEqual([TEAM_DOMAIN.domain]);
    expect(atlas2.absent.has(teamKey)).toBe(true);
    expect(storageCalls).toBe(1);
    atlas2.setWatched(TEAM_DOMAIN, true);
    expect(atlas2.absent.has(teamKey)).toBe(true);
    const next2 = await atlas2.river(ASK);
    expect(next2.failed).toEqual([TEAM_DOMAIN.domain]);
    expect(storageCalls).toBe(1);

    // 3. Missing-graph drive (`graph_unavailable`): `setWatched(true)` preserves `missing` and
    //    keeps `failed` empty without re-querying TEAM_DOMAIN.
    let missingCalls = 0;
    const missingCall = async (operation: string, input: unknown) => {
      const { domain } = (input as GraphRiverInput).target;
      if (domain === TEAM_DOMAIN.domain) {
        missingCalls += 1;
        throw {
          code: "UNAVAILABLE",
          reason: "graph_unavailable",
          message: "no",
          retryable: true,
        };
      }
      return operation === "graph.river"
        ? riverFrame(input as GraphRiverInput)
        : findNodes(input as GraphFindInput);
    };
    const atlas3 = new Atlas({ call: missingCall } as unknown as Pick<CoreClient, "call">, [
      RIVER_DOMAIN,
      TEAM_DOMAIN,
    ]);
    const initial3 = await atlas3.river(ASK);
    expect(initial3.failed).toEqual([]);
    expect(atlas3.missing.map((d) => d.domain)).toEqual([TEAM_DOMAIN.domain]);
    expect(missingCalls).toBe(1);
    atlas3.setWatched(TEAM_DOMAIN, true);
    expect(atlas3.missing.map((d) => d.domain)).toEqual([TEAM_DOMAIN.domain]);
    const next3 = await atlas3.river(ASK);
    expect(next3.failed).toEqual([]);
    expect(missingCalls).toBe(1);
  });
});
