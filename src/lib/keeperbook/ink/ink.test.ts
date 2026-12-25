import { describe, expect, it } from "vitest";
import { INKS, type StrokeElement } from "../types";
import { curveThrough, type InkPoint } from "./curve";
import { finishStroke, OPEN_END, pushSample, type Sample, wetLine } from "./finish";
import { type Point, pointToSegment, segmentToSegment } from "./geometry";
import { GridIndex } from "./grid-index";
import { cutLine, mostlyInside, touches } from "./hit";
import { newElementId } from "./id";
import { outline, type PathSink } from "./outline";
import { recognise } from "./recognise";
import { strokeShape } from "./stroke-shape";

function random(seed: number): () => number {
  let state = seed;
  return () => {
    state = (state * 16807) % 2147483647;
    return state / 2147483647;
  };
}

/** A scrawl as a pen gives it: dense, trembling, with loops and quick corners. */
function scrawl(seed: number, count = 160): Sample[] {
  const next = random(seed);
  const samples: Sample[] = [];
  let x = 100;
  let y = 100;
  let way = next() * 6;
  for (let i = 0; i < count; i += 1) {
    way += (next() - 0.5) * 0.7;
    if (next() < 0.03) {
      way += Math.PI * 0.8;
    }
    const step = 0.4 + next() * 2.5;
    x += Math.cos(way) * step + (next() - 0.5) * 0.1;
    y += Math.sin(way) * step + (next() - 0.5) * 0.1;
    samples.push({ x, y, p: 0.2 + 0.6 * Math.abs(Math.sin(i / 25)) });
  }
  return samples;
}

function asStroke(samples: readonly Sample[], width: number, scale = 1): StrokeElement {
  const done = finishStroke(samples, { width, scale });
  if (!done) {
    throw new Error("no stroke");
  }
  return {
    type: "stroke",
    id: "a123456789",
    rev: 1,
    band: "b123456789",
    kind: "pen",
    ink: "ink",
    width,
    ...done,
  };
}

/** How far a point is from the line, and how much the nearest width there differs. */
function offLine(p: InkPoint, line: readonly InkPoint[]): { place: number; width: number } {
  let place = Number.POSITIVE_INFINITY;
  let width = Number.POSITIVE_INFINITY;
  for (let i = 1; i < line.length; i += 1) {
    const a = line[i - 1];
    const b = line[i];
    const off = pointToSegment(p.x, p.y, a.x, a.y, b.x, b.y);
    place = Math.min(place, off);
    if (off < 0.5) {
      const between = Math.min(Math.max(p.r, Math.min(a.r, b.r)), Math.max(a.r, b.r));
      width = Math.min(width, Math.abs(p.r - between));
    }
  }
  return { place, width };
}

/** Collects an outline as polygons, arcs cut into short chords. */
class Polygons implements PathSink {
  readonly all: Point[][] = [];
  private open: Point[] = [];
  moveTo(x: number, y: number) {
    this.open = [{ x, y }];
    this.all.push(this.open);
  }
  lineTo(x: number, y: number) {
    this.open.push({ x, y });
  }
  arc(x: number, y: number, r: number, from: number, to: number) {
    for (let i = 0; i <= 24; i += 1) {
      const a = from + ((to - from) * i) / 24;
      this.open.push({ x: x + Math.cos(a) * r, y: y + Math.sin(a) * r });
    }
  }
  closePath() {}

  /** Non-zero winding of all polygons around a place, as a canvas fills it. */
  winding(x: number, y: number): number {
    let turns = 0;
    for (const polygon of this.all) {
      for (let i = 0; i < polygon.length; i += 1) {
        const a = polygon[i];
        const b = polygon[(i + 1) % polygon.length];
        const left = (b.x - a.x) * (y - a.y) - (x - a.x) * (b.y - a.y);
        if (a.y <= y && b.y > y && left > 0) {
          turns += 1;
        } else if (a.y > y && b.y <= y && left < 0) {
          turns -= 1;
        }
      }
    }
    return turns;
  }
}

