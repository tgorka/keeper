/**
 * Made-up pages that look written by hand, for the preview: each letter is a few points of a pen, drawn through with a hand
 * that is not quite steady. Nobody wrote them, and no font is in them.
 */
import {
  BAND_HEIGHT,
  type InkName,
  type PageDoc,
  type StrokeElement,
} from "@/lib/keeperbook/types";

type Point = readonly [x: number, y: number];

/** Letters on a line at 0, small ones 10 high, tall ones 20: strokes apart by `|`, the last number is how far the hand moves on. */
const LETTERS: Readonly<Record<string, readonly [string, number]>> = {
  a: ["9,9 6,10 2,8 1,4 3,0 6,1 9,6 9,9 8.6,3 10,0 12,1", 12],
  b: ["1,20 1,10 1,1 4,0 8,2 9,6 6,10 1,7", 11],
  c: ["9,8 6,10 2,8 1,4 3,0 7,0 10,2", 11],
  d: ["9,9 6,10 2,8 1,4 3,0 7,2 9,8 10,20 9,8 9,2 11,0", 12],
  e: ["1,5 5,5 9,7 7,10 3,9 1,5 2,1 6,0 10,2", 11],
  f: ["9,19 6,20 4,16 3,8 2,-5|0,10 8,11", 9],
  g: ["9,9 6,10 2,8 1,4 3,1 7,3 9,9 9,0 7,-7 3,-8 0,-5", 12],
  h: ["1,20 1,10 1,0 2,6 6,10 8,8 8,0 10,0", 11],
  i: ["2,10 2,3 3,0 5,1|3,14 3.5,14.6", 6],
  k: ["1,20 1,0|8,10 1,4 4,5 9,0", 10],
  l: ["2,20 1.6,8 2,1 4,0 5,1", 6],
  m: ["1,10 1,0 2,7 5,10 6.5,7 6.5,0 7.5,7 10.5,10 12.5,7 12.5,0 14,0", 15],
  n: ["1,10 1,0 2,7 6,10 8,7 8,0 10,0", 11],
  o: ["6,10 2,8 1,4 3,0 7,0 9,5 7,9 5,10", 11],
  p: ["1,10 1,-8|1,7 5,10 9,7 7,1 3,0 1,3", 11],
  r: ["1,10 1,0 2,6 5,10 8,9", 9],
  s: ["8,9 4,10 2,8 5,5 8,3 5,0 1,1", 10],
  t: ["4,17 3,6 4,0 7,1|0,11 8,12", 9],
  u: ["1,10 1,3 4,0 8,3 9,10 8.6,2 11,0", 12],
  v: ["1,10 4,0 8,10", 10],
  w: ["1,10 3,0 6,8 9,0 12,10", 14],
  y: ["1,10 2,4 5,2 8,5 9,10 8,-2 5,-8 1,-6", 11],
  C: ["11,17 6,20 2,14 1,6 5,0 11,3", 13],
  F: ["1,0 2,20 11,20|1.5,11 9,11", 12],
  L: ["2,20 1,0 10,1", 12],
  N: ["1,0 2,20 10,0 11,20", 14],
  T: ["0,20 12,20|6,20 5,0", 13],
  W: ["1,20 4,0 8,14 11,0 15,20", 17],
  "0": ["5,20 1,12 2,2 6,0 9,8 8,17 5,20", 11],
  "1": ["2,15 5,20 4,0", 8],
  "3": ["1,18 6,20 8,16 4,11 8,7 7,1 1,1", 11],
  "4": ["6,20 1,7 10,7|8,12 7,0", 12],
  "6": ["8,19 3,12 1,5 4,0 8,2 8,8 4,10 1,6", 11],
  "8": ["8,17 4,20 2,16 8,6 5,0 1,4 7,14 8,17", 11],
  ":": ["2,8 2.4,8.5|2,1 2.4,1.5", 6],
  ",": ["2,1 1,-4", 5],
  ".": ["2,0.4 2.5,0.8", 5],
  "!": ["3,20 2,6|2,1 2.4,1.5", 6],
  "?": ["1,16 4,20 8,17 5,11 4,6|4,1 4.4,1.5", 10],
};

/** The same unsteadiness at every load. */
function hand(seed: number) {
  let state = seed;
  return (most: number): number => {
    state = (state * 1103515245 + 12345) % 2147483648;
    return (state / 2147483648 - 0.5) * 2 * most;
  };
}

