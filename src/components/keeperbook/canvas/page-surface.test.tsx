import { act } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { watchedModel } from "@/lib/keeperbook/session/watched-model";
import type { ToolState } from "@/lib/keeperbook/tools";
import type {
  ImageElement,
  PageElement,
  PagePeer,
  StrokeElement,
  TextElement,
} from "@/lib/keeperbook/types";
import type { PageClipboard } from "./clipboard";
import { Stage } from "./stage";
import { MemoryModel } from "./test/memory-model";
import {
  calls,
  cancel,
  corner,
  down,
  draw,
  handle,
  hover,
  line,
  mount,
  move,
  node,
  pageY,
  penLeaves,
  resize,
  type Spot,
  send,
  strokes,
  surfaceTests,
  up,
  wait,
} from "./test/surface";

surfaceTests();

describe("writing", () => {
  it("makes one stroke of a pen's way, at its place, with its pressure", () => {
    const model = new MemoryModel();
    const onWriting = vi.fn();
    const onTouch = vi.fn();
    mount(model, {}, { onWriting, onTouch });
    // The page stands 40 pixels in from the left at scale 1.
    expect(corner()).toEqual({ x: -40, y: 0 });
    draw("pen", 1, [
      [140, 90, 0.2],
      [160, 95, 0.5],
      [200, 80, 0.9],
    ]);
    const [stroke] = strokes(model);
    expect(stroke).toMatchObject({ kind: "pen", ink: "blue", width: 2.4, x: 100, y: 10 });
    expect(stroke.band).toBe(model.doc.bands[2].id);
    expect(stroke.points.slice(0, 2)).toEqual([0, 0]);
    expect(stroke.points.slice(-2)).toEqual([600, -100]);
    expect(stroke.pressure?.[0]).toBeCloseTo(0.2, 1);
    expect(stroke.pressure?.[stroke.pressure.length - 1]).toBeCloseTo(0.9, 1);
    expect(onWriting.mock.calls).toEqual([[true], [false]]);
    expect(onTouch).toHaveBeenLastCalledWith(stroke.id);
    expect(model.acts).toHaveLength(1);
  });

  it("takes every coalesced point and never keeps a predicted one", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 100]);
    const at = (x: number, y: number) => ({
      clientX: x,
      clientY: y,
      pressure: 0.5,
      pointerType: "pen",
    });
    move("pen", 1, [160, 100], {
      getCoalescedEvents: () => [at(120, 100), at(140, 130), at(160, 100)],
      getPredictedEvents: () => [at(400, 400)],
    });
    up("pen", 1, [160, 100]);
    const [stroke] = strokes(model);
    const ys = stroke.points.filter((_, i) => i % 2 === 1);
    const xs = stroke.points.filter((_, i) => i % 2 === 0);
    expect(Math.max(...ys)).toBeGreaterThan(285);
    expect(Math.max(...xs)).toBeLessThanOrEqual(605);
  });

  it("loses nothing when no frame comes for a long time", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 200]);
    // No timer runs: 300 events in one frame that never ends.
    for (let i = 1; i <= 300; i += 1) {
      move("pen", 1, [100 + i, 200 + 40 * Math.sin(i / 10)]);
    }
    up("pen", 1, [400, 200 + 40 * Math.sin(30)]);
    const [stroke] = strokes(model);
    const last = stroke.points.slice(-2);
    expect(last[0]).toBe(3000);
    expect(Math.max(...stroke.points.filter((_, i) => i % 2 === 1))).toBeGreaterThan(390);
  });

  it("draws an even line with a mouse and a dot for a tap", () => {
    const model = new MemoryModel();
    mount(model);
    draw("mouse", 9, line(100, 100, 200, 100));
    draw("pen", 1, [[300, 300, 0.4]]);
    const [even, dot] = strokes(model);
    expect(even.pressure).toBeNull();
    expect(dot.points).toEqual([0, 0, 0, 0]);
  });

  it("puts nothing on a page one may only read", () => {
    const model = new MemoryModel();
    mount(model, {}, { writable: false });
    draw("pen", 1, line(100, 700, 100, 300));
    expect(model.acts).toEqual([]);
    expect(corner().y).toBeGreaterThan(100);
  });

  it("keeps the part that was drawn when the system takes the pen away", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 100]);
    move("pen", 1, [150, 100]);
    move("pen", 1, [200, 100]);
    cancel("pen", 1, [0, 0]);
    expect(strokes(model)[0].points.slice(-2)).toEqual([1000, 0]);
  });

  it("writes down what is under the pen when the page is closed", () => {
    const model = new MemoryModel();
    const { unmount } = mount(model);
    down("pen", 1, [100, 100]);
    move("pen", 1, [180, 100]);
    unmount();
    expect(strokes(model)).toHaveLength(1);
  });

  it("leaves a second button and the right button of a mouse alone", () => {
    const model = new MemoryModel();
    mount(model);
    down("mouse", 9, [100, 100], { button: 2, buttons: 2 });
    up("mouse", 9, [100, 100]);
    expect(model.acts).toEqual([]);
  });
});

describe("the hand beside the pen", () => {
  it("says while a pen lies on the paper, writing or rubbing out, and of nothing else", () => {
    const model = new MemoryModel();
    const view = mount(model, { fingerDraws: true });
    const at = (kind: "pen" | "touch", id: number) => {
      down(kind, id, [100, 100]);
      move(kind, id, [160, 120]);
      const said = handle.penIsDown();
      up(kind, id, [200, 100]);
      return said;
    };
    hover([90, 90]);
    expect(handle.penIsDown()).toBe(false);
    expect(at("pen", 1)).toBe(true);
    expect(handle.penIsDown()).toBe(false);
    expect(strokes(model)).toHaveLength(1);
    view.with({ tool: "eraser" });
    expect(at("pen", 2)).toBe(true);
    wait(2_000);
    view.with({ tool: "pen" });
    expect(at("touch", 3)).toBe(false);
    down("pen", 4, [100, 200]);
    cancel("pen", 4, [100, 200]);
    expect(handle.penIsDown()).toBe(false);
  });

  it("moves the page with a finger and writes with it only when told to", () => {
    const model = new MemoryModel();
    const view = mount(model);
    down("touch", 5, [500, 500]);
    move("touch", 5, [500, 300]);
    expect(corner().y).toBe(200);
    wait(200);
    up("touch", 5, [500, 300]);
    wait(1000);
    expect(model.acts).toEqual([]);
    view.with({ fingerDraws: true });
    draw("touch", 6, line(100, 100, 200, 100));
    expect(strokes(model)[0].pressure).toBeNull();
  });

  it("takes back what a palm did that landed before the pen", () => {
    const model = new MemoryModel();
    const onPenSeen = vi.fn();
    mount(model, {}, { onPenSeen });
    down("touch", 5, [700, 600]);
    move("touch", 5, [700, 560]);
    expect(corner().y).toBe(40);
    down("pen", 1, [200, 200]);
    expect(corner().y).toBe(0);
    move("touch", 5, [700, 300]);
    move("pen", 1, [260, 200]);
    expect(corner().y).toBe(0);
    up("touch", 5, [700, 300]);
    move("pen", 1, [300, 200]);
    up("pen", 1, [300, 200]);
    expect(strokes(model)).toHaveLength(1);
    expect(strokes(model)[0].points.slice(-2)).toEqual([1000, 0]);
    expect(onPenSeen).toHaveBeenCalledTimes(1);
  });

  it("drops a palm's scribble when the pen comes, with finger drawing on", () => {
    const model = new MemoryModel();
    mount(model, { fingerDraws: true });
    down("touch", 5, [700, 600]);
    move("touch", 5, [720, 610]);
    hover([200, 200]);
    up("touch", 5, [720, 610]);
    expect(model.acts).toEqual([]);
  });

  it("is deaf to touches while the pen hovers and shortly after", () => {
    const model = new MemoryModel();
    mount(model);
    hover([200, 200]);
    down("touch", 5, [700, 600]);
    move("touch", 5, [700, 300]);
    expect(corner().y).toBe(0);
    up("touch", 5, [700, 300]);
    penLeaves([200, 200]);
    wait(340);
    down("touch", 6, [700, 600]);
    move("touch", 6, [700, 300]);
    expect(corner().y).toBe(0);
    up("touch", 6, [700, 300]);
    wait(20);
    down("touch", 7, [700, 600]);
    move("touch", 7, [700, 300]);
    expect(corner().y).toBe(300);
  });

  it("does not end the pen's stroke when a touch is cancelled", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 100]);
    down("touch", 5, [700, 600]);
    cancel("touch", 5, [700, 600]);
    move("pen", 1, [200, 100]);
    up("pen", 1, [200, 100]);
    expect(strokes(model)[0].points.slice(-2)).toEqual([1000, 0]);
  });

  it("undoes the way of a finger the system took for a palm", () => {
    mount(new MemoryModel());
    down("touch", 5, [700, 600]);
    move("touch", 5, [700, 500]);
    expect(corner().y).toBe(100);
    cancel("touch", 5, [700, 500]);
    expect(corner().y).toBe(0);
  });

  it("zooms with two fingers about their middle, even when the first had begun to draw", () => {
    const model = new MemoryModel();
    mount(model, { fingerDraws: true });
    down("touch", 5, [500, 400]);
    move("touch", 5, [500, 402]);
    const before = handle.toPage(600, 401);
    down("touch", 6, [700, 400]);
    move("touch", 5, [400, 400]);
    move("touch", 6, [800, 400]);
    const after = handle.toPage(600, 400);
    expect(after.x).toBeCloseTo(before.x, 0);
    expect(after.y).toBeCloseTo(before.y, 0);
    expect(handle.toPage(1, 0).x - handle.toPage(0, 0).x).toBeLessThan(0.55);
    up("touch", 5, [400, 400]);
    up("touch", 6, [800, 400]);
    expect(model.acts).toEqual([]);
  });

  it("moves the page with a second finger that lands late, and keeps what the first drew", () => {
    const model = new MemoryModel();
    mount(model, { fingerDraws: true });
    down("touch", 5, [100, 400]);
    move("touch", 5, [200, 400]);
    wait(400);
    down("touch", 6, [600, 400]);
    expect(strokes(model)[0].points.slice(-2)).toEqual([1000, 0]);
    move("touch", 5, [100, 400]);
    move("touch", 6, [700, 400]);
    // 400 pixels between the fingers became 600.
    expect(100 / (handle.toPage(100, 0).x - handle.toPage(0, 0).x)).toBeCloseTo(1.5);
    up("touch", 6, [700, 400]);
    up("touch", 5, [100, 400]);
    expect(strokes(model)).toHaveLength(1);
    expect(model.acts).toHaveLength(1);
  });
});

