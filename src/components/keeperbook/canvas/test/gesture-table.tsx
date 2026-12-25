/**
 * Test-only: every gesture against everything that can come from outside while it is held, one act or two in a row, and in the
 * very task in which it ends (INV-1, KB/AD-7, KB/AD-17). Whatever comes, and
 * when the hand goes on after it as if nothing had been: afterwards nothing is held, the screen shows what the model has, no
 * ink is lost or bent, what others did stands, and the next stroke lies where the nib is.
 */
import { act } from "@testing-library/react";
import { describe, expect, it, type Mock, vi } from "vitest";
import { watchedModel } from "@/lib/keeperbook/session/watched-model";
import type { SurfaceGesture, ToolState } from "@/lib/keeperbook/tools";
import type {
  PageElement,
  PageModel,
  PageOp,
  StrokeElement,
  TextElement,
} from "@/lib/keeperbook/types";
import type { PageClipboard } from "../clipboard";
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
/** What another account copied, and this one may never have (INV-2). */
const FOREIGN = "foreign001";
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
  /** Draws the page again with something else about it; what was changed before stays so. */
  readonly show: (
    tools: Partial<ToolState>,
    more?: { writable?: boolean; model?: PageModel; clipboard?: PageClipboard },
  ) => void;
  readonly stage: Stage;
  readonly gestures: Mock<(kind: SurfaceGesture | null) => void>;
  readonly writings: Mock<(on: boolean) => void>;
  readonly remote: (...ops: PageOp[]) => void;
  readonly before: ReadonlyMap<string, PageElement>;
  readonly bands: readonly string[];
  readonly from: { readonly x: number; readonly y: number; readonly scale: number };
}

const clipboardOf = (scope: string): PageClipboard => ({
  scope,
  picture: async () => null,
  addPicture: async () => "",
});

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
    run: (c) => c.show({ tool: c.tools.tool === "text" ? "pen" : "text" }),
    goesOn: notByKeys,
  },
  {
    name: "other settings of the tools",
    run: (c) =>
      c.show({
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
      c.show({}, { writable: false });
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
    run: (c) => c.show({}, { model: new MemoryModel() }),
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
    run: (c) => {
      if (c.page.doc.bands.some((band) => band.id === c.bands[10])) {
        c.remote({ kind: "room", before: c.bands[10], count: 2 });
      }
    },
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
      const ada = element(c, ADA);
      if (ada?.type === "stroke") {
        c.remote({ kind: "replace", elements: [{ ...ada, x: 640, ink: "green" }] });
      }
    },
    goesOn: (g) => !worksOnAda(g) && g.name !== "drawing a loop",
  },
  {
    name: "a peer who paints the element anew where it is",
    run: (c) => {
      const ada = element(c, ADA);
      if (ada?.type === "stroke") {
        c.remote({ kind: "replace", elements: [{ ...ada, ink: "green", width: 3 }] });
      }
    },
    goesOn: (g) => !worksOnAda(g) && g.name !== "drawing a loop",
  },
  {
    name: "another account while a copy waits for the hand",
    run: (c) => {
      const foreign = ink(FOREIGN, c.bands[30], 300);
      c.stage.whenFree(
        () => c.remote({ kind: "add", elements: [foreign] }),
        () => true,
      );
      c.show({}, { clipboard: clipboardOf("you|hq|alpha") });
    },
    goesOn: always,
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
    run: () => void handle.cancelGesture(),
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
    clipboard: clipboardOf("me|hq|alpha"),
    children: <div data-element={WORDS}>Words</div>,
  });
  c.stage = seen[0];
  let more = {};
  c.show = (tools, extra = {}) => {
    c.tools = { ...c.tools, ...tools };
    more = { ...more, ...extra };
    c.view.with(c.tools, more);
  };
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
  c.show({ tool: "pen", follow: false }, { writable: true });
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

const isOneOf = (names: readonly string[]) => (outside: Outside) => names.includes(outside.name);

/** Ends a stroke before the hand lets go; what is written by then stays. */
const endsInk = (outside: Outside, g: Way) =>
  isOneOf(["a window that is hidden", "a pointer taken away", "a capture lost"])(outside) ||
  (outside.name === "a palm beside it" && g.name === "writing with a finger");
/** The person's own acts on the page: held back under the hand, and after it they may undo or delete what it did. */
const isOwnAct = isOneOf([
  "the page's own undo",
  "acts of the page on the choice and the rows",
  "keys for other things",
]);
/** Without a hand on the page nothing waits: the copy is there before the account changes. */
const waits = isOneOf(["another account while a copy waits for the hand"]);
/** What comes after a gesture may well change what that made. */
const changesResult = (outside: Outside) =>
  isOwnAct(outside) ||
  outside.name.startsWith("a peer who") ||
  isOneOf(["another choice from the page", "Escape", "another tool"])(outside);

/** Lets React and an observer of the theme come to it. */
const run = (acts: () => void) =>
  act(async () => {
    acts();
    await Promise.resolve();
  });

interface Course {
  /** Something ended the stroke before the hand did. */
  readonly early: boolean;
  readonly takenBack: boolean;
  /** It came to its end and did what it is for. */
  readonly done: boolean;
  readonly leaves: boolean;
  readonly closed: boolean;
}

