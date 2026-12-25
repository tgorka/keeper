/**
 * Test-only: every gesture against everything that can come from outside while it is held (INV-1, KB/AD-7, KB/AD-17). Whatever comes, and
 * when the hand goes on after it as if nothing had been: afterwards nothing is held, the screen shows what the model has, no
 * ink is lost or bent, what others did stands, and the next stroke lies where the nib is.
 */
import { act } from "@testing-library/react";
import { describe, expect, it, type Mock, vi } from "vitest";
import { watchedModel } from "@/lib/keeperbook/session/watched-model";
import type { SurfaceGesture, ToolState } from "@/lib/keeperbook/tools";
import type { PageElement, PageOp, StrokeElement, TextElement } from "@/lib/keeperbook/types";
import { Stage } from "../stage";
import { clampView } from "../view";
import { MemoryModel } from "./memory-model";
import {
  cancel,
  down,
  draw,
  handle,
  line,
  mount,
  move,
  node,
  resize,
  type Spot,
  send,
  strokes,
  surfaceTests,
  up,
  wait,
} from "./surface";

/** Ada's stroke, which gestures work on; others stand around it. */
const ADA = "ada0000001";
const BEN = "ben0000001";
const WORDS = "words00001";
const MARK = "mark000001";
/** Rows with nothing in them, among them the one a stroke is begun in. */
const EMPTY_ROWS = [9, 10, 11, 12];

const ink = (id: string, band: string, x: number, more: Partial<StrokeElement> = {}) =>
  ({
    type: "stroke",
    id,
    rev: 1,
    band,
    x,
    y: 10,
    kind: "pen",
    ink: "ink",
    width: 2,
    points: [0, 0, 500, 20, 1000, 0],
    pressure: null,
    ...more,
  }) satisfies StrokeElement;

interface Ctx {
  readonly page: MemoryModel;
  /** The page may still be written on. */
  may: boolean;
  /** Pixels of the surface for a place of the page, in the view the gesture begins in. */
  readonly at: (x: number, y: number) => Spot;
  readonly view: ReturnType<typeof mount>;
  tools: Partial<ToolState>;
  readonly stage: Stage;
  readonly gestures: Mock<(kind: SurfaceGesture | null) => void>;
  readonly writings: Mock<(on: boolean) => void>;
  readonly remote: (...ops: PageOp[]) => void;
  readonly before: ReadonlyMap<string, PageElement>;
  readonly bands: readonly string[];
  readonly from: { readonly x: number; readonly y: number; readonly scale: number };
}

interface Way {
  readonly name: string;
  readonly tools: Partial<ToolState>;
  /** Chosen before it begins. */
  readonly chosen?: readonly string[];
  readonly begin: (c: Ctx) => void;
  readonly go: (c: Ctx, step: number) => void;
  readonly end: (c: Ctx) => void;
  /** Whether it did what it is for. */
  readonly did: (c: Ctx) => boolean;
  /** What it may change on the page. */
  readonly touches?: readonly string[];
  readonly writes?: boolean;
  /** It writes or rubs out. */
  readonly inks: boolean;
  readonly keys?: boolean;
  readonly moves?: boolean;
}

const element = (c: Ctx, id: string) => c.page.doc.elements.get(id);
/** Strokes this person wrote meanwhile. */
const added = (c: Ctx) =>
  strokes(c.page).filter((s) => !c.before.has(s.id) && !s.id.startsWith("peer"));
const press = (key: string, more = {}) => {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more });
  act(() => void node.dispatchEvent(event));
};

/** A pointer's way through places of the page: the first is where it presses, one more with each step. */
const way = (
  type: "pen" | "mouse" | "touch",
  id: number,
  places: readonly (readonly [number, number])[],
  more = {},
) => ({
  begin: (c: Ctx) => {
    down(type, id, c.at(...places[0]), more);
    move(type, id, c.at(...places[1]), more);
  },
  go: (c: Ctx, step: number) => {
    move(type, id, c.at(...places[Math.min(places.length - 1, 1 + step)]), more);
  },
  end: (c: Ctx) => {
    up(type, id, c.at(...places[places.length - 1]));
  },
});