describe("pen only", () => {
  const words = {
    type: "text",
    id: "w000000001",
    rev: 1,
    band: "",
    x: 200,
    y: 0,
    w: 300,
    ink: "ink",
    size: "body",
    html: "Words",
  } as const;
  const TOOL_IDS = [
    "pen",
    "marker",
    "eraser",
    "lasso",
    "text",
    "picture",
    "room",
    "hand",
    "pointer",
  ] as const;

  it.each(TOOL_IDS)("a finger does nothing on the paper: no way, no pinch, no tap (%s)", (tool) => {
    const model = new MemoryModel();
    model.apply({ kind: "add", elements: [{ ...words, band: model.doc.bands[2].id }] });
    const acts = model.acts.length;
    const told = { onGesture: vi.fn(), onNib: vi.fn(), onPlaceText: vi.fn(), onSelection: vi.fn() };
    mount(model, { tool, penOnly: true }, told);
    const before = [corner(), handle.toPage(100, 100)];
    draw("touch", 5, line(300, 500, 300, 200));
    down("touch", 5, [500, 400]);
    down("touch", 6, [700, 400]);
    move("touch", 5, [300, 400]);
    move("touch", 6, [900, 420]);
    up("touch", 5, [300, 400]);
    up("touch", 6, [900, 420]);
    for (const at of [
      [240, 100],
      [700, 600],
    ] as const) {
      down("touch", 7, at);
      wait(50);
      up("touch", 7, at);
    }
    wait(1_000);
    expect([corner(), handle.toPage(100, 100)]).toEqual(before);
    expect(model.acts).toHaveLength(acts);
    for (const one of Object.values(told)) expect(one).not.toHaveBeenCalled();
  });

  it("the pen writes beside a palm that came first, and a mouse writes too", () => {
    const model = new MemoryModel();
    mount(model, { penOnly: true });
    down("touch", 5, [700, 600]);
    move("touch", 5, [690, 590]);
    draw("pen", 1, line(100, 100, 200, 100));
    move("touch", 5, [600, 300]);
    draw("mouse", 2, line(100, 200, 200, 200));
    cancel("touch", 5, [600, 300]);
    expect(strokes(model)).toHaveLength(2);
    expect(corner().y).toBe(0);
  });

  it("the pen moves the page with the hand", () => {
    const model = new MemoryModel();
    mount(model, { tool: "hand", penOnly: true });
    down("pen", 1, [500, 500]);
    move("pen", 1, [500, 300]);
    expect(corner().y).toBe(200);
    up("pen", 1, [500, 300]);
    expect(model.acts).toEqual([]);
  });

  it("switched on while a finger moves the page, that ends where it is; off, the next finger moves it", () => {
    const model = new MemoryModel();
    const onGesture = vi.fn();
    const view = mount(model, {}, { onGesture });
    down("touch", 5, [500, 500]);
    move("touch", 5, [500, 400]);
    expect(corner().y).toBe(100);
    view.with({ penOnly: true });
    expect(onGesture).toHaveBeenLastCalledWith(null);
    move("touch", 5, [500, 200]);
    wait(1_000);
    expect(corner().y).toBe(100);
    view.with({});
    // The same finger rests until it lifts.
    move("touch", 5, [500, 100]);
    expect(corner().y).toBe(100);
    up("touch", 5, [500, 100]);
    down("touch", 6, [500, 500]);
    move("touch", 6, [500, 450]);
    expect(corner().y).toBe(150);
  });

  it("switched on while a finger draws keeps what it drew, and the pen's stroke goes on", () => {
    const model = new MemoryModel();
    const view = mount(model, { fingerDraws: true });
    down("touch", 5, [100, 400]);
    move("touch", 5, [200, 400]);
    view.with({ penOnly: true });
    move("touch", 5, [400, 400]);
    up("touch", 5, [400, 400]);
    expect(strokes(model).map((one) => one.points.slice(-2))).toEqual([[1000, 0]]);
    view.with({});
    down("pen", 1, [100, 100]);
    move("pen", 1, [150, 100]);
    view.with({ penOnly: true });
    move("pen", 1, [200, 100]);
    up("pen", 1, [200, 100]);
    expect(strokes(model)[1].points.slice(-2)).toEqual([1000, 0]);
  });

  it("the browser makes nothing of such a touch either, but a button on the paper is one", () => {
    const front = (
      <>
        <p data-testid="box">Words</p>
        <button type="button">Try again</button>
      </>
    );
    const view = mount(new MemoryModel(), { tool: "text", penOnly: true }, { front });
    const starts = (on: Element) => {
      down("touch", 5, [300, 300], { on });
      const event = new Event("touchstart", { bubbles: true, cancelable: true });
      on.dispatchEvent(event);
      up("touch", 5, [300, 300], { on });
      return event.defaultPrevented;
    };
    expect(starts(view.getByTestId("box"))).toBe(true);
    expect(starts(view.getByRole("button", { name: "Try again" }))).toBe(false);
    view.with({ tool: "text" });
    expect(starts(view.getByTestId("box"))).toBe(false);
  });
});

describe("the eraser", () => {
  const three = () => {
    const model = new MemoryModel();
    const view = mount(model);
    draw("pen", 1, line(100, 100, 300, 100));
    draw("pen", 1, line(100, 200, 300, 200));
    draw("pen", 1, line(100, 300, 300, 300));
    model.acts.length = 0;
    return { model, view };
  };

  it("takes whole strokes in one act that one undo gives back", () => {
    const { model, view } = three();
    view.with({ tool: "eraser" });
    draw("pen", 1, line(200, 60, 200, 230, 2));
    expect(strokes(model)).toHaveLength(1);
    expect(model.acts).toHaveLength(1);
    act(() => void model.undo());
    expect(strokes(model)).toHaveLength(3);
  });

  it("erases while the pen's button or its other end is used, then writes again", () => {
    for (const buttons of [2, 32, 3]) {
      const { model, view } = three();
      draw("pen", 1, line(200, 60, 200, 130), { buttons });
      expect(strokes(model)).toHaveLength(2);
      draw("pen", 1, line(500, 60, 500, 130));
      expect(strokes(model)).toHaveLength(3);
      view.unmount();
    }
  });

  it("changes over when the button goes down on the paper, losing nothing", () => {
    const { model } = three();
    down("pen", 1, [400, 100]);
    move("pen", 1, [450, 100]);
    move("pen", 1, [200, 90], { buttons: 3 });
    move("pen", 1, [200, 110], { buttons: 3 });
    move("pen", 1, [500, 400]);
    move("pen", 1, [550, 400]);
    up("pen", 1, [550, 400]);
    // Two lines are left of three, and both new ones.
    expect(strokes(model)).toHaveLength(4);
  });

  it("splits a stroke where it was touched, as one act", () => {
    const { model, view } = three();
    view.with({ tool: "eraser", eraser: { mode: "part", width: 20 } });
    draw("pen", 1, line(200, 80, 200, 120));
    expect(strokes(model)).toHaveLength(4);
    expect(model.acts).toHaveLength(1);
    const rests = strokes(model).filter((s) => pageY(model, s) === 100);
    expect(rests.map((s) => s.x).sort((a, b) => a - b)[0]).toBe(60);
    const ends = rests.map((s) => s.x + s.points[s.points.length - 2] / 10).sort((a, b) => a - b);
    expect(ends[0]).toBeCloseTo(160 - 11.2, 0);
    expect(rests.every((s) => s.pressure?.length === s.points.length / 2)).toBe(true);
    act(() => void model.undo());
    expect(strokes(model)).toHaveLength(3);
  });

  it("takes only highlights when told so", () => {
    const model = new MemoryModel();
    const view = mount(model);
    draw("pen", 1, line(100, 100, 300, 100));
    view.with({ tool: "marker" });
    draw("pen", 1, line(100, 100, 300, 100));
    view.with({ tool: "eraser", eraser: { mode: "mark", width: 20 } });
    draw("pen", 1, line(200, 60, 200, 130));
    expect(strokes(model).map((s) => s.kind)).toEqual(["pen"]);
  });

  it("does not take a stroke somebody moved under it", () => {
    const { model, view } = three();
    view.with({ tool: "eraser" });
    const target = strokes(model).find((s) => pageY(model, s) === 100) as StrokeElement;
    down("pen", 1, [200, 80]);
    move("pen", 1, [200, 100]);
    act(() => model.remote({ kind: "replace", elements: [{ ...target, x: 600 }] }));
    up("pen", 1, [200, 100]);
    expect(model.doc.elements.get(target.id)?.x).toBe(600);
  });
});

describe("the eraser and what others change under it", () => {
  const stroke = (id: string, band: string, points: number[]): StrokeElement => ({
    type: "stroke",
    id,
    rev: 1,
    band,
    x: 300,
    y: 4,
    kind: "pen",
    ink: "ink",
    width: 2.4,
    points,
    pressure: null,
  });
  const page = () => {
    const model = new MemoryModel();
    const ada = stroke("ada0000001", model.doc.bands[4].id, [0, 0, 100, 50, 200, 0]);
    model.remote({ kind: "add", elements: [ada] });
    mount(model, { tool: "eraser" });
    const [x, y] = [300 - corner().x + 10, 164 - corner().y + 2];
    return { model, ada, x, y };
  };

  it("leaves a stroke that somebody replaced under the resting tip, also when it lifts", () => {
    const { model, ada, x, y } = page();
    down("pen", 1, [x, y]);
    const green = { ...ada, ink: "green", points: [0, 0, 100, 50, 5000, 300] } as const;
    act(() => {
      model.remote({ kind: "replace", elements: [{ ...green, points: [...green.points] }] });
      model.remote({ kind: "room", before: model.doc.bands[1].id, count: 2 });
    });
    up("pen", 1, [x, y]);
    expect(strokes(model)).toMatchObject([{ id: ada.id, ink: "green" }]);
  });

  it("does not reach what came or changed during the drag; the next one does", () => {
    const { model, ada, x, y } = page();
    down("pen", 1, [x, y - 60]);
    act(() =>
      model.remote({
        kind: "add",
        elements: [stroke("ben0000001", ada.band, [0, 20, 100, 70, 200, 20])],
      }),
    );
    act(() => model.remote({ kind: "replace", elements: [{ ...ada, ink: "red" }] }));
    move("pen", 1, [x, y + 60]);
    up("pen", 1, [x, y + 60]);
    expect(strokes(model)).toHaveLength(2);
    draw("pen", 1, line(x, y - 60, x, y + 60));
    expect(strokes(model)).toHaveLength(0);
  });
});

describe("shapes", () => {
  it("makes a line of a held stroke; one undo gives the writing back, the next takes it", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 100]);
    for (const at of line(110, 102, 300, 103)) {
      move("pen", 1, at);
    }
    wait(470);
    move("pen", 1, [301, 103]);
    wait(20);
    up("pen", 1, [301, 103]);
    expect(strokes(model)[0]).toMatchObject({ kind: "shape", pressure: null });
    expect(strokes(model)[0].points).toHaveLength(4);
    act(() => void model.undo());
    expect(strokes(model)[0].kind).toBe("pen");
    act(() => void model.undo());
    expect(strokes(model)).toHaveLength(0);
  });

  it("goes on by hand after eight pixels, and never with the setting off", () => {
    const model = new MemoryModel();
    const view = mount(model);
    const hold = (then: Spot[]) => {
      down("pen", 1, [100, 100]);
      for (const at of line(110, 100, 300, 100)) {
        move("pen", 1, at);
      }
      wait(600);
      for (const at of then) {
        move("pen", 1, at);
      }
      up("pen", 1, then[then.length - 1] ?? [300, 100]);
    };
    hold([[300, 150]]);
    expect(strokes(model)[0].kind).toBe("pen");
    view.with({ shapeHold: false });
    hold([]);
    expect(strokes(model).map((s) => s.kind)).toEqual(["pen", "pen"]);
  });
});

