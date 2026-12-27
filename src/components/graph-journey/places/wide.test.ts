/**
 * The wider rock of a drawn face (D-122), beside `writing-layout.test.ts`: the client's room, what is left
 * of the bank, and the house with its light, which stay whole and in reach.
 */
import { describe, expect, it } from "vitest";
import {
  DRAWN_FACE,
  LEAST_VIEW,
  MULTI_STONE_FACE,
  multiStoneRoom,
  OF_A_CONVERSATION,
  roomAskWater,
  STONE_BAR_PX,
} from "@/lib/places/stone-room";
import { NOTES_STONES } from "@/lib/room/rooms";
import type { Rect } from "../layout";
import { talkBounds } from "../talk/talk-bounds";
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
      expect(ask.conversation().askBeside).toBeUndefined();
      expect(ask.view().river.width).toBe(1169);
      expect(ask.view().side).toEqual(before.side);
      expect(ask.view().ask).toEqual(before.ask);
      expect(ask.view().askBeside).toBe(false);
      expect((forRoom(before, size, 640) as WritingLayout).river.width).toBe(936);
      expect((forRoom(before, size, 640) as WritingLayout).askBeside).toBe(true);
      // The same object each time: whoever compares them draws nothing again.
      expect(ask.view()).toBe(ask.view());
      expect(ask.conversation()).toBe(ask.conversation());
    }
  });

  it("measures free water beside a room rock at the 210 px floor and 418 px cap", () => {
    const channel = 16;
    const exact = { left: 160, width: 842, channel, bank: 0 };
    const minMapWidth = exact.left + exact.width + 2 * channel + OF_A_CONVERSATION.bank;
    expect(roomAskWater(minMapWidth, exact)).toEqual({
      left: exact.left + exact.width + channel,
      width: OF_A_CONVERSATION.bank,
    });
    expect(roomAskWater(minMapWidth - 1, exact)).toBeNull();
    expect(roomAskWater(2560, { left: 320, width: 1247, channel: 24, bank: 0 })).toEqual({
      left: 1591,
      width: 418,
    });
  });

  it.each([
    { width: 1200, height: 780, sync: false, agents: false, chats: false },
    { width: 1260, height: 910, sync: true, agents: false, chats: false },
    { width: 1416, height: 910, sync: true, agents: true, chats: false },
    { width: 1440, height: 900, sync: true, agents: true, chats: false },
    { width: 1920, height: 1080, sync: true, agents: true, chats: true },
  ])("sets askBeside boundaries across all three scenes on $width x $height", ({
    width,
    height,
    sync,
    agents,
    chats,
  }) => {
    const size = { width, height };
    for (const scene of SCENES) {
      const before = layout(size, scene);
      const cases: readonly [string, WritingLayout | null, boolean][] = [
        ["sync", forRoom(before, size, 640), sync],
        ["agents", forRoom(before, size, 720, 420), agents],
        ["chats", forRoom(before, size, 768, 420, 900), chats],
      ];
      for (const [name, made, expected] of cases) {
        expect([scene, name, made !== before, made?.askBeside]).toEqual([
          scene,
          name,
          true,
          expected,
        ]);
        const next = made as WritingLayout;
        if (!expected) {
          expect(next.side).toEqual(before.side);
          expect(next.ask).toEqual(before.ask);
        } else {
          expect(next.side.width).toBeGreaterThanOrEqual(OF_A_CONVERSATION.bank);
          expect(next.ask.top).toBe(next.river.top + next.river.height - 64);
          expect(next.ask.height).toBe(before.ask.height);
        }
      }
    }
  });

  it("keeps Ask and talkBounds clear of the room face, flags and Inspector across scenes and sizes", () => {
    const sizes: readonly Size[] = [
      { width: 1200, height: 780 },
      { width: 1260, height: 910 },
      { width: 1416, height: 910 },
      { width: 1440, height: 900 },
      { width: 1920, height: 1080 },
    ];
    for (const inspector of [0, 196]) {
      for (const scene of SCENES) {
        for (const size of sizes) {
          const before = layout(size, scene, inspector);
          const views: readonly [string, WritingLayout | null][] = [
            ["sync", forRoom(before, size, 640)],
            ["agents", forRoom(before, size, 720, 420)],
            ["chats", forRoom(before, size, 768, 420, 900)],
          ];
          for (const [name, made] of views) {
            if (made === null || made === before) continue;
            if (!made.askBeside) {
              expect(made.side).toEqual(before.side);
              expect(made.ask).toEqual(before.ask);
              continue;
            }
            const drawnFace: Rect = {
              left: made.river.left + made.river.width * DRAWN_FACE.left,
              top: made.river.top + made.river.height * DRAWN_FACE.top,
              width: made.river.width * DRAWN_FACE.width,
              height: made.river.height * DRAWN_FACE.height,
            };
            const talk = talkBounds(made, size, inspector);
            const faceRight = drawnFace.left + drawnFace.width;
            // Algebraic guarantee: at least 6 px clear of the room's drawn face.
            expect([scene, size.width, inspector, name, talk.left - faceRight >= 6]).toEqual([
              scene,
              size.width,
              inspector,
              name,
              true,
            ]);
            expect(apart(drawnFace, made.ask)).toBe(true);
            expect(apart(drawnFace, talk)).toBe(true);
            expect(made.ask.left + made.ask.width).toBeLessThanOrEqual(size.width);
            expect(talk.left + talk.width).toBeLessThanOrEqual(size.width);
            expect(made.ask.top + made.ask.height).toBeLessThanOrEqual(size.height - inspector);
            expect(talk.top + talk.height).toBeLessThanOrEqual(size.height - inspector);
            for (const flag of made.flags) {
              if (flag !== null) {
                expect(apart(flag, made.ask)).toBe(true);
                expect(apart(flag, talk)).toBe(true);
              }
            }
            if (made.pins !== null) {
              expect(apart(made.pins, made.ask)).toBe(true);
              expect(apart(made.pins, talk)).toBe(true);
            }
          }
        }
      }
    }
  });
});