const WRITTEN = [
  [900, 410],
  [930, 412],
  [970, 408],
  [1010, 411],
] as const;

const WAYS: readonly Omit<Way, "inks">[] = [
  {
    name: "writing with the pen",
    tools: { tool: "pen" },
    ...way("pen", 1, WRITTEN),
    did: (c) => added(c).length === 1,
    writes: true,
  },
  {
    name: "highlighting",
    tools: { tool: "marker" },
    ...way("pen", 1, WRITTEN),
    did: (c) => added(c).length === 1,
    writes: true,
  },
  {
    name: "writing with a finger",
    tools: { tool: "pen", fingerDraws: true },
    ...way("touch", 5, WRITTEN),
    did: (c) => added(c).length === 1,
    writes: true,
  },
  {
    name: "rubbing out whole strokes",
    tools: { tool: "eraser" },
    ...way("pen", 1, [
      [150, 100],
      [150, 130],
      [150, 150],
      [150, 170],
    ]),
    did: (c) => !element(c, ADA),
    touches: [ADA],
  },
  {
    name: "rubbing out a part",
    tools: { tool: "eraser", eraser: { mode: "part", width: 20 } },
    ...way("pen", 1, [
      [150, 100],
      [150, 130],
      [150, 150],
      [150, 170],
    ]),
    did: (c) => !element(c, ADA) && added(c).length === 2,
    touches: [ADA],
  },
  {
    name: "drawing a loop",
    tools: { tool: "lasso" },
    ...way("pen", 1, [
      [60, 90],
      [260, 90],
      [260, 180],
      [60, 180],
    ]),
    did: (c) => c.stage.selected.has(ADA),
  },
  {
    name: "adding to a choice",
    tools: { tool: "lasso" },
    chosen: [ADA],
    ...way(
      "pen",
      1,
      [
        [860, 440],
        [900, 440],
        [900, 470],
        [860, 470],
      ],
      { shiftKey: true },
    ),
    did: (c) => c.stage.selected.has(ADA),
  },
  {
    name: "moving a choice",
    tools: { tool: "lasso" },
    chosen: [ADA, WORDS],
    ...way("pen", 1, [
      [150, 130],
      [170, 150],
      [190, 170],
      [200, 210],
    ]),
    did: (c) => element(c, ADA)?.x === 150,
    touches: [ADA, WORDS],
  },
  {
    name: "scaling a choice",
    tools: { tool: "lasso" },
    chosen: [ADA],
    ...way("pen", 1, [
      [215, 160],
      [240, 170],
      [260, 180],
      [300, 200],
    ]),
    did: (c) => (element(c, ADA) as StrokeElement | undefined)?.width !== 2,
    touches: [ADA],
  },
  {
    name: "making room",
    tools: { tool: "room" },
    ...way("pen", 1, [
      [900, 400],
      [900, 440],
      [900, 470],
      [900, 480],
    ]),
    did: (c) => c.page.doc.bands.length > c.bands.length,
  },
  {
    name: "making room by keys",
    tools: { tool: "room" },
    begin: () => press("ArrowDown"),
    go: () => press("+"),
    end: () => press("Enter"),
    did: (c) => c.page.doc.bands.length > c.bands.length,
    keys: true,
  },
  {
    name: "pointing",
    tools: { tool: "pointer" },
    ...way("pen", 1, WRITTEN),
    did: () => true,
  },
  {
    name: "moving the page with a finger",
    tools: { tool: "pen" },
    ...way("touch", 5, [
      [900, 500],
      [900, 460],
      [900, 440],
      [900, 420],
    ]),
    did: () => true,
    moves: true,
  },
  {
    name: "moving the page with the mouse",
    tools: { tool: "hand" },
    ...way("mouse", 9, [
      [900, 500],
      [900, 460],
      [900, 440],
      [900, 420],
    ]),
    did: () => true,
    moves: true,
  },
  {
    name: "zooming with two fingers",
    tools: { tool: "pen" },
    begin: (c) => {
      down("touch", 5, c.at(500, 400));
      down("touch", 6, c.at(700, 400));
      move("touch", 6, c.at(740, 400));
    },
    go: (c, step) => {
      move("touch", 6, c.at(740 + step * 30, 400));
    },
    end: (c) => {
      up("touch", 5, c.at(500, 400));
      up("touch", 6, c.at(800, 400));
    },
    did: () => true,
    moves: true,
  },
];