describe("choosing and moving", () => {
  const text: TextElement = {
    type: "text",
    id: "t000000001",
    rev: 1,
    band: "",
    x: 400,
    y: 0,
    w: 240,
    ink: "ink",
    size: "body",
    html: "Words",
  };
  const page = () => {
    const model = new MemoryModel();
    const onSelection = vi.fn();
    const onSelectionBounds = vi.fn();
    const onSelectionLost = vi.fn();
    const view = mount(model, {}, { onSelection, onSelectionBounds, onSelectionLost });
    draw("pen", 1, line(140, 100, 240, 100));
    draw("pen", 1, line(140, 300, 240, 300));
    act(() => model.remote({ kind: "add", elements: [{ ...text, band: model.doc.bands[2].id }] }));
    model.acts.length = 0;
    view.with({ tool: "lasso" });
    return { model, view, onSelection, onSelectionBounds, onSelectionLost };
  };
  const loop: Spot[] = [
    [100, 60],
    [800, 60],
    [800, 150],
    [100, 150],
    [100, 60],
  ];

  it("takes ink and words together and moves them in one act, each into its band", () => {
    const { model, onSelection, onSelectionBounds } = page();
    draw("pen", 1, loop);
    expect(onSelection.mock.lastCall?.[0]).toHaveLength(2);
    wait(50);
    expect(onSelectionBounds.mock.lastCall?.[0]).toMatchObject({ y: expect.any(Number) });
    down("pen", 1, [300, 110]);
    move("pen", 1, [330, 200]);
    wait(20);
    expect(onSelectionBounds).toHaveBeenLastCalledWith(null);
    up("pen", 1, [330, 200]);
    expect(model.acts).toHaveLength(1);
    const words = model.doc.elements.get(text.id);
    expect(words).toMatchObject({ x: 430, y: 10, band: model.doc.bands[4].id, rev: 2 });
    act(() => void model.undo());
    expect(model.doc.elements.get(text.id)).toMatchObject({ x: 400, y: 0 });
  });

  it("scales about the opposite corner", () => {
    const { model } = page();
    draw("pen", 1, [[190, 100]]);
    down("pen", 1, [246 + 16, 100 + 22 + 16]);
    up("pen", 1, [246 + 16, 100 + 22 + 16]);
    // The frame of a flat line is 44 high: its lower right corner stands at 247, 122.
    draw("pen", 1, [[190, 100]]);
    down("pen", 1, [262, 137]);
    move("pen", 1, [262 + 100, 137 + 22]);
    up("pen", 1, [262 + 100, 137 + 22]);
    const [stroke] = strokes(model).filter((s) => pageY(model, s) < 150);
    expect(stroke.width).toBeGreaterThan(4);
    expect(stroke.points[stroke.points.length - 2]).toBeGreaterThan(1700);
  });

  it("copies, pastes, colours and deletes by one act each", () => {
    const { model, onSelection } = page();
    draw("pen", 1, [[190, 100]]);
    act(() => handle.duplicateSelection());
    expect(strokes(model)).toHaveLength(3);
    const copy = model.doc.elements.get(onSelection.mock.lastCall?.[0][0]) as StrokeElement;
    expect([copy.x, pageY(model, copy)]).toEqual([120, 140]);
    act(() => handle.recolourSelection("red"));
    expect(model.doc.elements.get(copy.id)).toMatchObject({ ink: "red" });
    act(() => handle.deleteSelection());
    expect(strokes(model)).toHaveLength(2);
    expect(model.acts).toHaveLength(3);
    expect(onSelection).toHaveBeenLastCalledWith([]);
  });

  it("pastes what was copied here and nothing a stranger put on the clipboard", () => {
    const { model } = page();
    draw("pen", 1, [[190, 100]]);
    const data = new Map<string, string>();
    const clipboard = (name: string) => {
      const event = new Event(name, { bubbles: true, cancelable: true });
      Object.defineProperty(event, "clipboardData", {
        value: {
          setData: (type: string, value: string) => data.set(type, value),
          getData: (type: string) => data.get(type) ?? "",
        },
      });
      act(() => void node.dispatchEvent(event));
      return event;
    };
    clipboard("copy");
    clipboard("paste");
    expect(strokes(model)).toHaveLength(3);
    for (const type of data.keys()) {
      data.set(type, "not ours");
    }
    clipboard("paste");
    data.clear();
    expect(clipboard("paste").defaultPrevented).toBe(false);
    expect(strokes(model)).toHaveLength(3);
  });

  it("gives way when somebody else changes what is being dragged", () => {
    const { model, onSelectionLost, onSelection } = page();
    draw("pen", 1, [[190, 100]]);
    const id = onSelection.mock.lastCall?.[0][0];
    const stroke = model.doc.elements.get(id) as StrokeElement;
    down("pen", 1, [190, 100]);
    move("pen", 1, [190, 400]);
    act(() => model.remote({ kind: "replace", elements: [{ ...stroke, x: 700 }] }));
    up("pen", 1, [190, 400]);
    expect(onSelectionLost).toHaveBeenCalledTimes(1);
    expect(model.doc.elements.get(id)).toMatchObject({ x: 700 });
    expect(model.acts).toEqual([]);
  });

  it("drops the selection by Escape and the gesture first", () => {
    const { model, onSelection } = page();
    const pressEscape = () => {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      act(() => void node.dispatchEvent(event));
      return event.defaultPrevented;
    };
    draw("pen", 1, [[190, 100]]);
    down("pen", 1, [190, 100]);
    move("pen", 1, [190, 400]);
    expect(pressEscape()).toBe(true);
    up("pen", 1, [190, 400]);
    expect(model.acts).toEqual([]);
    expect(pressEscape()).toBe(true);
    expect(onSelection).toHaveBeenLastCalledWith([]);
    expect(pressEscape()).toBe(false);
  });
});

describe("room", () => {
  const page = () => {
    const model = new MemoryModel();
    const onRoom = vi.fn();
    const view = mount(model, {}, { onRoom });
    draw("pen", 1, line(140, 100, 240, 100));
    draw("pen", 1, line(140, 300, 240, 300));
    model.acts.length = 0;
    view.with({ tool: "room" });
    const heights = () =>
      strokes(model)
        .map((s) => pageY(model, s))
        .sort((a, b) => a - b);
    return { model, view, onRoom, heights };
  };

  it("pushes down what is below the line by whole rows, in one act", () => {
    const { model, onRoom, heights } = page();
    const local = strokes(model).map((s) => [s.band, s.y]);
    draw("pen", 1, line(600, 205, 600, 205 + 82));
    expect(heights()).toEqual([100, 380]);
    expect(model.doc.bands).toHaveLength(42);
    expect(model.acts).toHaveLength(1);
    expect(onRoom).toHaveBeenCalledWith(2);
    // No stroke was written again.
    expect(strokes(model).map((s) => [s.band, s.y])).toEqual(local);
    act(() => void model.undo());
    expect(heights()).toEqual([100, 300]);
  });

  it("puts in one row for a tap and none for a drag back to where it began", () => {
    const { model, heights } = page();
    draw("pen", 1, [[600, 200]]);
    expect(heights()).toEqual([100, 340]);
    draw("pen", 1, [
      [600, 200],
      [600, 280],
      [600, 201],
    ]);
    expect(heights()).toEqual([100, 340]);
    expect(model.acts).toHaveLength(1);
  });

  it("closes only empty rows and says so", () => {
    const { model, heights, onRoom } = page();
    down("pen", 1, [600, 280]);
    move("pen", 1, [600, 20]);
    wait(20);
    expect(node.textContent).toContain("Only empty rows can be removed.");
    up("pen", 1, [600, 20]);
    // Rows 3 to 6 were free between the row of the first stroke and the line.
    expect(heights()).toEqual([100, 140]);
    expect(model.doc.bands).toHaveLength(36);
    expect(onRoom).toHaveBeenCalledWith(-4);
  });

  it("counts against the page as it is when the pen lifts", () => {
    const { model, heights } = page();
    down("pen", 1, [600, 280]);
    move("pen", 1, [600, 160]);
    const [first] = strokes(model);
    act(() =>
      model.remote({
        kind: "add",
        elements: [{ ...first, id: "other00001", band: model.doc.bands[5].id, y: 10 }],
      }),
    );
    up("pen", 1, [600, 160]);
    // Somebody wrote in row 5 meanwhile: only row 6 is free.
    expect(heights()).toEqual([100, 210, 260]);
  });

  it("restores the view and the page when it is cancelled", () => {
    const { model } = page();
    down("pen", 1, [600, 200]);
    move("pen", 1, [600, 400]);
    cancel("pen", 1, [600, 400]);
    expect(model.acts).toEqual([]);
    wait(20);
    expect(node.textContent).not.toContain("row");
  });

  it("has a grip on the desk beside the page, away from where one writes", () => {
    const { model, view, heights } = page();
    view.with({ tool: "pen" });
    const grip = view.getByLabelText("Make room");
    hover([1230, 205]);
    expect(grip.style.display).toBe("none");
    hover([1250, 205]);
    expect(grip.style.display).toBe("");
    down("pen", 1, [1250, 205], { on: grip });
    move("pen", 1, [1250, 285]);
    up("pen", 1, [1250, 285]);
    expect(heights()).toEqual([100, 380]);
    expect(strokes(model)).toHaveLength(2);
  });

  it("adds and removes a row without a drag", () => {
    const { model } = page();
    expect(handle.changeRows(1)).toBe(1);
    expect(model.doc.bands).toHaveLength(41);
    expect(handle.changeRows(-1)).toBe(-1);
    expect(model.doc.bands).toHaveLength(40);
  });
});