describe("several stones in one room", () => {
  const stoneFace = (rock: Rect): Rect => ({
    left: rock.left + rock.width * MULTI_STONE_FACE.left,
    top: rock.top + rock.height * MULTI_STONE_FACE.top,
    width: rock.width * MULTI_STONE_FACE.width,
    height: rock.height * MULTI_STONE_FACE.height,
  });

  it.each([
    { width: 1368, height: 910, ids: ["rail", "list", "editor"], askBeside: false },
    { width: 1416, height: 910, ids: ["rail", "list", "editor"], askBeside: false },
    { width: 1440, height: 900, ids: ["rail", "list", "editor"], askBeside: false },
    { width: 1920, height: 1080, ids: ["rail", "list", "editor"], askBeside: true },
    { width: 2560, height: 1300, ids: ["rail", "list", "editor"], askBeside: true },
    { width: 1200, height: 780, ids: ["list", "editor"], askBeside: false },
    { width: 1260, height: 910, ids: ["list", "editor"], askBeside: false },
  ])("places $ids across all three scenes on $width x $height (askBeside=$askBeside)", ({
    width,
    height,
    ids,
    askBeside,
  }) => {
    const size = { width, height };
    for (const scene of SCENES) {
      const before = layout(size, scene);
      const made = forRoom(before, size, 648, 320, undefined, NOTES_STONES) as WritingLayout;
      expect(made).not.toBe(before);
      expect([scene, made.stones?.map((s) => s.id), made.askBeside]).toEqual([
        scene,
        ids,
        askBeside,
      ]);
      // Stable cached reference and distinct from single-stone forRoom on the same layout.
      expect(forRoom(before, size, 648, 320, undefined, NOTES_STONES)).toBe(made);
      const single = forRoom(before, size, 648, 320) as WritingLayout;
      expect(single.stones).toBeUndefined();
      expect(single).not.toBe(made);
    }
  });

  it("falls back to a single stone when narrower, under 420 px height, or under Inspector", () => {
    // Narrower than 2-stone minimum -> single stone across all 3 scenes.
    for (const scene of SCENES) {
      const narrow = { width: 1000, height: 780 };
      const before = layout(narrow, scene);
      const made = forRoom(before, narrow, 648, 320, undefined, NOTES_STONES) as WritingLayout;
      expect(made).not.toBe(before);
      expect(made.stones).toBeUndefined();
    }

    // Map too short for 420 px multi-stone floor but tall enough for 320 px single-stone floor.
    const low = { width: 1440, height: 740 };
    const lowBefore = layout(low);
    const lowMade = forRoom(lowBefore, low, 648, 320, undefined, NOTES_STONES) as WritingLayout;
    expect(lowMade).not.toBe(lowBefore);
    expect(lowMade.stones).toBeUndefined();

    // Inspector (196 px) shrinks 1440x900 under 420 px -> single stone; 1200x780 under 320 px -> full screen.
    for (const scene of SCENES) {
      const mid = { width: 1440, height: 900 };
      const midBefore = layout(mid, scene, 196);
      const midMade = forRoom(midBefore, mid, 648, 320, undefined, NOTES_STONES) as WritingLayout;
      expect(midMade).not.toBe(midBefore);
      expect(midMade.stones).toBeUndefined();

      const tight = { width: 1200, height: 780 };
      const tightBefore = layout(tight, scene, 196);
      expect(forRoom(tightBefore, tight, 648, 320, undefined, NOTES_STONES)).toBe(tightBefore);

      // 1920x1080 with Inspector (196 px) still has >= 420 px under the bar -> keeps 3 stones + Ask!
      const tall = { width: 1920, height: 1080 };
      const tallBefore = layout(tall, scene, 196);
      const tallMade = forRoom(
        tallBefore,
        tall,
        648,
        320,
        undefined,
        NOTES_STONES,
      ) as WritingLayout;
      expect(tallMade.stones?.map((s) => s.id)).toEqual(["rail", "list", "editor"]);
      expect(tallMade.askBeside).toBe(true);
    }

    // Below spec.map height, zero/negative dimensions, or NaN inputs -> multiStoneRoom returns null.
    expect(multiStoneRoom({ width: 1440, height: 699 }, 250, NOTES_STONES)).toBeNull();
    expect(multiStoneRoom({ width: 0, height: 900 }, 250, NOTES_STONES)).toBeNull();
    expect(multiStoneRoom({ width: -100, height: 900 }, 250, NOTES_STONES)).toBeNull();
    expect(multiStoneRoom({ width: Number.NaN, height: 900 }, 250, NOTES_STONES)).toBeNull();
    expect(multiStoneRoom({ width: 1440, height: Number.NaN }, 250, NOTES_STONES)).toBeNull();
    expect(multiStoneRoom({ width: 1440, height: 900 }, Number.NaN, NOTES_STONES)).toBeNull();
  });

  it("keeps every face clear of the house light, flags, Pins, neighbours, edges and Ask across all scenes and Inspector states", () => {
    const sizes: readonly Size[] = [
      { width: 1200, height: 780 },
      { width: 1368, height: 910 },
      { width: 1416, height: 910 },
      { width: 1440, height: 900 },
      { width: 1920, height: 1080 },
      { width: 2560, height: 1300 },
    ];
    for (const inspector of [0, 196]) {
      for (const scene of SCENES) {
        for (const size of sizes) {
          const before = layout(size, scene, inspector);
          const made = forRoom(before, size, 648, 320, undefined, NOTES_STONES);
          if (made === null || made === before || made.stones === undefined) continue;
          const stones = made.stones;
          const light: Rect = {
            left: made.house.left - 53,
            top: made.house.top,
            width: 106,
            height: 32,
          };
          const tier = stones.length === 3 ? NOTES_STONES.tiers[0] : NOTES_STONES.tiers[1];

          stones.forEach((stone, index) => {
            const { rect } = stone;
            const faceRect = stoneFace(rect);
            // Every rock stays in [0, width] and [river.top, river.top + river.height].
            expect(rect.left).toBeGreaterThanOrEqual(0);
            expect(rect.left + rect.width).toBeLessThan(size.width);
            expect(rect.top).toBe(before.river.top);
            expect(rect.height).toBe(before.river.height);
            // Every face meets its tier width minimum and the 420 px editor floor under STONE_BAR_PX.
            expect(faceRect.width).toBeGreaterThanOrEqual(tier[index].min - 0.01);
            expect(faceRect.height - STONE_BAR_PX).toBeGreaterThanOrEqual(NOTES_STONES.height);
            // Every face clears the house light switch.
            expect([scene, size.width, inspector, stone.id, apart(light, faceRect)]).toEqual([
              scene,
              size.width,
              inspector,
              stone.id,
              true,
            ]);
            // Every rock clears all 5 flags and Pins.
            for (const flag of made.flags) {
              if (flag !== null) expect(apart(flag, rect)).toBe(true);
            }
            if (made.pins !== null) expect(apart(made.pins, rect)).toBe(true);
            // Neighbouring rocks never overlap and leave a positive living-water channel (>= 10 px).
            if (index > 0) {
              const prev = stones[index - 1].rect;
              expect(rect.left - (prev.left + prev.width)).toBeGreaterThanOrEqual(10);
              expect(apart(prev, rect)).toBe(true);
            }
          });

          // roomAskWater measures from rightmost rock right edge; Ask and talkBounds clear every stone face.
          const maxRight = Math.max(...stones.map((s) => s.rect.left + s.rect.width));
          expect(made.river.left + made.river.width).toBeCloseTo(maxRight, 6);
          if (made.askBeside) {
            const talk = talkBounds(made, size, inspector);
            const rightmostFace = stoneFace(stones[stones.length - 1].rect);
            expect(talk.left - (rightmostFace.left + rightmostFace.width)).toBeGreaterThanOrEqual(
              6,
            );
            for (const stone of stones) {
              const faceRect = stoneFace(stone.rect);
              expect(apart(faceRect, made.ask)).toBe(true);
              expect(apart(faceRect, talk)).toBe(true);
            }
            expect(made.ask.left + made.ask.width).toBeLessThanOrEqual(size.width);
            expect(talk.left + talk.width).toBeLessThanOrEqual(size.width);
            expect(made.ask.top + made.ask.height).toBeLessThanOrEqual(size.height - inspector);
            expect(talk.top + talk.height).toBeLessThanOrEqual(size.height - inspector);
            for (const flag of made.flags) {
              if (flag !== null) {
                expect(apart(flag, made.ask)).toBe(true);
                expect(apart(flag, talk)).toBe(true);
              }
            }
            if (made.pins !== null) {
              expect(apart(made.pins, made.ask)).toBe(true);
              expect(apart(made.pins, talk)).toBe(true);
            }
          } else {
            expect(made.side).toEqual(before.side);
            expect(made.ask).toEqual(before.ask);
          }
        }
      }
    }
  });
});
