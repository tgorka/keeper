/** How old a thing is, said short, and how tall the rows of a stone stand (E06-REQ-10). */
import { describe, expect, it } from "vitest";
import type { PlaceRow } from "./contract";
import { rowHeight, rowLines, shortAge } from "./place-row";

const at = (iso: string) => new Date(iso).getTime();
/** Local time, as a person reads it: no zone. */
const NOW = at("2026-12-22T13:00:00");

describe("shortAge", () => {
  it.each([
    ["2026-12-22T12:59:30", "now"],
    ["2026-12-22T12:58:00", "2 min"],
    ["2026-12-22T12:00:01", "59 min"],
    ["2026-12-22T12:00:00", "1 h"],
    ["2026-12-22T00:30:00", "12 h"],
    ["2026-12-21T23:30:00", "yesterday"],
    ["2026-12-21T00:10:00", "yesterday"],
    ["2026-12-20T23:59:00", "2 days"],
    ["2026-12-16T09:00:00", "6 days"],
    ["2026-12-15T23:00:00", "15 Dec"],
    ["2025-12-23T23:00:00", "23 Dec 2025"],
  ])("says %s as %s", (then, said) => {
    expect(shortAge(at(then), NOW)).toBe(said);
  });

  it("keeps the evening in hours just after midnight", () => {
    expect(shortAge(at("2026-12-21T22:00:00"), at("2026-12-22T01:00:00"))).toBe("3 h");
  });

  it("is now for a clock that runs ahead, and silent for what is no time", () => {
    expect(shortAge(NOW + 3_600_000, NOW)).toBe("now");
    for (const none of [null, undefined, Number.NaN, 0, -5, 9e15]) {
      expect(shortAge(none, NOW)).toBeNull();
    }
  });
});

describe("the rows' height", () => {
  const row = (detail?: string): PlaceRow => ({ id: detail ?? "none", title: "A", detail });

  it("is one line while every detail is short, and two for all once one is not", () => {
    expect(rowLines([row("48 min"), row(), row("6.2 of 16 GB")], 551)).toBe(1);
    expect(rowLines([row("48 min"), row("Changed here and on another device.")], 551)).toBe(2);
    // On a narrow stone it would leave the title nothing: it stands under it.
    expect(rowLines([row("48 min"), row("Just saved · 48 min")], 551)).toBe(1);
    expect(rowLines([row("48 min"), row("Just saved · 48 min")], 305)).toBe(2);
    expect(rowLines([row("48 min"), row("57 sec"), row("1 h 12 min")], 305)).toBe(1);
    expect(rowHeight(2, 615)).toBeGreaterThan(rowHeight(1, 615));
  });

  it("stays a height a finger can press and a rock can hold", () => {
    for (const lines of [1, 2] as const) {
      expect(rowHeight(lines, 200)).toBeGreaterThanOrEqual(38);
      expect(rowHeight(lines, 2000)).toBeLessThanOrEqual(64);
    }
  });
});