describe("the page and the view", () => {
  it("grows when one writes near its end, undone together with the stroke", () => {
    const model = new MemoryModel();
    mount(model);
    act(() => handle.scrollToElement("none"));
    draw("pen", 1, line(100, 700, 200, 700));
    expect(model.doc.bands).toHaveLength(40);
    down("mouse", 9, [600, 700], { button: 1 });
    move("mouse", 9, [600, -100], { button: 1 });
    up("mouse", 9, [600, -100]);
    wait(1000);
    expect(corner().y).toBe(800);
    draw("pen", 1, line(100, 600, 200, 600));
    expect(model.doc.bands).toHaveLength(60);
    act(() => void model.undo());
    expect(model.doc.bands).toHaveLength(40);
    expect(strokes(model)).toHaveLength(1);
  });

  const writeLow = () => draw("pen", 1, line(100, 750, 200, 750));

  it("moves up after a rest at the bottom, by whole rows", () => {
    mount(new MemoryModel());
    writeLow();
    penLeaves([200, 750]);
    wait(300);
    expect(corner().y).toBe(0);
    wait(300);
    expect(corner().y).toBe(240);
  });

  it("waits while the pen hovers", () => {
    mount(new MemoryModel());
    writeLow();
    for (let i = 0; i < 10; i += 1) {
      hover([200 + i, 700]);
      wait(100);
    }
    expect(corner().y).toBe(0);
    penLeaves([210, 700]);
    wait(600);
    expect(corner().y).toBe(240);
  });

  it("stays when the person scrolled, wrote higher up, or wants no such thing", () => {
    const model = new MemoryModel();
    const view = mount(model);
    writeLow();
    penLeaves([200, 750]);
    act(() => void node.dispatchEvent(new WheelEvent("wheel", { deltaY: 30, cancelable: true })));
    wait(1000);
    expect(corner().y).toBe(30);
    draw("pen", 1, line(100, 400, 200, 400));
    penLeaves([200, 400]);
    wait(1000);
    expect(corner().y).toBe(30);
    view.with({ follow: false });
    writeLow();
    penLeaves([200, 750]);
    wait(1000);
    expect(corner().y).toBe(30);
  });

  it("keeps what one looks at when others make room above it, and shows room made in sight", () => {
    const model = new MemoryModel();
    mount(model);
    act(() => void node.dispatchEvent(new WheelEvent("wheel", { deltaY: 410, cancelable: true })));
    wait(200);
    const { bands } = model.doc;
    act(() => model.remote({ kind: "room", before: bands[2].id, count: 3 }));
    expect(corner().y).toBe(530);
    act(() => model.remote({ kind: "room", before: bands[20].id, count: 3 }));
    expect(corner().y).toBe(530);
    act(() => model.remote({ kind: "close", bands: [bands[4].id] }));
    expect(corner().y).toBe(490);
  });

  it("keeps ink under the pen while others make room above it", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 400]);
    move("pen", 1, [150, 400]);
    act(() => model.remote({ kind: "room", before: model.doc.bands[3].id, count: 2 }));
    move("pen", 1, [200, 400]);
    up("pen", 1, [200, 400]);
    const [stroke] = strokes(model);
    // Straight on the screen, and in the band it was begun in.
    expect(stroke.points.filter((_, i) => i % 2 === 1).every((y) => y === 0)).toBe(true);
    expect(pageY(model, stroke)).toBe(480);
    expect(corner().y).toBe(80);
  });

  it("scrolls, zooms and undoes by keys", () => {
    const model = new MemoryModel();
    mount(model);
    const press = (key: string, more = {}) =>
      act(
        () =>
          void node.dispatchEvent(
            new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more }),
          ),
      );
    press("ArrowDown");
    expect(corner().y).toBe(60);
    press("Home");
    expect(corner().y).toBe(0);
    press("+");
    expect(handle.toPage(125, 0).x - corner().x).toBeCloseTo(100);
    press("0");
    expect(corner().x).toBe(-40);
    draw("pen", 1, line(100, 100, 200, 100));
    press("z", { ctrlKey: true });
    expect(strokes(model)).toHaveLength(0);
    press("z", { ctrlKey: true, shiftKey: true });
    expect(strokes(model)).toHaveLength(1);
  });

  it("takes no key from someone who types in a box", () => {
    const model = new MemoryModel();
    const view = mount(model, {}, { children: <textarea aria-label="Box" /> });
    draw("pen", 1, line(100, 100, 200, 100));
    const box = view.getByLabelText("Box");
    const event = new KeyboardEvent("keydown", {
      key: "z",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    act(() => void box.dispatchEvent(event));
    expect(event.defaultPrevented).toBe(false);
    expect(strokes(model)).toHaveLength(1);
  });

  it("asks for a text box on free paper only", () => {
    const onPlaceText = vi.fn();
    mount(new MemoryModel(), { tool: "text" }, { onPlaceText });
    draw("pen", 1, [[140, 200]]);
    expect(onPlaceText).toHaveBeenCalledWith({ x: 100, y: 200 });
    wait(400);
    penLeaves([140, 200]);
    wait(400);
    down("touch", 5, [240, 300]);
    up("touch", 5, [240, 300]);
    expect(onPlaceText).toHaveBeenLastCalledWith({ x: 200, y: 300 });
    draw("pen", 1, [[10, 200]]);
    expect(onPlaceText).toHaveBeenCalledTimes(2);
  });
});

describe.each([
  true,
  false,
])("the Text tool under a finger, with finger drawing %s", (fingerDraws) => {
  const onPlaceText = vi.fn();
  const onSelection = vi.fn();
  const words = () => {
    const model = new MemoryModel();
    const view = mount(model, { fingerDraws }, { onPlaceText, onSelection });
    draw("mouse", 1, line(300, 300, 400, 300));
    const [{ id }] = strokes(model);
    view.with({ fingerDraws, tool: "text" });
    act(() => handle.select([id]));
    onSelection.mockClear();
    onPlaceText.mockClear();
    return view;
  };

  it("opens one box where it was tapped, and lets go of what was selected", () => {
    words();
    draw("touch", 5, [[640, 500]]);
    wait(400);
    expect(onPlaceText.mock.calls).toEqual([[{ x: 600, y: 500 }]]);
    expect(onSelection).toHaveBeenLastCalledWith([]);
  });

  it("moves the page, opens no box and keeps what is selected", () => {
    words();
    const { y } = corner();
    draw("touch", 5, line(640, 600, 640, 300));
    wait(400);
    expect(corner().y).toBeGreaterThan(y);
    expect(onPlaceText).not.toHaveBeenCalled();
    expect(onSelection).not.toHaveBeenCalled();
  });

  it("opens no box when a second finger comes", () => {
    words();
    down("touch", 5, [500, 400]);
    down("touch", 6, [700, 400]);
    move("touch", 5, [400, 400]);
    move("touch", 6, [800, 400]);
    up("touch", 5, [400, 400]);
    up("touch", 6, [800, 400]);
    wait(400);
    expect(onPlaceText).not.toHaveBeenCalled();
    expect(onSelection).not.toHaveBeenCalled();
  });

  it("opens no box beside the paper, nor above it while a pull springs back", () => {
    words();
    draw("touch", 5, [[10, 500]]);
    wait(400);
    draw("touch", 6, line(640, 200, 640, 400));
    // Caught before the page is at rest again: the desk still shows above the paper.
    down("touch", 7, [640, 5]);
    const { y } = handle.toPage(640, 5);
    up("touch", 7, [640, 5]);
    expect(y).toBeLessThan(0);
    expect(onPlaceText).not.toHaveBeenCalled();
  });

  it("a pen and a mouse open theirs as they touch", () => {
    words();
    down("pen", 1, [640, 500]);
    expect(onPlaceText).toHaveBeenCalledTimes(1);
    up("pen", 1, [640, 500]);
    wait(400);
    penLeaves([640, 500]);
    down("mouse", 2, [740, 500]);
    expect(onPlaceText).toHaveBeenCalledTimes(2);
  });
});

describe("the native layer", () => {
  it("gets the style before the pen comes and is told when the ink is dry", () => {
    const native = {
      drawing: true,
      setStyle: vi.fn(),
      dried: vi.fn(),
      hide: vi.fn(),
      release: vi.fn(),
      subscribe: vi.fn(() => () => {}),
    };
    const model = new MemoryModel();
    const view = mount(model, {}, { native });
    expect(native.setStyle.mock.lastCall?.[0].pen).toMatchObject({ width: 2.4, opacity: 1 });
    native.dried.mockImplementation(() => expect(strokes(model)).toHaveLength(1));
    const styles = native.setStyle.mock.calls.length;
    const drawn = calls.fill;
    down("pen", 1, [100, 100]);
    move("pen", 1, [200, 100]);
    // The page itself draws no wet ink, and says nothing while the pen is down.
    expect(calls.fill).toBe(drawn);
    wait(50);
    expect(native.setStyle).toHaveBeenCalledTimes(styles);
    up("pen", 1, [200, 100]);
    expect(native.dried).toHaveBeenCalledTimes(1);
    view.with({ tool: "marker" });
    wait(50);
    expect(native.setStyle.mock.lastCall?.[0].pen).toMatchObject({ width: 32, opacity: 0.65 });
    view.with({ tool: "lasso" });
    wait(50);
    expect(native.setStyle.mock.lastCall?.[0].pen).toBeNull();
    view.unmount();
    expect(native.release).toHaveBeenCalled();
  });
});

describe("while others work on the page", () => {
  const two = (tool: ToolState["tool"], more: Partial<ToolState> = {}) => {
    const model = new MemoryModel();
    const view = mount(model);
    draw("pen", 1, line(100, 300, 300, 300));
    model.acts.length = 0;
    view.with({ tool, ...more });
    return model;
  };
  const roomAbove = (model: MemoryModel) =>
    act(() => model.remote({ kind: "room", before: model.doc.bands[2].id, count: 2 }));

  it("leaves the rests of a stroke beside each other when rows come above them", () => {
    const model = two("eraser", { eraser: { mode: "part", width: 20 } });
    down("pen", 1, [200, 280]);
    move("pen", 1, [200, 300]);
    roomAbove(model);
    up("pen", 1, [200, 300]);
    expect(strokes(model).map((s) => pageY(model, s))).toEqual([380, 380]);
  });

  it("keeps a dragged selection under the pen when rows come above it", () => {
    const model = new MemoryModel();
    const words: TextElement = {
      type: "text",
      id: "t000000001",
      rev: 1,
      band: model.doc.bands[7].id,
      x: 100,
      y: 0,
      w: 240,
      ink: "ink",
      size: "body",
      html: "Words",
    };
    model.remote({ kind: "add", elements: [words] });
    const box = <div data-element={words.id}>Words</div>;
    const view = mount(model, { tool: "lasso" }, { children: box });
    draw("pen", 1, [[200, 300]]);
    down("pen", 1, [200, 300]);
    move("pen", 1, [200, 340]);
    expect(view.getByText("Words").style.transform).toBe("translate(0px, 40px)");
    roomAbove(model);
    // It stands 80 lower on the page now, and the page went along: nothing moved under the pen.
    expect(view.getByText("Words").style.transform).toBe("translate(0px, 40px)");
    expect(corner().y).toBe(80);
    up("pen", 1, [200, 340]);
    expect(view.getByText("Words").style.transform).toBe("");
    const now = model.doc.elements.get(words.id);
    expect(model.doc.bands.findIndex((b) => b.id === now?.band) * 40 + (now?.y ?? 0)).toBe(400);
  });
});

