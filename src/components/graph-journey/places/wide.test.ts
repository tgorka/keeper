/**
 * The wider rock of a drawn face (D-122), beside `writing-layout.test.ts`: the client's room, what is left
 * of the bank, and the house with its light, which stay whole and in reach.
 */
import { describe, expect, it } from "vitest";
import { DRAWN_FACE, LEAST_VIEW, STONE_BAR_PX } from "@/lib/places/stone-room";
import type { Rect } from "../layout";
import { type WritingLayout, writingLayout } from "../writing-layout";
import { wide as widened } from "./place-stone";

const FULL = [true, true, true, true, true];
const SCENES = ["bend", "bridge", "falls"] as const;
const apart = (a: Rect, b: Rect) =>
  a.left + a.width <= b.left ||
  b.left + b.width <= a.left ||
  a.top + a.height <= b.top ||
  b.top + b.height <= a.top;

type Size = { width: number; height: number };
const DRAWN = { face: { draw: async () => () => null, acts: [], rows: [], links: [], empty: "" } };
const wide = (layout: WritingLayout, size: Size): WritingLayout =>
  widened(layout, size, DRAWN) ?? layout;
const layout = (size: Size, scene: (typeof SCENES)[number] = "bend", inspector = 0) => {
  const drawn = writingLayout(size, scene, inspector, FULL, true);
  if (drawn === null) throw new Error("no writing stone");
  return drawn;
};
const view = ({ river }: WritingLayout) => ({
  width: Math.floor(river.width * DRAWN_FACE.width),
  height: Math.floor(river.height * DRAWN_FACE.height) - STONE_BAR_PX,
});

describe("the rock of a drawn face", () => {
  it.each([
    { width: 1368, height: 910, at: 684 },
    { width: 1260, height: 910, at: 648 },
    { width: 1240, height: 780, at: 648 },
    { width: 1872, height: 1040, at: 936 },
    { width: 2560, height: 1300, at: 960 },
  ])("gives the client $at px on a map of $width x $height", ({ at, ...size }) => {
    const drawn = view(wide(layout(size), size));
    expect(drawn.width).toBe(at);
    expect(drawn.height).toBeGreaterThanOrEqual(LEAST_VIEW.height);
  });

  it("covers neither the bank, the stone they came from, the flags nor the light at the house", () => {
    for (const scene of SCENES) {
      for (const height of [780, 910, 1080]) {
        for (const width of [1240, 1260, 1300, 1368, 1416, 1600, 1872, 2200]) {
          const size = { width, height };
          const { river, side, parent, flags, pins, house } = wide(layout(size, scene), size);
          const up = flags.filter((flag) => flag !== null);
          const boxes = [river, side, parent, ...up, ...(pins === null ? [] : [pins])];
          boxes.forEach((one, at) => {
            expect(one.left).toBeGreaterThanOrEqual(0);
            expect(one.left + one.width).toBeLessThanOrEqual(width);
            for (const other of boxes.slice(at + 1)) expect(apart(one, other)).toBe(true);
          });
          expect(side.width).toBeGreaterThanOrEqual(210);
          // The switch is about 106 px wide and 32 high, its middle at `left`. The rock's frame may pass
          // behind it; what is drawn on the rock begins with the face.
          const light = { left: house.left - 53, top: house.top, width: 106, height: 32 };
          const face = {
            left: river.left + river.width * DRAWN_FACE.left,
            top: river.top + river.height * 0.12,
            width: river.width * DRAWN_FACE.width,
            height: river.height * DRAWN_FACE.height,
          };
          expect([scene, width, height, apart(light, face)]).toEqual([scene, width, height, true]);
          expect(apart(light, parent)).toBe(true);
        }
      }
    }
  });

  it("moves nothing but the rock, the bank and the stone they came from", () => {
    const size = { width: 1368, height: 910 };
    const before = layout(size);
    const { river, side, parent, ...rest } = wide(before, size);
    const { river: _, side: __, parent: ___, ...stays } = before;
    expect(rest).toEqual(stays);
    expect([river.top, river.height]).toEqual([before.river.top, before.river.height]);
    expect([side.top, side.height]).toEqual([before.side.top, before.side.height]);
    expect(parent.top).toBe(before.parent.top);
  });

  it.each([
    { width: 1239, height: 910 },
    { width: 1200, height: 780 },
    { width: 1368, height: 779 },
    { width: 1199, height: 780 },
  ])("hands the layout back as it was where the bank or the client has no room: %o", (size) => {
    const before = layout(size);
    expect(wide(before, size)).toBe(before);
  });

  it("leaves every other stone, and a map without the writing stone, as they are", () => {
    const size = { width: 1368, height: 910 };
    const before = layout(size);
    const { draw: _, ...list } = DRAWN.face;
    expect(widened(before, size, { face: list })).toBe(before);
    expect(widened(null, size, DRAWN)).toBeNull();
    // One for each layout, however often the map asks.
    expect(wide(before, size)).toBe(wide(before, size));
  });

  it("does so too where an Inspector takes the height", () => {
    const size = { width: 1368, height: 800 };
    const before = layout(size, "bend", 196);
    expect(wide(before, size)).toBe(before);
  });
});