/** Points through `corners` as a pen goes: round the corners, not through them in straight lines. */
function flow(corners: readonly Point[], steps = 5): Point[] {
  const at = (i: number) => corners[Math.max(0, Math.min(corners.length - 1, i))];
  const out: Point[] = [];
  for (let i = 0; i < corners.length - 1; i += 1) {
    const [a, b, c, d] = [at(i - 1), at(i), at(i + 1), at(i + 2)];
    for (let step = 0; step < steps; step += 1) {
      const t = step / steps;
      const along = (k: 0 | 1) =>
        0.5 *
        (2 * b[k] +
          (c[k] - a[k]) * t +
          (2 * a[k] - 5 * b[k] + 4 * c[k] - d[k]) * t * t +
          (3 * b[k] - a[k] - 3 * c[k] + d[k]) * t * t * t);
      out.push([along(0), along(1)]);
    }
  }
  out.push(at(corners.length - 1));
  return out;
}

interface Pen {
  readonly ink: InkName;
  readonly width: number;
}

/** A sheet somebody draws on, in page units. */
class Sheet {
  readonly strokes: StrokeElement[] = [];
  private readonly shake = hand(7);
  constructor(
    private readonly bands: PageDoc["bands"],
    private readonly newId: () => string,
  ) {}

  line(points: readonly Point[], { ink, width }: Pen, marker = false): void {
    const [x, y] = [
      Math.floor(Math.min(...points.map(([px]) => px))),
      Math.floor(Math.min(...points.map(([, py]) => py))),
    ];
    const band = Math.floor(y / BAND_HEIGHT);
    this.strokes.push({
      type: "stroke",
      id: this.newId(),
      rev: 1,
      band: this.bands[band].id,
      kind: marker ? "marker" : "pen",
      ink: marker ? "mark" : ink,
      width,
      x,
      y: y - band * BAND_HEIGHT,
      points: points.flatMap(([px, py]) => [Math.round((px - x) * 10), Math.round((py - y) * 10)]),
      pressure: points.map((_, i) => {
        const end = Math.min(i, points.length - 1 - i);
        return Math.round((end < 2 ? 0.38 + end * 0.1 : 0.62 + this.shake(0.1)) * 100) / 100;
      }),
    } as StrokeElement);
  }

  /** `text` on the line `y`, its small letters `size` high. */
  words(text: string, x: number, y: number, size: number, pen: Pen): void {
    const scale = size / 10;
    let pace = x;
    let line = y;
    for (const letter of text) {
      const known = LETTERS[letter];
      if (known === undefined) {
        pace += 8 * scale;
        continue;
      }
      line += this.shake(0.5);
      for (const part of known[0].split("|")) {
        const corners = part.split(" ").map((pair): Point => {
          const [px, py] = pair.split(",").map(Number);
          const lean = py * 0.22;
          return [
            pace + (px + lean + this.shake(0.35)) * scale,
            line - (py + this.shake(0.35)) * scale,
          ];
        });
        this.line(flow(corners), pen);
      }
      pace += (known[1] + 1.4 + this.shake(0.5)) * scale;
    }
  }

  /** A line through `corners` as one draws a hill: never straight between them. */
  rough(corners: readonly Point[], pen: Pen, shake = 3): void {
    const out: Point[] = [];
    corners.slice(1).forEach(([x1, y1], i) => {
      const [x0, y0] = corners[i];
      const parts = Math.max(2, Math.round(Math.hypot(x1 - x0, y1 - y0) / 9));
      for (let at = 0; at < parts; at += 1) {
        const t = at / parts;
        const off = at === 0 ? 0 : this.shake(shake);
        out.push([x0 + (x1 - x0) * t, y0 + (y1 - y0) * t + off]);
      }
    });
    out.push(corners[corners.length - 1]);
    this.line(out, pen);
  }

  /** Short strokes side by side, for the shaded side of a hill. */
  shade(x: number, y: number, wide: number, high: number, pen: Pen): void {
    for (let at = 0; at < wide; at += 8) {
      const down = high * (0.35 + 0.65 * (at / wide)) + this.shake(6);
      const top = y + at * 0.9 + this.shake(3);
      this.rough(
        [
          [x + at, top],
          [x + at - down * 0.45, top + down],
        ],
        pen,
        1,
      );
    }
  }