describe("what must not cost ink", () => {
  it("writes with the pen though a mouse's stroke never ended", () => {
    const model = new MemoryModel();
    mount(model);
    down("mouse", 9, [100, 100]);
    move("mouse", 9, [200, 100]);
    draw("pen", 1, line(100, 200, 200, 200));
    expect(strokes(model).map((s) => pageY(model, s))).toEqual([100, 200]);
  });

  it("goes on with a stroke when the window loses its focus", () => {
    const model = new MemoryModel();
    mount(model);
    down("pen", 1, [100, 100]);
    move("pen", 1, [150, 100]);
    act(() => void window.dispatchEvent(new Event("blur")));
    move("pen", 1, [250, 100]);
    up("pen", 1, [250, 100]);
    expect(strokes(model)).toHaveLength(1);
    expect(strokes(model)[0].points.slice(-2)).toEqual([1500, 0]);
  });

  it("keeps the ink a stroke was begun with", () => {
    const model = new MemoryModel();
    const view = mount(model);
    down("pen", 1, [100, 100]);
    view.with({ pen: { ink: "red", width: 8 } });
    up("pen", 1, [200, 100]);
    expect(strokes(model)[0]).toMatchObject({ ink: "blue", width: 2.4 });
  });
});

it("moves up also where nobody says that the pen left", () => {
  mount(new MemoryModel());
  draw("pen", 1, line(100, 750, 200, 750));
  wait(1000);
  expect(corner().y).toBe(0);
  wait(1500);
  expect(corner().y).toBe(240);
});

it("fits a board once when the paper becomes one", () => {
  const model = new MemoryModel();
  mount(model);
  act(() => void model.apply({ kind: "meta", meta: { template: "board", width: 2400 } }));
  wait(50);
  expect(handle.toPage(1280 - 16, 0).x).toBeCloseTo(2400, 0);
  expect(handle.toPage(16, 0).x).toBeCloseTo(0, 0);
});

describe("the right to write goes while the pen is down", () => {
  it("keeps the stroke here, tells nobody of it, and sends nothing", () => {
    const inner = new MemoryModel();
    const done = vi.fn();
    let may = true;
    const model = watchedModel(inner, done, () => may, true);
    const onTouch = vi.fn();
    mount(model, {}, { onTouch });
    down("pen", 1, [100, 100]);
    move("pen", 1, [200, 100]);
    may = false;
    up("pen", 1, [200, 100]);
    expect(strokes(model)[0].points.slice(-2)).toEqual([1000, 0]);
    expect(done).toHaveBeenCalledTimes(1);
    // The last word: it is kept, not to be sent.
    expect(done.mock.calls[0][3]).toBe(true);
    expect(onTouch).not.toHaveBeenCalled();
  });

  it("says nothing of an act that nobody took", () => {
    const inner = new MemoryModel();
    let may = true;
    const model = watchedModel(inner, vi.fn(), () => may);
    const onTouch = vi.fn();
    const onRoom = vi.fn();
    const view = mount(model, {}, { onTouch, onRoom });
    draw("pen", 1, line(100, 100, 200, 100));
    onTouch.mockClear();
    may = false;
    view.with({ tool: "eraser" });
    draw("pen", 1, line(150, 60, 150, 130));
    view.with({ tool: "room" });
    draw("pen", 1, [[600, 300]]);
    expect(strokes(model)).toHaveLength(1);
    expect(onTouch).not.toHaveBeenCalled();
    expect(onRoom).not.toHaveBeenCalled();
  });
});

describe("nothing but the nib decides where ink lies", () => {
  const start = () => {
    const model = new MemoryModel();
    const view = mount(model);
    down("pen", 1, [300, 150]);
    move("pen", 1, [350, 250]);
    return { model, view, band: model.doc.bands[3].id };
  };
  const landed = (model: MemoryModel, band: string) => {
    up("pen", 1, [400, 260]);
    expect(strokes(model)[0]).toMatchObject({ band, x: 260, y: 30 });
    expect(strokes(model)[0].points.slice(-2)).toEqual([1000, 1100]);
  };

  it("stays in the band of the first touch when rows come in between that and the pen", () => {
    const { model, band } = start();
    act(() => model.remote({ kind: "room", before: model.doc.bands[5].id, count: 2 }));
    landed(model, band);
  });

  it("is not moved by a turned device, whose new view waits for the pen", () => {
    const { model, band } = start();
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(800);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(1280);
    act(resize);
    landed(model, band);
    expect(handle.toPage(800, 0).x).toBeCloseTo(1200);
  });

  it("is not moved by a zoom, a scroll or another paper meanwhile", () => {
    const { model, band } = start();
    act(() => {
      handle.zoomTo(1.25);
      handle.fitWidth();
      handle.scrollToElement("none");
    });
    act(() => model.remote({ kind: "meta", meta: { template: "board", width: 2400 } }));
    act(() => handle.fitWidth());
    landed(model, band);
    // Then the wider paper is shown whole.
    wait(50);
    expect(handle.toPage(1264, 0).x).toBeCloseTo(2400, 0);
  });

  it("ends a stroke whose capture is lost with its last reading, not with that event's place", () => {
    const { model } = start();
    send("lostpointercapture", "pen", 1, [0, 0, 0], { buttons: 0 });
    expect(strokes(model)[0].points.slice(-2)).toEqual([500, 1000]);
  });

  it("ends a stroke whose pen went up unheard before the pen moves on above the paper", () => {
    const { model } = start();
    hover([900, 600]);
    expect(strokes(model)[0].points.slice(-2)).toEqual([500, 1000]);
    draw("pen", 1, line(900, 600, 950, 600));
    expect(strokes(model)).toHaveLength(2);
  });

  it("rubs out nothing on the way of a pen that no longer touches", () => {
    const model = new MemoryModel();
    const view = mount(model);
    draw("pen", 1, line(300, 100, 340, 100));
    draw("pen", 1, line(700, 100, 740, 100));
    view.with({ tool: "eraser" });
    down("pen", 1, [320, 80]);
    move("pen", 1, [320, 100]);
    hover([720, 100]);
    down("pen", 1, [900, 500]);
    up("pen", 1, [900, 500]);
    expect(strokes(model).map((s) => s.x)).toEqual([660]);
  });
});

it("keeps a board wide for ink that was under the pen when somebody made a sheet of it", () => {
  const model = new MemoryModel({ template: "board", width: 2400 });
  const onSay = vi.fn();
  mount(model, {}, { onSay });
  // The board is shown at 1248/2400.
  const start = handle.toPage(900, 180);
  const end = handle.toPage(1060, 180);
  down("pen", 1, [900, 180]);
  move("pen", 1, [960, 180]);
  act(() => model.remote({ kind: "meta", meta: { template: "ruled", width: 1200 } }));
  move("pen", 1, [1010, 180]);
  up("pen", 1, [1060, 180]);
  const [stroke] = strokes(model);
  expect(stroke.x).toBeCloseTo(start.x, 0);
  expect(stroke.x + stroke.points[stroke.points.length - 2] / 10).toBeCloseTo(end.x, 0);
  expect(model.doc.meta).toMatchObject({ template: "ruled", width: 2400 });
  expect(onSay).toHaveBeenCalledWith("Kept the board wide to show all your work.");
  expect(model.acts).toHaveLength(1);
});

it("lets a board become a sheet when the ink under the pen has room on it", () => {
  const model = new MemoryModel({ template: "board", width: 2400 });
  mount(model);
  down("pen", 1, [200, 180]);
  act(() => model.remote({ kind: "meta", meta: { template: "ruled", width: 1200 } }));
  up("pen", 1, [300, 180]);
  expect(strokes(model)).toHaveLength(1);
  expect(model.doc.meta.width).toBe(1200);
});

it("shows the same middle on a turned device, and the same top in a window that only became lower", () => {
  mount(new MemoryModel({}, 115));
  act(() => handle.scrollBy(0, 1100));
  const middle = handle.toPage(640, 400);
  const size = (width: number, height: number) => {
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(height);
    act(resize);
    wait(20);
  };
  size(800, 1280);
  expect(handle.toPage(400, 640).y).toBeCloseTo(middle.y, 0);
  size(1280, 800);
  expect(handle.toPage(640, 400).y).toBeCloseTo(middle.y, 0);
  const top = corner().y;
  size(1280, 450);
  expect(corner().y).toBe(top);
});

describe("below the page's last row", () => {
  it("writes, grows and undoes in one act, each thing in the band where it stands", () => {
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(800);
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(1280);
    const model = new MemoryModel();
    mount(model);
    // Scale 2/3: 1600 units of page end at pixel 1067, the paper goes on to the end of the window.
    draw("pen", 1, line(200, 1200, 300, 1200));
    expect(model.acts).toHaveLength(1);
    const [stroke] = strokes(model);
    expect(stroke.band).toBe(model.doc.bands[45].id);
    expect(stroke.y).toBe(0);
    act(() => void model.undo());
    expect(model.doc.bands).toHaveLength(40);
    expect(model.canUndo).toBe(false);
  });
});

it("reads the heights of text boxes once for an act, and not at all for ink alone", () => {
  const model = new MemoryModel();
  const bands = model.doc.bands;
  const elements: PageElement[] = Array.from({ length: 300 }, (_, i) => ({
    type: "stroke",
    id: `s${String(i).padStart(9, "0")}`,
    rev: 1,
    band: bands[2 + (i % 10)].id,
    x: 100 + i,
    y: 5,
    kind: "pen",
    ink: "ink",
    width: 2,
    points: [0, 0, 50, 50],
    pressure: null,
  }));
  model.remote({ kind: "add", elements });
  mount(model, { tool: "lasso" });
  const heights = vi.spyOn(Stage.prototype, "heights");
  act(() => handle.select(elements.map((e) => e.id)));
  down("pen", 1, [300, 200]);
  move("pen", 1, [320, 220]);
  up("pen", 1, [320, 220]);
  wait(50);
  expect(model.acts).toHaveLength(1);
  expect(heights).not.toHaveBeenCalled();
  act(() =>
    model.remote({
      kind: "add",
      elements: [
        {
          type: "text",
          id: "t000000001",
          rev: 1,
          band: bands[3].id,
          x: 100,
          y: 0,
          w: 200,
          ink: "ink",
          size: "body",
          html: "Words",
        },
      ],
    }),
  );
  act(() => handle.select(["t000000001", ...elements.map((e) => e.id)]));
  down("pen", 1, [300, 200]);
  move("pen", 1, [320, 220]);
  heights.mockClear();
  up("pen", 1, [320, 220]);
  // Once to put them down, once to show the frame around them.
  expect(heights.mock.calls.length).toBeLessThanOrEqual(2);
});

