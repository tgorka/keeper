import { describe, expect, it } from "vitest";
import {
  companionMachine,
  companionProject,
  companionThread,
  linkedThread,
} from "../../../../dev/companion-fixture";
import { manyThreads } from "../../../../dev/companion-inside-fixture";
import {
  counted,
  firstMet,
  matching,
  needingRows,
  once,
  pathTo,
  shortAge,
  snoozeChoices,
  tagsIn,
  threadTitle,
  treeOf,
} from "./list-state";

const GUIDE = companionProject("guide", "Field guide", "field-guide");
const PRINT = companionProject("print", "Druk i łamanie", "print", 5);
const READER = { id: "reader", name: "Reader" };
const rows = [
  companionThread("loose", { project: GUIDE }),
  companionThread("tiles", { project: GUIDE, group: READER, state: "working" }),
  companionThread("export", { project: GUIDE, group: READER, tags: ["maps"] }),
  companionThread("margins", { title: "Żółte marginesy", project: PRINT }),
];
const NO_FILTER = { query: "", states: [], tags: [] };

describe("the tree of projects", () => {
  it("has pinned projects first, the groups in each, and what is in none of them after", () => {
    const open = { ...firstMet(rows, {}), "project:env-fixture/print": true };
    expect(treeOf(rows, open).map(({ id, level }) => `${level} ${id}`)).toEqual([
      "1 project:env-fixture/print",
      "2 thread:env-fixture/margins",
      "1 project:env-fixture/guide",
      "2 group:env-fixture/guide:reader",
      "3 thread:env-fixture/tiles",
      "3 thread:env-fixture/export",
      "2 thread:env-fixture/loose",
    ]);
  });

  it("opens at first what something goes on in, and never decides that again", () => {
    const met = firstMet(rows, {});
    expect(met).toEqual({
      "project:env-fixture/print": false,
      "project:env-fixture/guide": true,
      "group:env-fixture/guide:reader": true,
    });
    const later = rows.map((row) => ({ ...row, state: "needs_you" as const }));
    expect(firstMet(later, met)).toEqual({});
  });

  it("knows the way to a conversation in a group", () => {
    expect(pathTo(rows[1])).toEqual([
      "project:env-fixture/guide",
      "group:env-fixture/guide:reader",
    ]);
  });
});

describe("search", () => {
  const found = (query: string) => matching(rows, { ...NO_FILTER, query }).map(({ id }) => id);

  it("finds every word in the title, the project, the group or a tag", () => {
    expect(found("field tiles")).toEqual(["tiles"]);
    expect(found("READER")).toEqual(["tiles", "export"]);
    expect(found("maps guide")).toEqual(["export"]);
    expect(found("nothing")).toEqual([]);
  });

  it("finds Polish letters written plainly, and plain ones written with them", () => {
    expect(found("zolte")).toEqual(["margins"]);
    expect(found("łamanie")).toEqual(["margins"]);
    expect(found("lamanie")).toEqual(["margins"]);
  });

  it("keeps to the states and tags that were chosen", () => {
    expect(matching(rows, { ...NO_FILTER, states: ["working"] }).map(({ id }) => id)).toEqual([
      "tiles",
    ]);
    expect(matching(rows, { ...NO_FILTER, tags: ["maps"] }).map(({ id }) => id)).toEqual([
      "export",
    ]);
  });
});

it("finds by a tag that was written with a space after it", () => {
  const own = [companionThread("a", { tags: ["maps "] }), companionThread("b", { tags: ["maps"] })];
  expect(tagsIn(own)).toEqual(["maps"]);
  expect(matching(own, { ...NO_FILTER, tags: ["maps"] })).toHaveLength(2);
});

it("asks for approvals before questions, and shows each conversation once", () => {
  const needs = [
    companionThread("ask", { state: "needs_you", needs: "question" }),
    companionThread("approve", { state: "needs_you", needs: "approval" }),
  ];
  expect(needingRows([...needs, ...rows]).map(({ id }) => id)).toEqual(["approve", "ask"]);
  expect(once(needs, needs)).toHaveLength(2);
});

describe("another machine's", () => {
  const birch = companionMachine("env-birch");
  const cedar = companionMachine("env-cedar", { state: "silent", heardAtMs: 5 });

  it("stand in a project of their own, though it is called and numbered the same", () => {
    const all = [rows[0], linkedThread(birch, "loose", { project: GUIDE })];
    const open = Object.fromEntries(Object.keys(firstMet(all, {})).map((id) => [id, true]));
    const items = treeOf(all, open);
    expect(items.map(({ id }) => id)).toEqual([
      "project:env-fixture/guide",
      "thread:env-fixture/loose",
      "project:env-birch/guide",
      "thread:env-birch/loose",
    ]);
    const titles = items.flatMap((item) => (item.kind === "project" ? [item.title] : []));
    expect(titles).toEqual(["Field guide", "Field guide · birch"]);
    expect(once(all, all)).toHaveLength(2);
  });

  it("are found by the machine's name", () => {
    const all = [...rows, linkedThread(birch, "pears", { title: "Pear trees" })];
    expect(matching(all, { ...NO_FILTER, query: "Birch" }).map(({ id }) => id)).toEqual(["pears"]);
  });

  it("come after what needs the person now, where they are of an older list, and are not counted with it", () => {
    const needs = needingRows([
      linkedThread(cedar, "old", { state: "needs_you", needs: "approval" }),
      linkedThread(birch, "now", { state: "needs_you" }),
      companionThread("ask", { state: "needs_you", needs: "question" }),
    ]);
    expect(needs.map(({ id }) => id)).toEqual(["now", "ask", "old"]);
    expect(counted(needs)).toEqual({ now: 2, older: 1 });
  });
});

it("draws what hides in a title instead of obeying it", () => {
  const hostile = manyThreads(0).find(({ id }) => id === "t-hostile");
  const title = hostile === undefined ? "" : threadTitle(hostile);
  expect(title).toContain("<b>bold</b>");
  expect(title).not.toMatch(/[\p{Cc}\p{Cf}]/u);
});

it("says an age in the room there is", () => {
  const now = 100 * 24 * 3_600_000;
  const ago = (minutes: number) => shortAge(now - minutes * 60_000, now);
  expect([ago(0), ago(8), ago(125), ago(3 * 1440), ago(40 * 1440), ago(-5)]).toEqual([
    "now",
    "8m",
    "2h",
    "3d",
    "5w",
    "now",
  ]);
});

it("offers no Monday twice on a Sunday", () => {
  const sunday = new Date(2026, 11, 27, 15).getTime();
  expect(snoozeChoices(sunday).map(({ id }) => id)).toEqual(["hours", "tomorrow"]);
  const saturday = snoozeChoices(new Date(2026, 11, 26, 15).getTime());
  expect(saturday.map(({ untilMs }) => new Date(untilMs).getDay())).toEqual([6, 0, 1]);
});