describe("a finished stroke", () => {
  it("lies on the wet line, in place and in width", () => {
    for (let seed = 1; seed < 40; seed += 1) {
      for (const scale of [0.5, 1, 3]) {
        const samples = scrawl(seed);
        const options = { width: 2.4, scale };
        const wet = wetLine(samples, options);
        const dry = asStroke(samples, 2.4, scale);
        const line = strokeShape(dry).line.map((p) => ({ ...p, x: p.x + dry.x, y: p.y + dry.y }));
        for (const p of wet) {
          const off = offLine(p, line);
          // Less than half a pixel on the screen it was written on: nothing jumps at pen up.
          expect(off.place * scale).toBeLessThan(0.5);
          expect(off.width * scale).toBeLessThan(0.4);
        }
      }
    }
  });

  it("is far smaller than what the pen gave and keeps both ends", () => {
    const samples = scrawl(7, 400);
    const dry = asStroke(samples, 2.4);
    expect(dry.points.length / 2).toBeLessThan(samples.length / 2);
    const n = dry.points.length;
    const last = samples[samples.length - 1];
    expect(dry.x + dry.points[n - 2] / 10).toBeCloseTo(last.x, 0);
    expect(dry.y + dry.points[n - 1] / 10).toBeCloseTo(last.y, 0);
    expect(dry.points.every(Number.isInteger)).toBe(true);
    expect(dry.points.slice(0, 2)).toEqual([0, 0]);
    expect(dry.pressure).toHaveLength(n / 2);
  });

  it("is a dot for a tap, and an even line has no pressure", () => {
    const dot = asStroke([{ x: 10, y: 20, p: 0.6 }], 3);
    expect(dot.points).toEqual([0, 0, 0, 0]);
    expect(dot.pressure?.[0]).toBeCloseTo(0.6, 5);
    expect(
      finishStroke(
        [
          { x: 0, y: 0, p: null },
          { x: 50, y: 0, p: null },
        ],
        { width: 3, scale: 1 },
      )?.pressure,
    ).toBeNull();
    expect(finishStroke([], { width: 3, scale: 1 })).toBeNull();
  });

  it("keeps the corner of a few quick mouse samples", () => {
    const dry = asStroke(
      [
        { x: 0, y: 0, p: null },
        { x: 40, y: 0, p: null },
        { x: 40, y: 40, p: null },
      ],
      2,
    );
    expect(dry.points).toHaveLength(6);
    // Within a pixel of where the mouse turned.
    expect(Math.hypot(dry.points[2] - 400, dry.points[3])).toBeLessThan(10);
    expect(dry.points.slice(4)).toEqual([400, 400]);
  });

  it("drawn piece by piece is the line drawn at once", () => {
    const samples = scrawl(11, 90);
    const options = { width: 2.4, scale: 1 };
    const whole = wetLine(samples, options);
    const parts = [wetLine(samples, options, 0, 30), wetLine(samples, options, 30, 89)];
    expect([...parts[0], ...parts[1].slice(1)]).toEqual(whole);
    // What was settled does not change when more samples come.
    const early = samples.slice(0, 60);
    expect(wetLine(early, options, 0, 59 - OPEN_END)).toEqual(
      wetLine(samples, options, 0, 59 - OPEN_END),
    );
  });

  it("takes a harder press of a standing pen without a new point", () => {
    const samples: Sample[] = [{ x: 1, y: 1, p: 0.1 }];
    expect(pushSample(samples, { x: 1.01, y: 1, p: 0.7 }, 1)).toBe(true);
    expect(pushSample(samples, { x: 1.01, y: 1, p: 0.2 }, 1)).toBe(false);
    expect(samples).toEqual([{ x: 1, y: 1, p: 0.7 }]);
  });
});