const GESTURES: readonly Way[] = WAYS.map((g) => ({
  ...g,
  inks: g.writes === true || g.name.startsWith("rubbing"),
}));

interface Outside {
  readonly name: string;
  readonly run: (c: Ctx, g: Way) => void;
  /** The gesture goes on and does what it is for, unless it is named here. */
  readonly goesOn: (g: Way) => boolean;
  /** Ink may be taken back: the person said so. */
  readonly takesBack?: boolean;
  /** The page is gone from the screen. */
  readonly leaves?: boolean;
  readonly board?: boolean;
}

const always = () => true;
const never = () => false;
const notByKeys = (g: Way) => !g.keys;
const isCarry = (g: Way) => g.name === "moving a choice" || g.name === "scaling a choice";
const worksOnAda = (g: Way) => (g.touches ?? []).includes(ADA) || (g.chosen ?? []).includes(ADA);

const emptyBands = (c: Ctx) => EMPTY_ROWS.map((row) => c.bands[row]);

const ACTS: readonly Outside[] = [
  { name: "nothing", run: () => {}, goesOn: always },
  {
    name: "another tool",
    run: (c) => c.view.with({ ...c.tools, tool: c.tools.tool === "text" ? "pen" : "text" }),
    goesOn: notByKeys,
  },
  {
    name: "other settings of the tools",
    run: (c) =>
      c.view.with({
        ...c.tools,
        pen: { ink: "red", width: 8 },
        marker: { ink: "mark", width: 8 },
        eraser: { mode: "mark", width: 60 },
        shapeHold: false,
        fingerDraws: false,
      }),
    goesOn: always,
  },
  {
    name: "another pattern of the paper",
    run: (c) => c.remote({ kind: "meta", meta: { template: "ruled" } }),
    goesOn: always,
  },
  {
    name: "wider paper",
    run: (c) => c.remote({ kind: "meta", meta: { template: "board", width: 2400 } }),
    goesOn: always,
  },
  {
    name: "narrower paper",
    run: (c) => c.remote({ kind: "meta", meta: { template: "ruled", width: 1200 } }),
    goesOn: always,
    board: true,
  },
  {
    name: "night",
    run: () => {
      document.documentElement.classList.toggle("dark");
    },
    goesOn: always,
  },
  {
    name: "the right to write lost",
    run: (c) => {
      c.may = false;
      c.view.with(c.tools, { writable: false });
    },
    goesOn: (g) => Boolean(g.writes || g.moves || g.name.includes("loop") || g.name === "pointing"),
  },
  {
    name: "another choice from the page",
    run: () => handle.select([BEN]),
    goesOn: (g) => !isCarry(g) && g.name !== "adding to a choice",
  },
  {
    name: "the page's own undo",
    run: (c) => {
      handle.select([]);
      c.page.undo();
    },
    goesOn: (g) => !isCarry(g) && g.name !== "adding to a choice",
  },
  {
    name: "acts of the page on the choice and the rows",
    run: () => {
      handle.duplicateSelection();
      handle.deleteSelection();
      handle.recolourSelection("red");
      expect(handle.changeRows(1)).toBe(0);
    },
    goesOn: always,
  },
  {
    name: "the page closed",
    run: (c) => c.view.unmount(),
    goesOn: (g) => !!g.writes,
    leaves: true,
  },
  {
    name: "another page in its place",
    run: (c) => c.view.with(c.tools, { model: new MemoryModel() }),
    goesOn: (g) => !!g.writes,
    leaves: true,
  },
  {
    name: "a peer who takes out the empty rows",
    run: (c) => c.remote({ kind: "close", bands: emptyBands(c) }),
    goesOn: (g) => !g.name.startsWith("making room"),
  },
  {
    name: "a peer's rows above",
    run: (c) => c.remote({ kind: "room", before: c.bands[1], count: 3 }),
    goesOn: always,
  },
  {
    name: "a peer's rows where one works",
    run: (c) => c.remote({ kind: "room", before: c.bands[10], count: 2 }),
    goesOn: always,
  },
  {
    name: "a peer who takes the element out",
    run: (c) => c.remote({ kind: "remove", ids: [ADA] }),
    goesOn: (g) => !worksOnAda(g) && g.name !== "drawing a loop",
  },
  {
    name: "a peer who moves the element",
    run: (c) => {
      const ada = element(c, ADA) as StrokeElement;
      c.remote({ kind: "replace", elements: [{ ...ada, x: 640, ink: "green" }] });
    },
    goesOn: (g) => !worksOnAda(g) && g.name !== "drawing a loop",
  },
  {
    name: "a peer's new stroke",
    run: (c) => c.remote({ kind: "add", elements: [ink("peer000001", c.bands[20], 300)] }),
    goesOn: always,
  },
  {
    name: "a turned device",
    run: () => {
      vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(800);
      vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(1280);
      resize();
    },
    goesOn: always,
  },
  {
    name: "a window that is hidden",
    run: () => {
      Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
      document.dispatchEvent(new Event("visibilitychange"));
      Reflect.deleteProperty(document, "visibilityState");
      document.dispatchEvent(new Event("visibilitychange"));
    },
    goesOn: (g) => !!g.writes,
  },
  {
    name: "a window without the focus",
    run: () => void window.dispatchEvent(new Event("blur")),
    goesOn: always,
  },
  {
    name: "a view moved from outside",
    run: () => {
      handle.zoomTo(1.4);
      handle.fitWidth();
      handle.scrollBy(0, 200);
      handle.scrollToElement(BEN);
      node.dispatchEvent(new WheelEvent("wheel", { deltaY: 90, cancelable: true }));
    },
    goesOn: always,
  },
  {
    name: "keys for other things",
    run: () => {
      press("z", { ctrlKey: true });
      press("d", { ctrlKey: true });
      press("Delete");
      press("PageDown");
      press("0");
    },
    goesOn: always,
  },
  { name: "Escape", run: () => press("Escape"), goesOn: never, takesBack: true },
  {
    name: "Back",
    run: () => void expect(handle.cancelGesture()).toBe(true),
    goesOn: never,
    takesBack: true,
  },
  {
    name: "a pointer taken away",
    run: (c, g) => {
      for (const [type, id] of [
        ["pen", 1],
        ["touch", 5],
        ["mouse", 9],
      ] as const) {
        if (!g.keys) {
          cancel(type, id, c.at(0, 0));
        }
      }
    },
    goesOn: (g) => !!(g.writes || g.keys),
  },
  {
    name: "a capture lost",
    run: (_, g) => {
      for (const [type, id] of [
        ["pen", 1],
        ["touch", 5],
        ["mouse", 9],
      ] as const) {
        if (!g.keys) {
          send("lostpointercapture", type, id, [0, 0, 0], { buttons: 0 });
        }
      }
    },
    goesOn: (g) => !!(g.writes || g.keys),
  },
  {
    name: "a palm beside it",
    run: () => {
      // Sooner it would be the second finger of a pinch, and what the first just began no ink.
      wait(400);
      down("touch", 40, [700, 640]);
      move("touch", 40, [700, 600]);
      up("touch", 40, [700, 600]);
    },
    // Fingers that hold the page take a third as it comes; without a pen another finger moves the page.
    goesOn: (g) => !g.keys && g.name !== "writing with a finger",
  },
  {
    name: "a keyboard that opens",
    run: () => {
      vi.stubGlobal("innerHeight", 420);
      window.dispatchEvent(new Event("resize"));
    },
    goesOn: always,
  },
];

