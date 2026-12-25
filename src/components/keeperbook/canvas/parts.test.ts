import { describe, expect, it } from "vitest";
import type { PageDoc, PageElement, StrokeElement } from "@/lib/keeperbook/types";
import { anchorAt, findAnchor, PageLayout } from "./layout";
import { crossing, freeAbove, nearestCut, type Placed, roomLabel } from "./room";
import {
  frameOf,
  grip,
  heldScale,
  heldStep,
  loosen,
  moved,
  recoloured,
  renewed,
  scaled,
  settle,
} from "./selection-ops";
import { clampView, fitScale, followBy, growthFor, rubberView, zoomAbout } from "./view";

const bands = (...ids: string[]) => ids.map((id) => ({ id }));
const doc = (ids: string[], elements: PageElement[] = []): PageDoc => ({
  meta: { title: "", template: "dots", width: 1200 },
  bands: bands(...ids),
  elements: new Map(elements.map((e) => [e.id, e])),
  unread: new Set(),
});
const stroke = (over: Partial<StrokeElement> = {}): StrokeElement => ({
  type: "stroke",
  id: "s1",
  rev: 3,
  band: "b",
  x: 100,
  y: 12,
  kind: "pen",
  ink: "ink",
  width: 2,
  points: [0, 0, 100, -200],
  pressure: null,
  ...over,
});
const placed = (row: number, y0: number, y1: number): Placed => ({
  id: `p${row}`,
  row,
  box: { x0: 0, y0, x1: 10, y1 },
});

describe("the view", () => {
  const extent = { width: 1280, height: 748, pageWidth: 1200, pageHeight: 1600 };

  it("fits the width as the design's table says", () => {
    expect(fitScale(1280, 1200)).toBe(1);
    expect(fitScale(1280, 2400)).toBe(1248 / 2400);
    expect(fitScale(800, 1200)).toBeCloseTo(2 / 3);
    expect(fitScale(1024, 1200)).toBe(992 / 1200);
    expect(clampView({ scale: 1, x: 0, y: 0 }, extent).x).toBe(-40);
    expect(
      clampView({ scale: 992 / 1200, x: 0, y: 0 }, { ...extent, width: 1024 }).x * (992 / 1200),
    ).toBeCloseTo(-16);
  });

  it("rests inside the page and gives way a little beyond it", () => {
    expect(clampView({ scale: 1, x: 0, y: 5000 }, extent).y).toBe(1600 - 748);
    expect(clampView({ scale: 9, x: -900, y: -4 }, extent)).toEqual({ scale: 4, x: -12, y: 0 });
    expect(rubberView({ scale: 1, x: 300, y: -90 }, extent)).toEqual({ scale: 1, x: -40, y: -30 });
  });

  it("zooms about a point", () => {
    const next = zoomAbout({ scale: 1, x: 10, y: 20 }, 2, 300, 200);
    expect(next.x + 300 / 2).toBe(310);
    expect(next.y + 200 / 2).toBe(220);
  });

  it("follows only at the bottom, by whole rows", () => {
    const view = { scale: 1, x: 0, y: 400 };
    expect(followBy(view, 748, 400 + 668)).toBe(0);
    expect(followBy(view, 748, 400 + 669)).toBe(200);
    expect(followBy({ ...view, scale: 4 }, 200, 400 + 40)).toBe(40);
  });

  it("grows by twenty rows until eight are free", () => {
    expect(growthFor(1280, 40)).toBe(0);
    expect(growthFor(1281, 40)).toBe(20);
    expect(growthFor(3000, 40)).toBe(60);
  });
});

describe("the layout", () => {
  it("finds what one looked at after rows came and went", () => {
    const before = new PageLayout(doc(["a", "b", "c", "d"]));
    const anchor = anchorAt(before, 95);
    expect(anchor).toEqual({ band: "c", offset: 15 });
    if (anchor) {
      expect(findAnchor(anchor, before, new PageLayout(doc(["x", "a", "y", "b", "c", "d"])))).toBe(
        175,
      );
      expect(findAnchor(anchor, before, new PageLayout(doc(["a", "d"])))).toBe(40);
      expect(findAnchor(anchor, before, new PageLayout(doc(["a"])))).toBe(40);
    }
  });

  it("stands a stroke in the band where the nib first touched, even drawn upward", () => {
    const layout = new PageLayout(doc(["a", "b", "c"]));
    const up = settle(layout, stroke(), 92.04);
    expect([up.band, up.y]).toEqual(["c", 12]);
    expect(layout.box(up).y0).toBeLessThan(80);
  });
});