describe("the outline", () => {
  it("covers its centre line everywhere: no gap at a sharp turn, no hole in a tight loop", () => {
    for (let seed = 1; seed < 60; seed += 1) {
      const line = wetLine(scrawl(seed, 120), { width: 8, scale: 1 });
      const sink = new Polygons();
      outline(sink, line);
      const next = random(seed + 500);
      for (const p of line) {
        // Any place inside the round tip at this point is ink.
        const a = next() * Math.PI * 2;
        const d = p.r * 0.93 * next();
        expect(sink.winding(p.x + Math.cos(a) * d, p.y + Math.sin(a) * d)).not.toBe(0);
      }
    }
  });

  it("does not reach further than the width allows", () => {
    const sink = new Polygons();
    outline(sink, [
      { x: 0, y: 0, r: 2 },
      { x: 50, y: 0, r: 2 },
      { x: 0, y: 1, r: 2 },
    ]);
    const xs = sink.all.flat().map((p) => p.x);
    expect(Math.max(...xs)).toBeLessThan(52.01);
    expect(Math.min(...xs)).toBeGreaterThan(-2.01);
  });

  it("draws a round dot for a single place", () => {
    const sink = new Polygons();
    outline(sink, [
      { x: 5, y: 5, r: 2 },
      { x: 5, y: 5, r: 3 },
    ]);
    expect(sink.winding(7.5, 5)).not.toBe(0);
    expect(sink.winding(8.5, 5)).toBe(0);
  });
});

it("a short piece does not bend the long straight one beside it", () => {
  const line = curveThrough(
    [
      { x: 0, y: 0, r: 1 },
      { x: 300, y: 0, r: 1 },
      { x: 304, y: 2, r: 1 },
    ],
    0.3,
  );
  for (const p of line.filter((q) => q.x <= 300)) {
    expect(Math.abs(p.y)).toBeLessThanOrEqual(0.301);
  }
});

describe("erasing and choosing", () => {
  const line: InkPoint[] = Array.from({ length: 11 }, (_, i) => ({ x: i * 10, y: 0, r: 1 }));

  it("cuts only what it touches and leaves both rests", () => {
    const rests = cutLine(line, { x: 50, y: -20 }, { x: 50, y: 20 }, 5);
    expect(rests).toHaveLength(2);
    const [a, b] = rests ?? [];
    expect(a[0].x).toBe(0);
    expect(a[a.length - 1].x).toBeCloseTo(44, 1);
    expect(b[0].x).toBeCloseTo(56, 1);
    expect(b[b.length - 1].x).toBe(100);
  });

  it("answers null when it touched nothing and nothing when all is gone", () => {
    expect(cutLine(line, { x: 50, y: 30 }, { x: 60, y: 30 }, 5)).toBeNull();
    expect(cutLine(line, { x: -10, y: 0 }, { x: 110, y: 0 }, 5)).toEqual([]);
    const dot = [line[0], line[0]];
    expect(cutLine(dot, { x: 2, y: 0 }, { x: 2, y: 0 }, 5)).toEqual([]);
  });

  it("never loses a rest, however often its cut end is touched again", () => {
    const next = random(77);
    for (let round = 0; round < 400; round += 1) {
      let rests: InkPoint[][] = [
        [
          { x: 0, y: 0, r: 1.2 },
          { x: 200, y: 0, r: 1.2 },
        ],
      ];
      const x = 60 + next() * 80;
      let y = -20;
      for (let i = 0; i < 12; i += 1) {
        const to = y + 40 / 12;
        rests = rests.flatMap((rest) => cutLine(rest, { x, y }, { x, y: to }, 10) ?? [rest]);
        // Saved points are whole tenths: a cut end lies a little inside or outside the edge.
        rests = rests.map((rest) => rest.map((p) => ({ ...p, x: Math.round(p.x * 10) / 10 })));
        y = to;
      }
      expect(rests).toHaveLength(2);
      expect(rests[0][0].x).toBe(0);
      expect(rests[1][rests[1].length - 1].x).toBe(200);
    }
  });

  it("hits a line crossed between two of its points", () => {
    const long: InkPoint[] = [
      { x: 0, y: 0, r: 1 },
      { x: 1000, y: 0, r: 1 },
    ];
    expect(touches(long, { x: 500, y: -50 }, { x: 500, y: 50 }, 0)).toBe(true);
    expect(touches(long, { x: 500, y: 3 }, { x: 600, y: 3 }, 1)).toBe(false);
    expect(segmentToSegment({ x: 0, y: 0 }, { x: 10, y: 0 }, { x: 5, y: 3 }, { x: 5, y: 9 })).toBe(
      3,
    );
  });

  it("takes into the loop what is mostly inside it", () => {
    const loop = [
      { x: -5, y: -5 },
      { x: 62, y: -5 },
      { x: 62, y: 5 },
      { x: -5, y: 5 },
    ];
    expect(mostlyInside(line, loop)).toBe(true);
    expect(
      mostlyInside(
        line,
        loop.map((p) => ({ x: p.x - 30, y: p.y })),
      ),
    ).toBe(false);
  });
});