describe("a selection somebody else changes", () => {
  it("is given up and told, so that nothing deletes their work", () => {
    const model = new MemoryModel();
    const onSelection = vi.fn();
    const onSelectionLost = vi.fn();
    const view = mount(model, {}, { onSelection, onSelectionLost });
    draw("pen", 1, line(140, 100, 240, 100));
    draw("pen", 1, line(140, 300, 240, 300));
    view.with({ tool: "lasso" });
    const [mine, other] = strokes(model);
    act(() => handle.select([mine.id]));
    act(() => model.remote({ kind: "replace", elements: [{ ...other, x: 500 }] }));
    act(() => model.remote({ kind: "room", before: model.doc.bands[1].id, count: 1 }));
    expect(onSelectionLost).not.toHaveBeenCalled();
    act(() => model.remote({ kind: "replace", elements: [{ ...mine, x: 500 }] }));
    expect(onSelectionLost).toHaveBeenCalledTimes(1);
    expect(onSelection).toHaveBeenLastCalledWith([]);
    act(() => handle.deleteSelection());
    expect(strokes(model)).toHaveLength(2);
  });

  it("is given up also while one adds to it with a loop", () => {
    const model = new MemoryModel();
    const onSelection = vi.fn();
    const onSelectionLost = vi.fn();
    const view = mount(model, {}, { onSelection, onSelectionLost });
    draw("pen", 1, line(140, 100, 240, 100));
    view.with({ tool: "lasso" });
    const [mine] = strokes(model);
    act(() => handle.select([mine.id]));
    down("pen", 1, [800, 480], { shiftKey: true });
    act(() => model.remote({ kind: "replace", elements: [{ ...mine, x: 500 }] }));
    up("pen", 1, [800, 480]);
    expect(onSelectionLost).toHaveBeenCalledTimes(1);
    expect(onSelection).toHaveBeenLastCalledWith([]);
    act(() => handle.deleteSelection());
    expect(strokes(model)[0]).toMatchObject({ x: 500 });
  });

  it("stays through one's own undo", () => {
    const model = new MemoryModel();
    const onSelectionLost = vi.fn();
    const view = mount(model, {}, { onSelectionLost });
    draw("pen", 1, line(140, 100, 240, 100));
    view.with({ tool: "lasso" });
    act(() => handle.select([strokes(model)[0].id]));
    act(() => handle.recolourSelection("red"));
    act(() => void model.undo());
    expect(onSelectionLost).not.toHaveBeenCalled();
  });
});

describe("copies between pages", () => {
  const picture: ImageElement = {
    type: "image",
    id: "i000000001",
    rev: 1,
    band: "",
    x: 100,
    y: 0,
    w: 200,
    h: 100,
    src: "assets/one.png",
    alt: "Lake",
  };
  const clipboardOf = (scope: string, files: Record<string, Blob> = {}) => ({
    scope,
    picture: vi.fn(async (src: string) => files[src] ?? null),
    addPicture: vi.fn(async (file: Blob) => `assets/stored${file.size}.png`),
  });
  const data = new Map<string, string>();
  const clip = async (name: "copy" | "paste") => {
    const event = new Event(name, { bubbles: true, cancelable: true });
    const clipboardData = {
      setData: (type: string, value: string) => data.set(type, value),
      getData: (type: string) => data.get(type) ?? "",
    };
    Object.defineProperty(event, "clipboardData", { value: clipboardData });
    await act(async () => {
      node.dispatchEvent(event);
      for (let i = 0; i < 12; i += 1) {
        await Promise.resolve();
      }
    });
  };
  /** A page with a stroke, words and a picture, all of it copied; then closed. */
  const copied = async (from: PageClipboard) => {
    const model = new MemoryModel();
    const view = mount(model, { tool: "lasso" }, { clipboard: from });
    act(() =>
      model.remote({
        kind: "add",
        elements: [
          { ...picture, band: model.doc.bands[30].id },
          { ...picture, id: "i000000002", src: "assets/gone.png", band: model.doc.bands[31].id },
          {
            type: "text",
            id: "t000000001",
            rev: 1,
            band: model.doc.bands[30].id,
            x: 400,
            y: 0,
            w: 200,
            ink: "ink",
            size: "body",
            html: "Words",
          },
        ],
      }),
    );
    act(() => handle.select([...model.doc.elements.keys()]));
    await clip("copy");
    view.unmount();
  };

  it("bring their pictures to the other page's own folder, and say which stayed behind", async () => {
    await copied(clipboardOf("me|hq|alpha", { "assets/one.png": new Blob(["12345"]) }));
    const onSay = vi.fn();
    const there = clipboardOf("me|hq|alpha");
    const model = new MemoryModel();
    mount(model, { tool: "lasso" }, { clipboard: there, onSay });
    await clip("paste");
    const now = [...model.doc.elements.values()];
    expect(now.map((e) => (e.type === "image" ? e.src : e.type))).toEqual([
      "assets/stored5.png",
      "text",
    ]);
    expect(there.addPicture).toHaveBeenCalledTimes(1);
    expect(onSay).toHaveBeenCalledWith("A picture could not be copied.");
    // Where one looks, not 1,200 units down where it stood.
    expect(pageY(model, now[0])).toBe(80);
    expect(model.acts).toHaveLength(1);
  });

  it("do not stay in the same page when another account has it now", async () => {
    const model = new MemoryModel();
    const onSay = vi.fn();
    const view = mount(model, { tool: "lasso" }, { clipboard: clipboardOf("me|hq|alpha"), onSay });
    act(() =>
      model.remote({ kind: "add", elements: [{ ...picture, band: model.doc.bands[3].id }] }),
    );
    act(() => handle.select([picture.id]));
    await clip("copy");
    view.with({ tool: "lasso" }, { clipboard: clipboardOf("you|hq|alpha") });
    await clip("paste");
    expect(model.doc.elements.size).toBe(1);
    expect(onSay).toHaveBeenCalledTimes(1);
  });

  it.each([
    "closed",
    "another account's",
    "read only",
  ])("store nothing more once the page is %s, though a picture is still on its way", async (what) => {
    let arrive: (file: Blob) => void = () => {};
    const from = clipboardOf("me|hq|alpha");
    from.picture.mockReturnValue(new Promise((done) => (arrive = done)));
    await copied(from);
    const there = clipboardOf("me|hq|alpha");
    const model = new MemoryModel();
    const view = mount(model, { tool: "lasso" }, { clipboard: there });
    await clip("paste");
    if (what === "closed") {
      view.unmount();
    } else if (what === "read only") {
      view.with({ tool: "lasso" }, { writable: false });
    } else {
      view.with({ tool: "lasso" }, { clipboard: clipboardOf("you|hq|alpha") });
      // And back again: that is not the paste one asked for any more.
      view.with({ tool: "lasso" }, { clipboard: there });
    }
    await act(async () => {
      arrive(new Blob(["12345"]));
      for (let i = 0; i < 12; i += 1) {
        await Promise.resolve();
      }
    });
    expect(there.addPicture).not.toHaveBeenCalled();
    expect(model.doc.elements.size).toBe(0);
  });

  it.each([
    ["the hand lets go", "me|hq|alpha", 3],
    ["another account has the same page", "you|hq|alpha", 1],
    ["another page is in its place", "me|hq|alpha", 1],
    ["the page is closed", "me|hq|alpha", 1],
  ])("wait for the end of a stroke, and until %s", async (what, scope, count) => {
    await copied(clipboardOf("me|hq|alpha", { "assets/one.png": new Blob(["12345"]) }));
    const there = clipboardOf("me|hq|alpha");
    const model = new MemoryModel();
    const other = new MemoryModel();
    const onSay = vi.fn();
    const view = mount(model, {}, { clipboard: there, onSay });
    down("pen", 1, [360, 220]);
    await clip("paste");
    // Everything is read and stored: only the last step waits.
    expect(there.addPicture).toHaveBeenCalledTimes(1);
    expect(model.doc.elements.size).toBe(0);
    if (what === "the page is closed") {
      view.unmount();
    } else {
      const now = what.startsWith("another page") ? { model: other } : {};
      view.with({}, { ...now, clipboard: clipboardOf(scope) });
      up("pen", 1, [420, 245]);
    }
    wait(100);
    // The stroke is the page's it was begun on, and there is nothing else.
    expect(model.doc.elements.size).toBe(count);
    expect(strokes(model)).toHaveLength(1);
    expect(other.doc.elements.size).toBe(0);
    expect(onSay).toHaveBeenCalledTimes(count === 3 ? 1 : 0);
  });

  it.each([
    [
      "all of it came",
      { "assets/one.png": new Blob(["1"]), "assets/gone.png": new Blob(["2"]) },
      true,
    ],
    ["a picture stayed behind", { "assets/one.png": new Blob(["1"]) }, false],
    [
      "the page was closed before",
      { "assets/one.png": new Blob(["1"]), "assets/gone.png": new Blob(["2"]) },
      false,
    ],
  ])("tell the page that they come, and in the end that %s", async (what, files, all) => {
    await copied(clipboardOf("me|hq|alpha", files));
    const onComing = vi.fn((_all: Promise<boolean>) => {});
    const model = new MemoryModel();
    const view = mount(model, {}, { clipboard: clipboardOf("me|hq|alpha"), onComing });
    down("pen", 1, [360, 220]);
    await clip("paste");
    expect(onComing).toHaveBeenCalledTimes(1);
    let came: boolean | null = null;
    void onComing.mock.calls[0][0].then((answer) => {
      came = answer;
    });
    await act(async () => {});
    // It waits for the hand.
    expect(came).toBeNull();
    if (what === "the page was closed before") view.unmount();
    else act(() => handle.finishGesture());
    await act(async () => {});
    expect(came).toBe(all);
  });

  it("tell the page so when it does not take them", async () => {
    await copied(
      clipboardOf("me|hq|alpha", {
        "assets/one.png": new Blob(["1"]),
        "assets/gone.png": new Blob(["2"]),
      }),
    );
    const onComing = vi.fn((_all: Promise<boolean>) => {});
    const model = new MemoryModel();
    mount(model, {}, { clipboard: clipboardOf("me|hq|alpha"), onComing });
    vi.spyOn(model, "apply").mockReturnValue([]);
    await clip("paste");
    expect(await onComing.mock.calls[0][0]).toBe(false);
    expect(model.doc.elements.size).toBe(0);
  });

  it("do not wait for ever behind one that failed", async () => {
    await copied(clipboardOf("me|hq|alpha", { "assets/one.png": new Blob(["1"]) }));
    const onSay = vi.fn(() => {
      if (onSay.mock.calls.length === 1) throw new Error("nobody listens");
    });
    const onComing = vi.fn((_all: Promise<boolean>) => {});
    mount(new MemoryModel(), {}, { clipboard: clipboardOf("me|hq|alpha"), onComing, onSay });
    down("pen", 1, [360, 220]);
    await clip("paste");
    await clip("paste");
    act(() => handle.finishGesture());
    await Promise.all(onComing.mock.calls.map(([all]) => all));
    expect(onSay).toHaveBeenCalledTimes(2);
  });

  it("make a board of a sheet they do not fit on", async () => {
    const from = new MemoryModel({ template: "board", width: 2400 });
    const clipboard = clipboardOf("me|hq|alpha");
    const view = mount(from, { tool: "lasso" }, { clipboard });
    draw("mouse", 9, line(100, 100, 100, 100, 1));
    act(() =>
      from.remote({
        kind: "add",
        elements: [100, 1900].map((x, i) => ({
          type: "stroke",
          id: `wide00000${i}`,
          rev: 1,
          band: from.doc.bands[4].id,
          x,
          y: 5,
          kind: "pen",
          ink: "ink",
          width: 2,
          points: [0, 0, 500, 0],
          pressure: null,
        })),
      }),
    );
    act(() => handle.select(["wide000000", "wide000001"]));
    await clip("copy");
    view.unmount();
    const sheet = new MemoryModel();
    mount(sheet, { tool: "lasso" }, { clipboard });
    await clip("paste");
    const xs = strokes(sheet).map((s) => s.x);
    expect(Math.max(...xs) - Math.min(...xs)).toBeCloseTo(1800, 0);
    expect(sheet.doc.meta.width).toBe(2400);
  });

  it.each([
    ["another domain", "me|hq|beta"],
    ["another account", "you|hq|alpha"],
    ["a page without a place", null],
  ])("never reach %s, not even on the way back", async (_, scope) => {
    await copied(clipboardOf("me|hq|alpha", { "assets/one.png": new Blob(["12345"]) }));
    const onSay = vi.fn();
    const model = new MemoryModel();
    const clipboard = scope === null ? undefined : clipboardOf(scope);
    const view = mount(model, { tool: "lasso" }, { clipboard, onSay });
    await clip("paste");
    expect(model.doc.elements.size).toBe(0);
    expect(onSay).toHaveBeenCalledWith("This was copied somewhere else and can’t be pasted here.");
    view.unmount();
    const back = new MemoryModel();
    mount(back, { tool: "lasso" }, { clipboard: clipboardOf("me|hq|alpha"), onSay });
    await clip("paste");
    expect(back.doc.elements.size).toBe(0);
  });
});