describe("room", () => {
  it("snaps to the nearest clear boundary, the upper of two", () => {
    expect(nearestCut(478, 40, [])).toBe(12);
    expect(nearestCut(478, 40, [placed(11, 450, 490)])).toBe(11);
    expect(nearestCut(482, 40, [placed(11, 450, 490)])).toBe(13);
    expect(nearestCut(480, 40, [placed(11, 450, 490)])).toBe(11);
    expect(nearestCut(480, 40, [placed(10, 420, 540)])).toBe(12);
    expect(nearestCut(-30, 40, [])).toBe(0);
    expect(nearestCut(9999, 40, [])).toBe(40);
    expect(crossing(12, [placed(10, 420, 540), placed(12, 480, 500)])).toHaveLength(1);
  });

  it("closes only rows that nothing stands in or reaches over", () => {
    expect(freeAbove(10, 40, [placed(4, 170, 195)])).toBe(5);
    // Begins in row 4 and hangs down into row 7.
    expect(freeAbove(10, 40, [placed(4, 170, 290)])).toBe(2);
    // Begins below the line and reaches up over it.
    expect(freeAbove(10, 40, [placed(11, 330, 450)])).toBe(0);
    expect(freeAbove(0, 40, [])).toBe(0);
    expect(freeAbove(40, 40, [])).toBe(39);
  });

  it("says what will happen", () => {
    const say = (rows: number, blocked = false, over = false) =>
      roomLabel({ rows, blocked, crosses: over });
    expect(say(1)).toBe("Add 1 row");
    expect(say(3, false, true)).toBe("Add 3 rows · Line crosses content");
    expect(say(-2)).toBe("Remove 2 rows");
    expect(say(0)).toBe("Release to cancel");
    expect(say(-1, true)).toBe("Only empty rows can be removed.");
  });
});

describe("a selection", () => {
  const layout = new PageLayout(doc(["a", "b", "c", "d"], [stroke()]));
  const loose = [loosen(layout, stroke())];

  it("moves, scales and copies without touching the original", () => {
    expect(moved(loose, 5, 80)[0]).toMatchObject({ y: 132, element: { x: 105 } });
    const twice = scaled(loose, 2, 100, 52)[0];
    expect(twice).toMatchObject({
      y: 52,
      element: { x: 100, width: 4, points: [0, 0, 200, -400] },
    });
    const copy = renewed(loose)[0].element;
    expect(copy.id).not.toBe("s1");
    expect(copy.rev).toBe(1);
  });

  it("stays on the page", () => {
    const box = { x0: 100, y0: 50, x1: 300, y1: 90 };
    expect(heldStep(box, -500, -500, 1200)).toEqual([-100, -50]);
    expect(heldStep(box, 5000, 5000, 1200)).toEqual([900, 5000]);
    expect(heldScale(box, 9, 100, 50, 1200)).toBe(5.5);
    expect(heldScale(box, 0.01, 100, 50, 1200)).toBe(0.12);
  });

  it("gives a small frame to moving and a large one's corners to scaling", () => {
    const small = frameOf({ x0: 100, y0: 100, x1: 104, y1: 104 }, 1);
    expect(small).toEqual({ x0: 80, y0: 80, x1: 124, y1: 124 });
    expect(grip(small, 1, 82, 82)).toBe("move");
    expect(grip(small, 1, 70, 70)).toBe(0);
    const large = frameOf({ x0: 100, y0: 100, x1: 400, y1: 400 }, 1);
    expect(grip(large, 1, 400, 400)).toBe(2);
    expect(grip(large, 1, 250, 250)).toBe("move");
    expect(grip(large, 1, 500, 250)).toBeNull();
  });

  it("recolours writing and highlights apart", () => {
    const mark = stroke({ id: "m", kind: "marker", ink: "mark" });
    expect(recoloured([stroke(), mark], "red").map((e) => e.id)).toEqual(["s1"]);
    expect(recoloured([stroke({ ink: "red" })], "red")).toEqual([]);
  });
});