function begin(g: Way, board: boolean): Ctx {
  const page = new MemoryModel(board ? { template: "board", width: 2400 } : {}, 60);
  const bands = page.doc.bands.map((b) => b.id);
  const words: TextElement = {
    type: "text",
    id: WORDS,
    rev: 1,
    band: bands[5],
    x: 100,
    y: 0,
    w: 200,
    ink: "ink",
    size: "body",
    html: "Words",
  };
  page.remote({
    kind: "add",
    elements: [
      ink(ADA, bands[3], 100),
      ink(BEN, bands[14], 700),
      ink(MARK, bands[14], 700, { kind: "marker", ink: "mark", width: 32 }),
      words,
    ],
  });
  // One act of one's own, to be undone from outside.
  page.apply({ kind: "add", elements: [ink("mine000001", bands[1], 700)] });
  const c = { may: true, tools: { shapeHold: false, ...g.tools } } as {
    -readonly [K in keyof Ctx]: Ctx[K];
  };
  const seen: Stage[] = [];
  const real = Stage.prototype.setInput;
  vi.spyOn(Stage.prototype, "setInput").mockImplementation(function (this: Stage, input) {
    seen.push(this);
    real.call(this, input);
  });
  c.page = page;
  c.bands = bands;
  c.gestures = vi.fn();
  c.writings = vi.fn();
  const model = watchedModel(
    page,
    () => {},
    () => c.may,
    () => {},
  );
  c.view = mount(model, c.tools, {
    onGesture: c.gestures,
    onWriting: c.writings,
    onSay: () => {},
    children: <div data-element={WORDS}>Words</div>,
  });
  c.stage = seen[0];
  c.remote = (...ops) => page.remote(...ops);
  if (g.chosen) {
    act(() => handle.select(g.chosen ?? []));
  }
  c.from = c.stage.view;
  c.at = (x, y) => [(x - c.from.x) * c.from.scale, (y - c.from.y) * c.from.scale];
  c.before = new Map(page.doc.elements);
  g.begin(c);
  return c;
}

