import { describe, expect, it } from "vitest";
import { newPageText, writeElement } from "./format";
import { letter, randomFrom } from "./page-model-harness";
import {
  decodePath,
  decodePressure,
  encodePath,
  encodePressure,
  smoothAndThin,
} from "./stroke-codec";
import type { StrokeElement } from "./types";

/** Distance of a point from a chain of lines. */
function away(x: number, y: number, line: readonly number[]): number {
  let best = Number.POSITIVE_INFINITY;
  for (let i = 0; i + 3 < line.length; i += 2) {
    const bx = line[i + 2] - line[i];
    const by = line[i + 3] - line[i + 1];
    const length = bx * bx + by * by;
    const t = length === 0 ? 0 : ((x - line[i]) * bx + (y - line[i + 1]) * by) / length;
    const at = Math.min(1, Math.max(0, t));
    best = Math.min(best, Math.hypot(x - line[i] - at * bx, y - line[i + 1] - at * by));
  }
  return best;
}

describe("a stroke as text", () => {
  it("comes back exactly", () => {
    const random = randomFrom(7);
    for (let n = 0; n < 500; n += 1) {
      const points = Array.from({ length: 2 + 2 * Math.floor(random() * 20) }, () =>
        Math.floor(random() * 4000 - 2000),
      );
      expect(decodePath(encodePath(points))).toEqual(points);
    }
  });

  it("is short, and a tap is a dot a browser draws", () => {
    expect(encodePath([4, 2, 16, 10, 25, 7])).toBe("m4 2 12 8 9-3");
    expect(encodePath([4, 2])).toBe("m4 2h0");
    expect(decodePath("m4 2h0")).toEqual([4, 2]);
    expect(decodePath("m")).toBeNull();
  });

  it("keeps pressure to one part in 61, and fills in what a merge left out", () => {
    const values = [0, 0.25, 0.5, 1, 7, Number.NaN];
    const back = decodePressure(encodePressure(values), values.length);
    [0, 0.25, 0.5, 1, 1, 0.5].forEach((value, i) => {
      expect(Math.abs(back[i] - value)).toBeLessThan(0.01);
    });
    expect(decodePressure("Z", 3)).toEqual([1, 1, 1]);
    expect(decodePressure("ZZZZ", 2)).toHaveLength(2);
  });
});

describe("smoothAndThin", () => {
  it("stays within twice the tolerance of the pen's way and keeps both ends", () => {
    const random = randomFrom(11);
    for (let n = 0; n < 60; n += 1) {
      const raw = letter(random, 20);
      const thin = smoothAndThin(raw.points, raw.pressure, 0.2);
      expect(thin.pressure).toHaveLength(thin.points.length / 2);
      expect(thin.points.length).toBeLessThan(raw.points.length / 2);
      expect(thin.points.slice(0, 2)).toEqual(raw.points.slice(0, 2).map(Math.round));
      expect(thin.points.slice(-2)).toEqual(raw.points.slice(-2).map(Math.round));
      for (let i = 0; i < raw.points.length; i += 2) {
        // Tenths: 0.4 units, and one for rounding.
        expect(away(raw.points[i], raw.points[i + 1], thin.points)).toBeLessThan(5);
      }
    }
  });

  it("keeps a change of pressure on a straight line", () => {
    const points = Array.from({ length: 82 }, (_, i) => (i % 2 === 0 ? i * 10 : 0));
    const pressure = Array.from({ length: 41 }, (_, i) => (i < 20 ? 0.2 : 0.9));
    expect(smoothAndThin(points, null).points).toEqual([0, 0, 800, 0]);
    const thin = smoothAndThin(points, pressure);
    expect(thin.points.length).toBeGreaterThan(4);
    expect(thin.pressure?.[0]).toBeCloseTo(0.2);
    expect(thin.pressure?.slice(-1)[0]).toBeCloseTo(0.9);
  });

  it("copes with a tap, a pen that rests, and nothing", () => {
    expect(smoothAndThin([3, 4], [0.5]).points).toEqual([3, 4]);
    expect(smoothAndThin([3, 4, 3, 4, 3, 4], null).points).toEqual([3, 4, 3, 4]);
    expect(smoothAndThin([], null).points).toEqual([]);
  });

  it("writes 1,800 letter-sized strokes well below the live limit", () => {
    const random = randomFrom(3);
    let bytes = newPageText({ title: "Full" }).length;
    let shell = 0;
    for (let n = 0; n < 1800; n += 1) {
      const raw = letter(random, 16);
      const thin = smoothAndThin(raw.points, raw.pressure);
      const stroke: StrokeElement = {
        type: "stroke",
        id: "a123456789",
        rev: 1,
        band: "",
        x: 400 + random() * 700,
        y: random() * 40,
        kind: "pen",
        ink: "ink",
        width: 2.4,
        points: thin.points,
        pressure: thin.pressure,
      };
      const line = writeElement(stroke);
      bytes += line.length;
      shell += line.length - (/ d="([^"]*)"/.exec(line)?.[1].length ?? 0) - thin.points.length / 2;
    }
    console.info(`full page ${bytes} bytes, fixed part of a line ${(shell / 1800).toFixed(1)}`);
    expect(shell / 1800).toBeLessThan(100);
    expect(bytes).toBeLessThan(350 * 1024);
  });
});