function expectOutcome(c: Ctx, g: Way, after: ReadonlyMap<string, PageElement>, course: Course) {
  expect(element(c, FOREIGN)).toBeUndefined();
  // No ink is lost, and none is bent.
  if (g.writes) {
    expect(added(c)).toHaveLength(course.takenBack ? 0 : 1);
    const [stroke] = added(c);
    if (stroke && !course.early && !course.leaves) {
      expectInk(c, stroke);
      expect(stroke.points[stroke.points.length - 2]).toBeCloseTo(1100, -1);
    }
  }
  // Everything the gesture is not about is as it was after the acts, others' changes above all.
  const mayChange = new Set(course.done ? (g.touches ?? []) : []);
  for (const [id, one] of after) {
    const own = one.type === "stroke" && !c.before.has(id) && !id.startsWith("peer");
    if (!mayChange.has(id) && !own) {
      // Rows of the gesture itself move nothing inside its band.
      const { x, y, band, rev } = one;
      expect(element(c, id), id).toMatchObject({ x, y, band, rev });
    }
  }
  if (course.done) {
    expect(g.did(c)).toBe(true);
  } else if (g.touches && !course.leaves) {
    expect(element(c, ADA)).toEqual(after.get(ADA));
  }
  if (!course.closed) {
    expectAtRest(c);
    expectNibOnPaper(c);
  }
  document.documentElement.classList.remove("dark");
}

/** The acts come while it is held; then the hand goes on as if nothing had been. */
async function meanwhile(g: Way, acts: readonly Outside[]) {
  const c = begin(
    g,
    acts.some((one) => one.board),
  );
  for (const one of acts) {
    await run(() => one.run(c, g));
  }
  const after = new Map(c.page.doc.elements);
  const first = acts.findIndex((one) => one.takesBack || endsInk(one, g));
  const done = acts.every((one) => one.goesOn(g));
  const leaves = acts.some((one) => one.leaves);
  // A key pressed after the end would begin anew.
  if (!leaves && (done || !g.keys)) {
    g.go(c, 1);
    g.go(c, 2);
    g.end(c);
    wait(900);
  }
  expectOutcome(c, g, after, {
    early: first >= 0,
    takenBack: first >= 0 && acts[first].takesBack === true,
    done,
    leaves,
    closed: acts.some((one) => one.name === "the page closed"),
  });
}

const MOMENTS = ["as its act reaches the page", "as its end is told", "right after it"] as const;

/** The act comes in the task in which the gesture ends: from somebody who hears of it, or before the next frame. */
async function atTheEnd(g: Way, outside: Outside, moment: (typeof MOMENTS)[number]) {
  const c = begin(g, outside.board === true);
  g.go(c, 1);
  g.go(c, 2);
  let after: ReadonlyMap<string, PageElement> | null = null;
  const comes = () => {
    if (!after) {
      after = c.page.doc.elements;
      outside.run(c, g);
      after = new Map(c.page.doc.elements);
    }
  };
  let leave = () => {};
  if (moment === "as its act reaches the page") {
    leave = c.page.subscribe(({ origin }) => origin === "local" && comes());
  }
  if (moment !== "right after it") {
    c.gestures.mockImplementation((kind) => kind === null && comes());
  }
  await run(() => {
    g.end(c);
    comes();
  });
  leave();
  c.gestures.mockImplementation(() => {});
  wait(900);
  const closed = outside.name === "the page closed";
  expectOutcome(c, g, after ?? new Map(), {
    early: false,
    takenBack: false,
    done:
      !changesResult(outside) &&
      !(outside.leaves && g.name.includes("loop")) &&
      !(outside.leaves && g.name === "adding to a choice"),
    leaves: outside.leaves === true,
    closed,
  });
}

/** The same picks in every run: a failure can be run again by its name. */
function picker(seed: number) {
  let state = seed;
  return <T,>(from: readonly T[]): T => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return from[Math.floor((state / 2 ** 32) * from.length)];
  };
}

function pick<T>(count: number, one: () => T | null, name: (it: T) => string): [string, T][] {
  const found = new Map<string, T>();
  while (found.size < count) {
    const next = one();
    if (next) {
      found.set(name(next), next);
    }
  }
  return [...found];
}

/** Every one of those gestures against every single act. */
export function singleActs(which: (gesture: Way) => boolean): void {
  surfaceTests();
  describe.each(GESTURES.filter(which))("$name", (g) => {
    it.each(ACTS)("and $name", (outside) => meanwhile(g, [outside]));
  });
}

/** Two acts in a row, picked with a fixed seed. */
export function pairsOfActs(count: number): void {
  surfaceTests();
  const any = picker(20261225);
  const pairs = pick(
    count,
    () => {
      const g = any(GESTURES);
      const [first, second] = [any(ACTS), any(ACTS)];
      const over = !first.goesOn(g) || endsInk(first, g);
      return first === second || first.leaves || (over && (isOwnAct(second) || waits(second)))
        ? null
        : { g, first, second };
    },
    ({ g, first, second }) => `${g.name}: ${first.name}, then ${second.name}`,
  );
  it.each(pairs)("%s", (_, { g, first, second }) => meanwhile(g, [first, second]));
}

/** Acts in the task in which the gesture ends, picked with a fixed seed. */
export function actsAtTheEnd(count: number): void {
  surfaceTests();
  const any = picker(5122026);
  const ends = pick(
    count,
    () => {
      const outside = any(ACTS);
      const g = any(GESTURES);
      // Another finger that comes when a finger has written writes the next stroke.
      const writes = outside.name === "a palm beside it" && g.name === "writing with a finger";
      return isOwnAct(outside) || waits(outside) || writes
        ? null
        : { g, outside, moment: any(MOMENTS) };
    },
    ({ g, outside, moment }) => `${g.name}: ${outside.name}, ${moment}`,
  );
  it.each(ends)("%s", (_, { g, outside, moment }) => atTheEnd(g, outside, moment));
}
