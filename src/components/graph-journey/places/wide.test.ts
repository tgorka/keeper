/**
 * The wider rock of a drawn face (D-122), beside `writing-layout.test.ts`: the client's room, what is left
 * of the bank, and the house with its light, which stay whole and in reach.
 */
import { describe, expect, it } from "vitest";
import { DRAWN_FACE, LEAST_VIEW, STONE_BAR_PX } from "@/lib/places/stone-room";
import type { Rect } from "../layout";
import { type WritingLayout, writingLayout } from "../writing-layout";
import { forRoom, wide as widened } from "./place-stone";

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

describe("the rock of a view of keeper's own", () => {
  const face = ({ river }: WritingLayout) => [
    Math.round(river.width * DRAWN_FACE.width),
    Math.round(river.height * DRAWN_FACE.height) - STONE_BAR_PX,
  ];

  // The table of the design, and what the owner's own windows give.
  it.each([
    { width: 1440, height: 900, at: [721, 497] },
    { width: 1416, height: 910, at: [709, 503] },
    { width: 1260, height: 910, at: [648, 503] },
    { width: 1200, height: 780, at: [648, 423] },
    { width: 1920, height: 1080, at: [960, 614] },
    { width: 1044, height: 780, at: [648, 423] },
  ])("gives it a face of $at on a map of $width x $height", ({ at, ...size }) => {
    const before = layout(size);
    const made = forRoom(before, size, 640);
    expect(made).not.toBe(before);
    expect(made === null ? null : face(made)).toEqual(at);
  });

  it("is as wide as the view asks, up to the widest rock, and then there is none", () => {
    const size = { width: 1440, height: 900 };
    const before = layout(size);
    expect(face(forRoom(before, size, 900) as WritingLayout)[0]).toBe(900);
    expect(forRoom(before, size, 1000)).toBe(before);
  });

  // Wide two-column rooms prefer 900 px where it fits and fall back to 768 px minimum (design.md).
  it.each([
    { width: 1440, height: 900, at: [900, 497] },
    { width: 1416, height: 910, at: [900, 503] },
    { width: 1200, height: 780, at: [768, 423] },
    { width: 1920, height: 1080, at: [960, 614] },
  ])("gives a two-column wide view $at on a map of $width x $height", ({ at, ...size }) => {
    const before = layout(size);
    const made = forRoom(before, size, 768, 420, 900);
    expect(made).not.toBe(before);
    expect(made === null ? null : face(made)).toEqual(at);
  });

  it("caches preferred and minimum rock widths separately on the same layout", () => {
    const size = { width: 1440, height: 900 };
    const before = layout(size);
    const minimum = forRoom(before, size, 768, 420) as WritingLayout;
    const preferred = forRoom(before, size, 768, 420, 900) as WritingLayout;
    expect(face(minimum)[0]).toBe(768);
    expect(face(preferred)[0]).toBe(900);
    expect(forRoom(before, size, 768, 420)).toBe(minimum);
    expect(forRoom(before, size, 768, 420, 900)).toBe(preferred);
  });

  it("holds a two-column view to its 420 px height floor while one column still fits", () => {
    const tall = { width: 1200, height: 780 };
    const tallBefore = layout(tall);
    const tallTwoCol = forRoom(tallBefore, tall, 768, 420);
    expect(tallTwoCol).not.toBe(tallBefore);
    expect(face(tallTwoCol as WritingLayout)).toEqual([768, 423]);

    const short = { width: 1200, height: 740 };
    const shortBefore = layout(short);
    const shortOneCol = forRoom(shortBefore, short, 768);
    expect(shortOneCol).not.toBe(shortBefore);
    expect(face(shortOneCol as WritingLayout)[1]).toBeGreaterThanOrEqual(320);
    expect(face(shortOneCol as WritingLayout)[1]).toBeLessThan(420);
    // Two columns would clip below 420 px under the bar, so the map offers no stone.
    expect(forRoom(shortBefore, short, 768, 420)).toBe(shortBefore);
  });

  it("stays clear of the light at the house, the flags and the edge of the map", () => {
    for (const scene of SCENES) {
      for (const [width, height] of [
        [1200, 780],
        [1260, 910],
        [1416, 910],
        [1440, 900],
        [1920, 1080],
      ]) {
        const size = { width, height };
        for (const made of [
          forRoom(layout(size, scene), size, 640),
          forRoom(layout(size, scene), size, 768, 420, 900),
        ]) {
          const { river, flags, house } = made as WritingLayout;
          const drawn = {
            left: river.left + river.width * DRAWN_FACE.left,
            top: river.top + river.height * DRAWN_FACE.top,
            width: river.width * DRAWN_FACE.width,
            height: river.height * DRAWN_FACE.height,
          };
          const light = { left: house.left - 53, top: house.top, width: 106, height: 32 };
          expect([scene, width, apart(light, drawn)]).toEqual([scene, width, true]);
          for (const flag of flags) if (flag !== null) expect(apart(flag, river)).toBe(true);
          expect(river.left + river.width).toBeLessThan(width);
        }
      }
    }
  });

  it("is none on a map too small for it, or with an Inspector over its foot", () => {
    for (const size of [
      { width: 960, height: 910 },
      { width: 940, height: 700 },
    ]) {
      const before = layout(size);
      expect(forRoom(before, size, 640)).toBe(before);
    }
    const size = { width: 1368, height: 720 };
    const before = layout(size, "bend", 260);
    expect(forRoom(before, size, 640)).toBe(before);
    expect(forRoom(null, size, 640)).toBeNull();
  });

  it("is another rock than a conversation's on the same layout, whoever asks first", () => {
    const size = { width: 1440, height: 900 };
    for (const first of ["conversation", "view"]) {
      const before = layout(size);
      const ask = {
        conversation: () => wide(before, size),
        view: () => forRoom(before, size, 900) as WritingLayout,
      };
      ask[first as keyof typeof ask]();
      expect(ask.conversation().river.width).toBe(936);
      expect(ask.conversation().side).not.toEqual(before.side);
      expect(ask.view().river.width).toBe(1169);
      expect(ask.view().side).toEqual(before.side);
      expect((forRoom(before, size, 640) as WritingLayout).river.width).toBe(936);
      // The same object each time: whoever compares them draws nothing again.
      expect(ask.view()).toBe(ask.view());
      expect(ask.conversation()).toBe(ask.conversation());
    }
  });
});