describe("rows with something keeper cannot read", () => {
  const strange = '<aside data-future="7">someone\'s work, a new kind of thing</aside>\n';
  const page = (onRoom = vi.fn(), onSay = vi.fn()) => {
    const model = new MemoryModel();
    const text = model.text.replace("</section>\n", `${strange}</section>\n`);
    model.acceptRemote(text);
    mount(model, { tool: "room" }, { onRoom, onSay });
    return { model, onRoom, onSay };
  };

  it("are full: the gesture stops there and tells what really went", () => {
    const { model, onRoom } = page();
    down("pen", 1, [600, 160]);
    move("pen", 1, [600, -20]);
    wait(20);
    expect(node.textContent).toContain("Only empty rows can be removed.");
    up("pen", 1, [600, -20]);
    expect(onRoom).toHaveBeenCalledExactlyOnceWith(-3);
    expect(model.doc.bands).toHaveLength(37);
    expect(model.text).toContain(strange);
  });

  it("say so when nothing went, instead of a row that is still there", () => {
    const { model, onRoom, onSay } = page();
    draw("pen", 1, [
      [600, 40],
      [600, 0],
    ]);
    expect(model.doc.bands).toHaveLength(40);
    expect(onRoom).not.toHaveBeenCalled();
    expect(onSay).toHaveBeenCalledTimes(1);
  });
});

describe("making room by keys", () => {
  const press = (key: string) => {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    act(() => void node.dispatchEvent(event));
    return event.defaultPrevented;
  };
  const page = () => {
    const model = new MemoryModel();
    const onRoom = vi.fn();
    const view = mount(model, {}, { onRoom });
    draw("pen", 1, line(140, 300, 240, 300));
    draw("pen", 1, line(140, 500, 240, 500));
    model.acts.length = 0;
    view.with({ tool: "room" });
    const heights = () =>
      strokes(model)
        .map((s) => pageY(model, s))
        .sort((a, b) => a - b);
    return { model, view, onRoom, heights };
  };

  it("takes no key from nowhere that the page around it says is somebody else's", () => {
    const { view } = page();
    const nowhere = () => {
      const event = new KeyboardEvent("keydown", {
        key: "ArrowDown",
        bubbles: true,
        cancelable: true,
      });
      act(() => void document.body.dispatchEvent(event));
      return event.defaultPrevented;
    };
    const isMine = vi.fn(() => false);
    view.with({ tool: "room" }, { isMine });
    expect(nowhere()).toBe(false);
    expect(isMine).toHaveBeenCalledWith(document.body);
    expect(node.textContent).not.toContain("Add 1 row");
    isMine.mockReturnValue(true);
    expect(nowhere()).toBe(true);
    expect(node.textContent).toContain("Add 1 row");
  });

  it("chooses the row by arrows and the number by plus and minus, and Enter does it", () => {
    const { model, onRoom, heights } = page();
    // It begins in the middle of what is seen: 800 pixels, row 10.
    expect(press("ArrowDown")).toBe(true);
    expect(node.textContent).toContain("Row 11. Add 1 row");
    press("ArrowDown");
    press("+");
    press("+");
    expect(node.textContent).toContain("Row 12. Add 3 rows");
    expect(model.acts).toEqual([]);
    expect(corner()).toEqual({ x: -40, y: 0 });
    press("Enter");
    expect(heights()).toEqual([300, 620]);
    expect(onRoom).toHaveBeenCalledExactlyOnceWith(3);
    expect(model.acts).toHaveLength(1);
    expect(node.textContent).not.toContain("Row");
  });

  it("takes empty rows out, no more than there are", () => {
    const { heights, onRoom } = page();
    press("-");
    expect(node.textContent).toContain("Remove 1 row");
    press("ArrowDown");
    press("-");
    press("-");
    press("-");
    expect(node.textContent).toContain("Only empty rows can be removed.");
    press("Enter");
    // Rows 9 to 11, after the row of the first stroke and before the line at row 12.
    expect(onRoom).toHaveBeenCalledExactlyOnceWith(-3);
    expect(heights()).toEqual([300, 380]);
  });

  it("is given up by Escape, a press, or another tool, and leaves the keys alone with those", () => {
    const { model, view } = page();
    press("ArrowDown");
    expect(press("Escape")).toBe(true);
    press("ArrowDown");
    act(() => expect(handle.cancelGesture()).toBe(true));
    press("ArrowDown");
    view.with({ tool: "pen" });
    expect(node.textContent).not.toContain("Row");
    expect(press("Enter")).toBe(false);
    expect(press("ArrowDown")).toBe(true);
    expect(corner().y).toBe(60);
    expect(model.acts).toEqual([]);
  });

  it("ends with the row it stands before, and begins anew with the next key", () => {
    const { model, heights } = page();
    press("ArrowDown");
    expect(node.textContent).toContain("Row 11.");
    act(() => model.remote({ kind: "close", bands: [model.doc.bands[10].id] }));
    expect(node.textContent).not.toContain("Row");
    expect(handle.cancelGesture()).toBe(false);
    expect(press("Enter")).toBe(true);
    press("+");
    press("Enter");
    // Two rows before row 10, where the second stroke stands below.
    expect(heights()).toEqual([300, 540]);
    expect(node.textContent).not.toContain("Row");
  });

  it("gives the view back when it is given up, and keeps it when it is done", () => {
    const { model } = page();
    act(() => handle.scrollBy(0, 30));
    const far = () => {
      for (let i = 0; i < 20; i += 1) {
        press("ArrowDown");
      }
      expect(corner().y).toBeGreaterThan(100);
    };
    far();
    press("Escape");
    expect(corner().y).toBe(30);
    far();
    // Also when somebody made room above it meanwhile: what stood there, not the number.
    act(() => model.remote({ kind: "room", before: model.doc.bands[0].id, count: 2 }));
    press("Escape");
    expect(corner().y).toBe(110);
    far();
    const stands = corner().y;
    press("Enter");
    expect(corner().y).toBe(stands);
  });

  it("shows the row it is at", () => {
    page();
    for (let i = 0; i < 25; i += 1) {
      press("ArrowDown");
    }
    // Row 35 at 1,400 of 1,600.
    expect(corner().y).toBeGreaterThan(600);
  });
});

describe("a native layer that is not there after all", () => {
  it("draws the wet stroke itself, and still tells the layer when the ink is dry", () => {
    const native = {
      drawing: false,
      setStyle: vi.fn(),
      dried: vi.fn(),
      hide: vi.fn(),
      release: vi.fn(),
      subscribe: vi.fn(() => () => {}),
    };
    const model = new MemoryModel();
    mount(model, {}, { native });
    const drawn = calls.fill;
    draw("pen", 1, line(100, 100, 200, 100));
    expect(calls.fill).toBeGreaterThan(drawn + 5);
    expect(native.dried).toHaveBeenCalledTimes(1);
    native.drawing = true;
    const now = calls.fill;
    down("pen", 1, [100, 200]);
    move("pen", 1, [200, 200]);
    expect(calls.fill).toBe(now);
    up("pen", 1, [200, 200]);
  });
});

it("takes the raw stroke off the native layer while its shape is shown, and draws it if the hand goes on", () => {
  const native = {
    drawing: true,
    setStyle: vi.fn(),
    dried: vi.fn(),
    hide: vi.fn(),
    release: vi.fn(),
    subscribe: vi.fn(() => () => {}),
  };
  const model = new MemoryModel();
  mount(model, {}, { native });
  const spots = line(100, 100, 300, 104);
  down("pen", 1, spots[0]);
  for (const spot of spots.slice(1)) move("pen", 1, spot);
  expect(native.hide).not.toHaveBeenCalled();
  wait(600);
  expect(native.hide).toHaveBeenCalledTimes(1);
  // The layer draws no more of this stroke: what follows is the page's to draw.
  const drawn = calls.fill;
  move("pen", 1, [330, 160]);
  move("pen", 1, [340, 200]);
  expect(calls.fill).toBeGreaterThan(drawn);
  up("pen", 1, [340, 200]);
  expect(strokes(model)[0].kind).toBe("pen");
  expect(native.dried).toHaveBeenCalledTimes(1);
});

it("draws the wet stroke itself while the native layer still has another tool's style", () => {
  // It says it draws, and it does: nothing, for the style it has is the eraser's.
  const native = {
    drawing: true,
    setStyle: vi.fn(),
    dried: vi.fn(),
    hide: vi.fn(),
    release: vi.fn(),
    subscribe: vi.fn(() => () => {}),
  };
  const view = mount(new MemoryModel(), { tool: "eraser" }, { native });
  expect(native.setStyle.mock.lastCall?.[0].pen).toBeNull();
  native.setStyle.mockClear();
  view.with({ tool: "pen" });
  // Told at once, not with the next frame.
  expect(native.setStyle.mock.lastCall?.[0].pen).toMatchObject({ width: 2.4 });
  native.setStyle.mockClear();
  view.with({ tool: "pen", pen: { ink: "red", width: 8 } }, { writable: true });
  expect(native.setStyle).toHaveBeenCalledTimes(1);
  const drawn = calls.fill;
  draw("pen", 1, line(100, 100, 200, 100));
  // With the style it was told the page leaves the wet stroke to it.
  expect(calls.fill).toBeLessThan(drawn + 5);
  view.with({ tool: "eraser" });
  Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
  view.with({ tool: "pen" });
  Reflect.deleteProperty(document, "visibilityState");
  const now = calls.fill;
  down("pen", 1, [100, 200]);
  move("pen", 1, [200, 200]);
  // Nobody could tell it: the page draws.
  expect(calls.fill).toBeGreaterThan(now);
  up("pen", 1, [200, 200]);
});

