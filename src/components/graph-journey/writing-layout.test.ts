import { describe, expect, it } from "vitest";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import { journeyPlacement, LANDSCAPES, type Rect } from "./layout";
import { writingBounds, writingLayout } from "./writing-layout";

const full = [true, true, true, true, true];
const beyond = (a: Rect, b: Rect) => a.left + a.width <= b.left || a.top + a.height <= b.top;

describe("the wide River", () => {
  it("leaves a small or short map alone", () => {
    expect(writingLayout({ width: 939, height: 910 }, "bend", 0, full)).toBeNull();
    expect(writingLayout({ width: 1200, height: 599 }, "bridge", 0, full)).toBeNull();
  });

  it("closes gaps without renumbering flags or moving the reading surface", () => {
    const size = { width: 1260, height: 910 };
    const all = writingLayout(size, "bend", 0, full);
    const some = writingLayout(size, "bend", 0, [false, true, false, false, true]);
    if (!some || !all) throw Error("expected a wide map");
    expect(some.river).toEqual(all.river);
    expect(some.flags.map(Boolean)).toEqual([false, true, false, false, true]);
    const [a, b] = some.flags.filter((f) => f !== null);
    expect(b.left - a.left - a.width).toBeLessThan(16);
    expect(a.left + b.left + b.width).toBeCloseTo(size.width);
    expect(all.river.width * 0.76).toBeGreaterThanOrEqual(520);
  });

  it("keeps Pins apart after the last flag and centred by itself", () => {
    for (const width of [940, 1280, 1416, 1920]) {
      const size = { width, height: 800 };
      const all = writingLayout(size, "bend", 0, full, true);
      const alone = writingLayout(
        size,
        "bend",
        0,
        full.map(() => false),
        true,
      );
      if (!all?.pins || !alone?.pins) throw Error("missing Pins");
      const last = all.flags[4];
      if (!last) throw Error("missing fifth flag");
      expect(last.left + last.width).toBeLessThan(all.pins.left);
      expect(all.pins.left + all.pins.width).toBeLessThan(width);
      expect(all.pins.height).toBeLessThan(last.height);
      expect(alone.pins.left + alone.pins.width / 2).toBeCloseTo(width / 2);
      expect(alone.river).toEqual(all.river);
      if (width >= 1416) expect(last.width).toBe(234);
    }
  });

  it("keeps the bank, light, preview, neighbours and space to ask clear in all three scenes", () => {
    const frame = riverFrame({
      target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
      focus: RIVER_IDS.journal,
      page_size: 5,
    });
    const placed = journeyPlacement(frame, LANDSCAPES.bridge);
    for (const scene of ["bend", "bridge", "falls"] as const) {
      for (const inspector of [0, 196]) {
        let lastHeight = 0;
        for (const height of [600, 669, 700, 800, 910, 1080]) {
          let lastWidth = 0;
          for (const width of [944, 1124, 1260, 1416, 1764, 1920]) {
            const map = writingLayout({ width, height }, scene, inspector, full);
            if (!map) throw Error("expected a wide map");
            expect(map.river.width).toBeGreaterThanOrEqual(lastWidth);
            expect(map.river.height).toBeGreaterThanOrEqual(lastHeight);
            lastHeight = map.river.height;
            lastWidth = map.river.width;
            expect(map.house.left).toBeLessThan(map.river.left);
            expect(map.house.top + 32).toBeLessThan(map.parent.top);
            const flags = map.flags.filter((f) => f !== null);
            for (const stones of [
              [map.river, map.parent, map.side],
              [...writingBounds(map, placed).values()],
            ]) {
              const boxes = [...stones, map.ask, ...flags];
              expect(
                boxes.every(
                  (a, i) =>
                    a.left >= 0 &&
                    a.top >= 0 &&
                    a.width > 0 &&
                    a.height > 0 &&
                    a.left + a.width <= width &&
                    a.top + a.height <= height - inspector &&
                    boxes.slice(i + 1).every((b) => beyond(a, b) || beyond(b, a)),
                ),
              ).toBe(true);
            }
          }
        }
      }
    }
  });
});