  tree(x: number, foot: number, high: number, pen: Pen): void {
    this.rough(
      [
        [x, foot],
        [x + 1, foot - high],
      ],
      pen,
      0.5,
    );
    for (let at = 8; at < high - 8; at += 8) {
      const half = 3 + (at / high) * high * 0.26;
      const y = foot - high + at;
      this.line(
        flow(
          [
            [x - half, y + 6 + this.shake(1.5)],
            [x, y],
            [x + half, y + 6 + this.shake(1.5)],
          ],
          3,
        ),
        pen,
      );
    }
  }
}

const INK: Pen = { ink: "ink", width: 2.4 };
const FINE: Pen = { ink: "ink", width: 1.4 };
const BLUE: Pen = { ink: "blue", width: 2.4 };
const RED: Pen = { ink: "red", width: 2.4 };

/** A walk over a ridge: a title, the hills over a lake, and what to remember. */
export function northRidge(bands: PageDoc["bands"], newId: () => string): StrokeElement[] {
  const sheet = new Sheet(bands, newId);
  sheet.words("North ridge", 80, 100, 26, { ink: "ink", width: 3.6 });
  sheet.rough(
    [
      [80, 122],
      [300, 119],
      [452, 116],
    ],
    { ink: "blue", width: 3 },
    1,
  );
  // The hills, the shaded sides, the lake and the woods.
  sheet.rough(
    [
      [90, 372],
      [170, 330],
      [250, 262],
      [292, 244],
      [330, 262],
      [420, 172],
      [470, 222],
      [540, 272],
      [612, 206],
      [660, 250],
      [730, 306],
      [820, 336],
    ],
    { ink: "ink", width: 2.8 },
    4,
  );
  sheet.shade(424, 184, 88, 74, FINE);
  sheet.shade(296, 256, 40, 52, FINE);
  sheet.shade(616, 216, 72, 62, FINE);
  sheet.rough(
    [
      [120, 384],
      [220, 352],
      [330, 330],
      [420, 292],
      [500, 340],
      [620, 326],
      [700, 350],
      [820, 366],
    ],
    BLUE,
    3,
  );
  const lake: readonly (readonly [number, number, number])[] = [
    [180, 392, 190],
    [420, 390, 150],
    [630, 394, 150],
    [240, 406, 120],
    [400, 408, 210],
    [660, 408, 90],
    [300, 422, 150],
    [520, 422, 120],
  ];
  for (const [x, y, wide] of lake) {
    sheet.rough(
      [
        [x, y],
        [x + wide, y + 1],
      ],
      { ink: "blue", width: 1.8 },
      0.8,
    );
  }
  for (const [x, foot, high] of [
    [118, 424, 62],
    [146, 412, 84],
    [172, 426, 58],
    [742, 412, 56],
    [774, 420, 82],
    [804, 426, 52],
  ] as const) {
    sheet.tree(x, foot, high, FINE);
  }
  sheet.words("the pass", 800, 204, 14, RED);
  sheet.words("1840 m", 820, 244, 14, RED);
  sheet.line(
    flow([
      [786, 192],
      [730, 172],
      [676, 186],
      [640, 208],
    ]),
    RED,
  );
  sheet.line(
    flow(
      [
        [660, 186],
        [640, 208],
        [668, 210],
      ],
      1,
    ),
    RED,
  );
  sheet.line(
    flow([
      [264, 494],
      [320, 492],
      [382, 494],
    ]),
    { ink: "ink", width: 30 },
    true,
  );
  sheet.words("Leave by 6:30 am", 90, 502, 16, INK);
  sheet.words("Follow the lake, then turn west.", 90, 558, 16, INK);
  sheet.words("Water at the hut?", 720, 502, 14, BLUE);
  sheet.words("Fill up at the bridge.", 740, 550, 14, BLUE);
  sheet.words("Two bottles, a warm layer.", 90, 614, 16, INK);
  return sheet.strokes;
}

/** What was seen from the shore. */
export function lakeAtNoon(bands: PageDoc["bands"], newId: () => string): StrokeElement[] {
  const sheet = new Sheet(bands, newId);
  sheet.words("Lake at noon", 80, 112, 26, { ink: "ink", width: 3.6 });
  const lines: readonly (readonly [string, Pen])[] = [
    ["No wind, the water like glass.", INK],
    ["Two herons on the far shore,", INK],
    ["one boat with a red sail.", INK],
    ["Colder than it looks!", BLUE],
    ["Come again in the fall.", INK],
  ];
  lines.forEach(([text, pen], at) => {
    sheet.words(text, 90, 190 + at * 80, 18, pen);
  });
  return sheet.strokes;
}