it("puts a stroke down that is under the pen when the page is asked to, and once", () => {
  const model = new MemoryModel();
  mount(model);
  down("pen", 1, [100, 200]);
  for (const at of line(100, 200, 300, 220)) move("pen", 1, at);
  expect(strokes(model)).toHaveLength(0);
  act(() => handle.finishGesture());
  expect(strokes(model)).toHaveLength(1);
  up("pen", 1, [320, 220]);
  act(() => handle.finishGesture());
  expect(strokes(model)).toHaveLength(1);
});

describe("the caret and an on-screen keyboard", () => {
  /** What of 800 the keyboard covers, and where the caret's line stands on the page. */
  let covered = 0;
  const LINE = 560;
  class Viewport extends EventTarget {
    offsetTop = 0;
    width = 1280;
    get height() {
      return 800 - covered;
    }
  }
  const viewport = new Viewport();
  const raise = (height: number) => {
    covered = height;
    act(() => void viewport.dispatchEvent(new Event("resize")));
    wait(50);
  };
  const writing = (tools: Partial<ToolState> = { tool: "text" }) => {
    covered = 0;
    vi.stubGlobal("visualViewport", viewport);
    vi.stubGlobal("innerHeight", 800);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(
      new DOMRect(0, 0, 1280, 800),
    );
    Range.prototype.getClientRects = () =>
      [new DOMRect(300, LINE - corner().y, 1, 40)] as unknown as DOMRectList;
    const front = (
      // biome-ignore lint/a11y/useSemanticElements: the page's own editor is one of these.
      <div
        role="textbox"
        tabIndex={0}
        aria-label="Words"
        contentEditable
        suppressContentEditableWarning
      >
        Words
      </div>
    );
    const model = new MemoryModel({}, 60);
    const view = mount(model, tools, { front });
    const box = view.getByLabelText("Words");
    document.getSelection()?.collapse(box.firstChild, 3);
    return { model, view, box };
  };
  const wheel = (deltaY: number) =>
    act(() => void node.dispatchEvent(new WheelEvent("wheel", { deltaY, cancelable: true })));

  it("keeps the line 48 above the keys, and gives the old view back when they go", () => {
    const { box } = writing();
    raise(350);
    // The line ends at 600; 450 less 48 is free.
    expect(corner().y).toBe(600 - 402);
    act(() => void box.dispatchEvent(new Event("input", { bubbles: true })));
    wait(50);
    raise(0);
    expect(corner().y).toBe(0);
  });

  it("gives back what stood there, also when somebody made room above it meanwhile", () => {
    const { model } = writing();
    wheel(100);
    raise(400);
    expect(corner().y).toBeGreaterThan(200);
    act(() => model.remote({ kind: "room", before: model.doc.bands[1].id, count: 3 }));
    raise(0);
    expect(corner().y).toBe(220);
  });

  it("leaves the view to somebody who moved the page, or worked on it, meanwhile", () => {
    writing();
    raise(350);
    wheel(75);
    const stands = corner().y;
    raise(0);
    expect(corner().y).toBe(stands);
    act(() => void node.dispatchEvent(new WheelEvent("wheel", { deltaY: -999, cancelable: true })));
    raise(350);
    down("touch", 5, [700, 300]);
    move("touch", 5, [700, 280]);
    wait(200);
    up("touch", 5, [700, 280]);
    wait(400);
    const moved = corner().y;
    raise(0);
    expect(corner().y).toBe(moved);
  });

  it.each([
    "before",
    "after",
  ])("gives the view back when a key comes up just %s they go", (when) => {
    const { box } = writing();
    raise(350);
    expect(corner().y).toBe(198);
    const keyup = () => box.dispatchEvent(new KeyboardEvent("keyup", { key: "a", bubbles: true }));
    act(() => {
      if (when === "before") {
        keyup();
      }
      covered = 0;
      viewport.dispatchEvent(new Event("resize"));
      if (when === "after") {
        keyup();
      }
    });
    wait(80);
    expect(corner().y).toBe(0);
  });

  it("moves nothing for a bar that slides in, nor when others type while one looks elsewhere", () => {
    writing();
    raise(60);
    expect(corner().y).toBe(0);
    wheel(300);
    act(() => void document.dispatchEvent(new Event("selectionchange")));
    wait(50);
    expect(corner().y).toBe(300);
  });
});

it("never lets the browser scroll the box under the ink", () => {
  mount(new MemoryModel());
  expect(node.className).toContain("overflow-clip");
  node.scrollTop = 567;
  act(() => void node.dispatchEvent(new Event("scroll")));
  expect(node.scrollTop).toBe(0);
});

it("shows the others by name where they worked last, for a while", () => {
  const model = new MemoryModel();
  const ada: PagePeer = { actorId: "ada", clientId: "c1", name: "Ada", elementId: null };
  const view = mount(model, {}, { peers: [ada] });
  draw("pen", 1, line(100, 100, 200, 100));
  const [stroke] = strokes(model);
  view.with({}, { peers: [{ ...ada, elementId: stroke.id }] });
  wait(50);
  const name = view.getByText("Ada");
  expect(name.style.display).toBe("");
  wait(2000);
  expect(name.style.display).toBe("none");
  wait(4000);
  act(() => model.remote({ kind: "replace", elements: [{ ...stroke, x: 300 }] }));
  wait(50);
  expect(name.style.display).toBe("");
});

describe("where something is done on the page", () => {
  it("is told of the nib, not of a palm, a finger or a hovering pen", () => {
    const onNib = vi.fn();
    const onGesture = vi.fn();
    mount(new MemoryModel(), {}, { onNib, onGesture });
    hover([300, 300]);
    expect(onNib).not.toHaveBeenCalled();
    down("pen", 1, [400, 300]);
    expect(onNib).toHaveBeenLastCalledWith({ x: 400, y: 300 });
    // Told first: at the word of a gesture the page knows the place.
    expect(onNib.mock.invocationCallOrder[0]).toBeLessThan(onGesture.mock.invocationCallOrder[0]);
    move("pen", 1, [400, 645]);
    down("touch", 10, [400, 320]);
    move("touch", 10, [400, 60]);
    expect(onNib).toHaveBeenLastCalledWith({ x: 400, y: 645 });
    move("pen", 1, [400, 646]);
    expect(onNib).toHaveBeenLastCalledWith({ x: 400, y: 646 });
    up("pen", 1, [400, 650]);
    up("touch", 10, [400, 60]);
    wait(3000);
    const told = onNib.mock.calls.length;
    draw("touch", 11, line(300, 400, 300, 300));
    expect(onNib).toHaveBeenCalledTimes(told);
  });

  it("is told before a text box is placed", () => {
    const onNib = vi.fn();
    const onPlaceText = vi.fn(() => expect(onNib).toHaveBeenCalledWith({ x: 300, y: 545 }));
    mount(new MemoryModel(), { tool: "text" }, { onNib, onPlaceText });
    draw("pen", 1, [[300, 545]]);
    expect(onPlaceText).toHaveBeenCalledTimes(1);
  });
});

it("keeps a quick pinch in which only one finger moved, and does not take the other for a tap", () => {
  const onPlaceText = vi.fn();
  mount(new MemoryModel(), { tool: "text" }, { onPlaceText });
  const spread = () => handle.toPage(1000, 0).x - handle.toPage(0, 0).x;
  const seen = spread();
  down("touch", 20, [360, 320]);
  down("touch", 21, [640, 320]);
  move("touch", 20, [180, 320]);
  up("touch", 20, [180, 320]);
  up("touch", 21, [640, 320]);
  wait(400);
  expect(spread()).toBeLessThan(seen * 0.7);
  expect(onPlaceText).not.toHaveBeenCalled();
});

describe("a native layer that goes while it draws", () => {
  const layer = () => {
    const heard = new Set<() => void>();
    const native = {
      drawing: true,
      setStyle: vi.fn(),
      dried: vi.fn(),
      hide: vi.fn(),
      release: vi.fn(),
      subscribe: (listener: () => void) => {
        heard.add(listener);
        return () => void heard.delete(listener);
      },
    };
    const set = (drawing: boolean) => {
      native.drawing = drawing;
      for (const listener of heard) {
        listener();
      }
    };
    return { native, set, heard };
  };

  it("leaves no gap: the page draws all of the stroke at once, also under a resting pen", () => {
    const { native, set, heard } = layer();
    const model = new MemoryModel();
    const view = mount(model, {}, { native });
    const drawn = calls.fill;
    down("pen", 1, [300, 410]);
    move("pen", 1, [390, 410]);
    expect(calls.fill).toBe(drawn);
    set(false);
    expect(calls.fill).toBeGreaterThan(drawn);
    expect(native.hide).toHaveBeenCalledTimes(1);
    const replayed = calls.fill;
    // It comes back: this stroke stays the page's, or there would be two of it.
    set(true);
    expect(calls.fill).toBe(replayed);
    move("pen", 1, [440, 460]);
    expect(calls.fill).toBeGreaterThan(replayed);
    up("pen", 1, [480, 480]);
    expect(strokes(model)).toHaveLength(1);
    expect(native.dried).toHaveBeenCalledTimes(1);
    wait(1500);
    const dry = calls.fill;
    down("pen", 1, [300, 610]);
    move("pen", 1, [390, 610]);
    expect(calls.fill).toBe(dry);
    up("pen", 1, [390, 610]);
    view.unmount();
    expect(heard.size).toBe(0);
  });
});

describe("somebody who does something at the very word of an end", () => {
  /** Begins another stroke as soon as the page hears of the first, as a listener of the model or of the surface. */
  it.each(["the model", "the surface"])("loses no ink and leaves nothing behind: %s", (who) => {
    const model = new MemoryModel();
    const told: (string | boolean | null)[] = [];
    let once = false;
    const again = () => {
      if (!once) {
        once = true;
        down("pen", 7, [300, 355]);
        move("pen", 7, [345, 365]);
      }
    };
    if (who === "the model") {
      // Before the surface: it hears of the second change first, and of the first one after it.
      model.subscribe(({ origin }) => origin === "local" && again());
    }
    mount(
      model,
      {},
      {
        onGesture: (kind) => {
          told.push(kind);
          if (who === "the surface" && kind === null) {
            again();
          }
        },
        onWriting: (writing) => told.push(writing),
      },
    );
    down("pen", 1, [300, 230]);
    up("pen", 1, [400, 230]);
    expect(told.lastIndexOf(true)).toBeGreaterThan(told.lastIndexOf(false));
    expect(strokes(model)).toHaveLength(1);
    up("pen", 7, [420, 380]);
    wait(100);
    expect(strokes(model)).toHaveLength(2);
    expect(told.filter((word) => word === true)).toHaveLength(
      told.filter((word) => word === false).length,
    );
    expect(told.lastIndexOf(null)).toBeGreaterThan(told.lastIndexOf("stroke"));
    expect(handle.cancelGesture()).toBe(false);
    // Both are known to the page: a loop finds them.
    act(() => handle.select(strokes(model).map(({ id }) => id)));
    act(() => handle.deleteSelection());
    expect(strokes(model)).toHaveLength(0);
  });
});