/** The screen is what the model says, and nothing of a gesture is left on it. */
function expectAtRest(c: Ctx) {
  const { stage } = c;
  expect(handle.cancelGesture()).toBe(false);
  const told = c.gestures.mock.calls.map(([kind]) => kind);
  expect(told[told.length - 1]).toBeNull();
  const written = c.writings.mock.calls.map(([on]) => on);
  expect(written.filter(Boolean)).toHaveLength(written.length / 2);
  const inside = stage as unknown as {
    rests: Map<string, unknown>;
    lifted: Set<string>;
    waiting: unknown[];
  };
  expect(inside.rests.size).toBe(0);
  expect(inside.lifted.size).toBe(0);
  expect(inside.waiting).toEqual([]);
  // One set of tiles for the highlights, one for the ink, and none that was lifted.
  expect(stage.dom.marks.childElementCount).toBe(1);
  expect(stage.dom.inks.childElementCount).toBe(1);
  expect(stage.dom.notes.childElementCount).toBe(0);
  expect(stage.dom.spoken.textContent).toBe("");
  expect(stage.dom.wet.style.visibility).toBe("");
  const text = stage.dom.world.querySelector<HTMLElement>(`[data-element="${WORDS}"]`);
  expect(text?.style.transform).toBe("");
  expect(stage.doc).toBe(stage.page.doc);
  for (const s of strokes(stage.page)) {
    expect(stage.strokes.box(s.id)).toEqual(stage.layout.box(s));
  }
  expect(stage.strokes.size).toBe(strokes(stage.page).length);
  expect([...stage.selected].every((id) => stage.doc.elements.has(id))).toBe(true);
  const { view } = stage;
  const rest = clampView(view, stage.extent());
  expect(rest.x).toBeCloseTo(view.x, 3);
  expect(rest.y).toBeCloseTo(view.y, 3);
  expect(rest.scale).toBeCloseTo(view.scale, 6);
}

