import { describe, expect, it, vi } from "vitest";
import { driveKey } from "../atlas";
import { NO_QUESTION } from "../search-question";
import type { HistoryDoc, HistoryVisit } from "./contract";
import { type HistoryPlaceInput, historyPlace } from "./history-place";
import { type HistoryRowsInput, historyRows } from "./history-rows";

const TODAY = new Date(2026, 11, 25).getTime();
const at = (day: number, hour: number, minute = 0, year = 2026) =>
  new Date(year, 11, day, hour, minute).getTime();
const node = (title: string, atMs: number, folder = true): HistoryVisit => ({
  what: { kind: "node", link: `keeper://d/a.example/node/${title}`, folder },
  title,
  atMs,
});

function rowsOf(visits: HistoryVisit[], how: Partial<HistoryRowsInput> = {}) {
  return historyRows({
    visits,
    today: TODAY,
    driveOf: () => ({ domain: "a.example", server: "https://hq.example" }),
    placeIcon: (id) => (id === "messages" ? "mail" : undefined),
    go: () => {},
    remove: async () => {},
    ...how,
  });
}

function placeOf(doc: HistoryDoc | null, how: Partial<HistoryPlaceInput> = {}) {
  const rows = rowsOf(doc?.visits ?? []);
  return historyPlace({ doc, rows, change: async () => {}, empty: async () => null, ...how });
}

describe("historyRows", () => {
  it("groups the visits by day, the newest first (E02-REQ-19)", () => {
    const rows = rowsOf([
      node("Notes", at(25, 14, 5)),
      node("plan.md", at(25, 9, 7), false),
      node("Work", at(24, 23, 59)),
      node("Harbor", at(23, 8)),
      node("Old", at(31, 8, 0, 2025)),
    ]);
    expect(rows.map(({ title, detail, inset = false }) => [title, detail, inset])).toEqual([
      ["Today", "2 visits", false],
      ["Notes", "Folder · 14:05", true],
      ["plan.md", "File · 09:07", true],
      ["Yesterday", "1 visit", false],
      ["Work", "Folder · 23:59", true],
      ["Wednesday 23 December", "1 visit", false],
      ["Harbor", "Folder · 08:00", true],
      ["Wednesday 31 December 2025", "1 visit", false],
      ["Old", "Folder · 08:00", true],
    ]);
    expect(rows[1].drive?.domain).toBe("a.example");
    expect(new Set(rows.map(({ id }) => id)).size).toBe(rows.length);
  });

  it("says what a feature and a search are, and whose drive was asked", () => {
    const drive = { server: "https://hq.example", domain: "b.example" };
    const question = { ...NO_QUESTION, text: "harbor", drives: [driveKey(drive as never)] };
    const rows = rowsOf([
      { what: { kind: "place", id: "messages" }, title: "Messages", atMs: at(25, 3) },
      { what: { kind: "place", id: "gone" }, title: "Gone", atMs: at(25, 2) },
      { what: { kind: "search", question }, title: "“harbor”", atMs: at(25, 1) },
    ]);
    expect(rows.slice(1).map(({ icon, detail, drive }) => [icon, detail, drive?.domain])).toEqual([
      ["mail", "Feature · 03:00", undefined],
      ["pin", "Feature · 02:00", undefined],
      ["search", "Search · 01:00", "b.example"],
    ]);
    // A feature it lists is not one that somebody reads now (`showing`).
    expect(rows.some(({ target }) => target?.to === "place")).toBe(false);
  });

  it("knows a row again once its visit is the newest anew", () => {
    const before = [node("Notes", at(25, 9)), node("Work", at(24, 9)), node("Notes", at(23, 9))];
    const ids = (visits: HistoryVisit[]) =>
      rowsOf(visits).flatMap(({ id, inset }) => (inset ? [id] : []));
    const [newest, work, oldest] = ids(before);
    // Gone to from here, the newest is one visit still, and later.
    expect(ids([node("Notes", at(25, 10)), ...before.slice(1)])).toEqual([newest, work, oldest]);
    expect(ids([node("Work", at(25, 10)), ...before]).slice(1)).toEqual([newest, work, oldest]);
  });

  it("leads to a visit through its row, and takes one out", async () => {
    const go = vi.fn();
    const remove = vi.fn(async () => {});
    const visit = node("Notes", at(25, 14));
    const [, row] = rowsOf([visit], { go, remove });
    if (row.target?.to === "elsewhere") row.target.run();
    expect(go).toHaveBeenCalledExactlyOnceWith(visit, row.id);
    await row.acts?.[0].run();
    expect(remove).toHaveBeenCalledExactlyOnceWith(visit.atMs);
  });
});

describe("historyPlace", () => {
  it("says that it is not read yet, and offers nothing meanwhile", () => {
    const { reading, face } = placeOf(null);
    expect(reading).toMatchObject({ text: "Not read yet", unknown: "yet" });
    expect(face).toMatchObject({ empty: "The history is not read yet.", acts: [] });
    expect(face.settings).toBeUndefined();
  });

  it("counts its visits, and can be emptied while it has any", () => {
    const kept = placeOf({ off: false, visits: [node("Notes", at(25, 14))] });
    expect(kept.reading.text).toBe("1 visit");
    expect(kept.face.acts.map(({ label }) => label)).toEqual(["Empty the history"]);
    expect(kept.face.note).toBe("Turning it off empties the history.");
    expect(placeOf({ off: false, visits: [] }).face.acts).toEqual([]);
  });

  it("is turned off and on by a switch of this device (E02-REQ-20)", async () => {
    const change = vi.fn(async () => {});
    const [on] = placeOf({ off: false, visits: [] }, { change }).face.settings ?? [];
    expect(on).toMatchObject({ label: "Remember where I was", value: "On", layer: "this device" });
    if (on.control?.kind === "switch") await on.control.turn(false);
    expect(change).toHaveBeenLastCalledWith({ kind: "turn", off: true });
    const off = placeOf({ off: true, visits: [] }, { change });
    expect(off.reading.text).toBe("Off");
    expect(off.face.empty).toBe("The history is off. Where you go is not kept.");
  });
});