it("the index finds exactly what a look at every box finds", () => {
  const next = random(99);
  const index = new GridIndex();
  const boxes = new Map<string, { x0: number; y0: number; x1: number; y1: number }>();
  for (let i = 0; i < 600; i += 1) {
    const x0 = next() * 1300 - 50;
    const y0 = next() * 4000 - 50;
    const size = next() < 0.02 ? 5000 : 60;
    const box = { x0, y0, x1: x0 + next() * size, y1: y0 + next() * size };
    index.set(`e${i}`, box);
    boxes.set(`e${i}`, box);
  }
  for (let i = 0; i < 100; i += 1) {
    index.delete(`e${i}`);
    boxes.delete(`e${i}`);
  }
  for (let i = 0; i < 60; i += 1) {
    const x0 = next() * 1200;
    const y0 = next() * 4000;
    const area = { x0, y0, x1: x0 + next() * 900, y1: y0 + next() * 900 };
    const expected = [...boxes].filter(
      ([, b]) => b.x0 <= area.x1 && area.x0 <= b.x1 && b.y0 <= area.y1 && area.y0 <= b.y1,
    );
    expect([...index.query(area)].sort()).toEqual(expected.map(([id]) => id).sort());
  }
});

describe("shapes", () => {
  const next = random(5);
  const shaky = (points: readonly Point[], by = 1.5): Point[] =>
    points.map((p) => ({ x: p.x + (next() - 0.5) * by, y: p.y + (next() - 0.5) * by }));
  const along = (corners: readonly Point[], step = 4): Point[] => {
    const out: Point[] = [];
    for (let i = 1; i < corners.length; i += 1) {
      const a = corners[i - 1];
      const b = corners[i];
      const n = Math.ceil(Math.hypot(b.x - a.x, b.y - a.y) / step);
      for (let k = 0; k < n; k += 1) {
        out.push({ x: a.x + ((b.x - a.x) * k) / n, y: a.y + ((b.y - a.y) * k) / n });
      }
    }
    out.push(corners[corners.length - 1]);
    return out;
  };
  const P = (x: number, y: number): Point => ({ x, y });

  it.each([
    ["line", along([P(0, 0), P(150, 60)])],
    ["rectangle", along([P(0, 0), P(160, 2), P(158, 90), P(2, 92), P(3, 4)])],
    ["triangle", along([P(80, 0), P(160, 120), P(0, 118), P(77, 4)])],
    ["triangle", along([P(120, 60), P(160, 120), P(0, 118), P(80, 0), P(116, 56)])],
    ["arrow", along([P(0, 0), P(150, 0), P(125, -18), P(150, 0), P(127, 19)])],
    [
      "ellipse",
      Array.from({ length: 80 }, (_, i) =>
        P(100 + 70 * Math.cos((i * 6.2) / 79), 80 + 45 * Math.sin((i * 6.2) / 79)),
      ),
    ],
  ] as const)("sees a %s in a shaky hand", (name, points) => {
    expect(recognise(shaky(points), 1)?.name).toBe(name);
  });

  it("leaves writing alone", () => {
    const letters: Record<string, Point[]> = {
      small: along([P(0, 0), P(20, 0), P(20, 20)]),
      wave: Array.from({ length: 80 }, (_, i) => P(i * 2, 25 * Math.sin(i / 6))),
      eight: Array.from({ length: 80 }, (_, i) =>
        P(60 * Math.sin((i * 6.28) / 79), 40 * Math.sin((i * 12.56) / 79)),
      ),
      corner: along([P(0, 0), P(80, 0), P(80, 80)]),
    };
    for (const [name, points] of Object.entries(letters)) {
      expect(recognise(shaky(points), 1), name).toBeNull();
    }
  });
});

it("gives ids the file format allows", () => {
  const ids = Array.from({ length: 200 }, newElementId);
  expect(new Set(ids).size).toBe(200);
  expect(ids.every((id) => /^[a-z][a-z0-9]{9}$/.test(id))).toBe(true);
  expect(INKS).not.toContain(ids[0]);
});