/** The next stroke lies under the nib. */
function expectNibOnPaper(c: Ctx) {
  c.may = true;
  c.view.with({ tool: "pen", follow: false }, { writable: true });
  wait(400);
  const count = strokes(c.stage.page).length;
  const place = handle.toPage(420, 300);
  draw("mouse", 77, line(420, 300, 470, 300));
  const all = strokes(c.stage.page);
  expect(all).toHaveLength(count + 1);
  const probe = all.find((s) => {
    const y = c.stage.layout.top(s.band) + s.y;
    return Math.abs(s.x - place.x) < 0.2 && Math.abs(y - place.y) < 0.2;
  });
  expect(probe).toBeDefined();
}

/** Ink lies on the way of the hand: begun in its band, going right all the way, no longer than drawn. */
function expectInk(c: Ctx, stroke: StrokeElement) {
  if (c.page.doc.bands.some((b) => b.id === c.bands[10])) {
    expect(stroke.band).toBe(c.bands[10]);
    expect(stroke.y).toBeCloseTo(10, 0);
  }
  expect(stroke.x).toBeCloseTo(900, 0);
  const xs = stroke.points.filter((_, i) => i % 2 === 0);
  const ys = stroke.points.filter((_, i) => i % 2 === 1);
  for (let i = 1; i < xs.length; i += 1) {
    expect(xs[i]).toBeGreaterThanOrEqual(xs[i - 1]);
  }
  expect(xs[xs.length - 1]).toBeGreaterThan(250);
  expect(xs[xs.length - 1]).toBeLessThan(1110);
  expect(Math.max(...ys.map(Math.abs))).toBeLessThan(40);
}

/** The table for those gestures; in two files, which run side by side. */
export function gestureTable(which: (gesture: Way) => boolean): void {
  surfaceTests();
  describe.each(GESTURES.filter(which))("$name", (g) => {
    it.each(ACTS)("and $name", async (outside) => {
      const c = begin(g, outside.board === true);
      await act(async () => {
        outside.run(c, g);
        // An observer of the theme hears of it a moment later.
        await Promise.resolve();
      });
      const after = new Map(c.page.doc.elements);
      const rows = c.page.doc.bands.length;
      if (!outside.leaves && !(outside.takesBack && g.keys)) {
        g.go(c, 1);
        g.go(c, 2);
        g.end(c);
        wait(900);
      }

      // No ink is lost, and none is bent.
      if (g.writes && !outside.takesBack) {
        expect(added(c)).toHaveLength(1);
        if (!outside.leaves) {
          const [stroke] = added(c);
          if (
            !["a window that is hidden", "a pointer taken away", "a capture lost"].includes(
              outside.name,
            ) &&
            outside.name !== "a palm beside it"
          ) {
            expectInk(c, stroke);
            const last = stroke.points[stroke.points.length - 2];
            expect(last).toBeCloseTo(1100, -1);
          }
        }
      }
      if (outside.takesBack) {
        expect(added(c)).toEqual([]);
        expect(rows).toBe(c.page.doc.bands.length);
      }

      // Everything the gesture is not about is as it was after the act, others' changes above all.
      const mayChange = new Set(outside.goesOn(g) ? (g.touches ?? []) : []);
      for (const [id, one] of after) {
        if (
          mayChange.has(id) ||
          (one.type === "stroke" && !c.before.has(id) && !id.startsWith("peer"))
        ) {
          continue;
        }
        const now = c.page.doc.elements.get(id);
        // Rows of the gesture itself move nothing inside its band.
        expect(now, id).toMatchObject({ x: one.x, y: one.y, band: one.band, rev: one.rev });
      }

      if (outside.goesOn(g)) {
        expect(g.did(c)).toBe(true);
      } else if (!g.moves && !outside.leaves && g.touches) {
        expect(c.page.doc.elements.get(ADA)).toEqual(after.get(ADA));
      }

      if (outside.name !== "the page closed") {
        expectAtRest(c);
        expectNibOnPaper(c);
      }
      document.documentElement.classList.remove("dark");
    });
  });
}
