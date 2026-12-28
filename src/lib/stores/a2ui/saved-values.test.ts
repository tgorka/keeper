import { describe, expect, it } from "vitest";
import {
  differencesOf,
  VALUES_SHOWN,
  valueHeading,
  valuesOf,
  valueText,
} from "@/lib/stores/a2ui/saved-values";

const saved = {
  day: "18 June",
  birds: [
    { name: "Little egret", count: 4 },
    { name: "Grey heron", count: 2 },
  ],
  tides: [3, 5],
  "a/b": true,
  old: "gone",
};
const now = {
  ...saved,
  birds: [{ name: "Little egret", count: 7 }, saved.birds[1], { name: "Teal", count: 1 }],
  old: undefined,
};

describe("the values of a saved state (D-125)", () => {
  it("names an item of a list by the name it gives itself, else by its place", () => {
    expect(valueHeading(saved, ["birds", "0", "count"])).toBe("Little egret › count");
    expect(valueHeading(saved, ["tides", "1"])).toBe("tides › 2");
    expect(valueHeading({ fieldNote_two: 1 }, ["fieldNote_two"])).toBe("field Note two");
    expect(valueHeading(saved, [])).toBe("The whole state");
  });

  it("shows both sides of what Rust says differs", () => {
    const rows = differencesOf(
      [
        { path: "/state/birds/0/count", change: "changed" },
        { path: "/state/birds/2", change: "added" },
        { path: "/state/old", change: "removed" },
        { path: "/state/a~1b", change: "changed" },
      ],
      saved,
      { ...now, "a/b": false },
    );
    expect(rows.map(({ heading, saved: was, now: is }) => [heading, was, is])).toEqual([
      ["Little egret › count", "4", "7"],
      ["Teal", null, "2 values"],
      ["old", "gone", null],
      ["a/b", "yes", "no"],
    ]);
  });

  it("lists each leaf once, an item's name as the heading of its others", () => {
    const { rows, more } = valuesOf(saved);
    expect(rows.map(({ heading, saved: value }) => `${heading}: ${value}`)).toEqual([
      "day: 18 June",
      "Little egret › count: 4",
      "Grey heron › count: 2",
      "tides › 1: 3",
      "tides › 2: 5",
      "a/b: yes",
      "old: gone",
    ]);
    expect(more).toBe(0);
  });

  it("counts what it does not show, and cuts a long text", () => {
    const { rows, more } = valuesOf({ many: Array.from({ length: VALUES_SHOWN + 7 }, () => 1) });
    expect([rows.length, more]).toEqual([VALUES_SHOWN, 7]);
    expect([...(valueText("🐦".repeat(500)) ?? "")].length).toBe(160);
    expect([valueText(null), valueText(" "), valueText([]), valueText({ a: 1 })]).toEqual([
      null,
      "empty",
      "0 items",
      "1 value",
    ]);
  });
});
