/**
 * Spike's geometry, dry-land guarantee, miniature scale and calm animation curves (0.14.4):
 * proves Spike never stands on open water across all three landscapes (bend, bridge, falls) with or
 * without a parent stone, stays proportionate to the previous calico's size, and moves smoothly.
 */
import { describe, expect, it } from "vitest";
import { RIVER_DOMAIN, RIVER_IDS, riverFrame } from "../../../dev/river-fixture";
import { CALICO, insideWater, SCENES, type SceneId } from "./ambience.ts";
import { journeyBounds, journeyPlacement, journeyPlane, LANDSCAPES, STAGE } from "./layout";
import {
  BIRDS_DURATION_MS,
  BRANCH_MAX_T,
  BRANCH_MIN_T,
  evaluateSpike,
  JUMP_DURATION_MS,
  SPIKE_POSES,
  spikeEnvironment,
  spikePoint,
  swallowOffset,
  walkMetrics,
} from "./spike";

const SCENE_IDS = Object.keys(SCENES) as SceneId[];

describe("Spike dry-land guarantee and miniature scale", () => {
  it("matches the previous calico's miniature scale against the map", () => {
    const env = spikeEnvironment(STAGE.width, STAGE.height, undefined);
    const sitting = SPIKE_POSES[0];
    const heightPx = sitting.h * sitting.r * env.spriteScale;
    const heightCqw = (heightPx / STAGE.width) * 100;
    // Calico was 3.4 cqw tall; Spike is slightly fluffier (~3.2–4.2 cqw), never oversized.
    expect(heightCqw).toBeGreaterThanOrEqual(CALICO.height * 0.85);
    expect(heightCqw).toBeLessThanOrEqual(CALICO.height * 1.25);
  });

  for (const viewport of [
    { width: 640, height: 760 },
    { width: 800, height: 800 },
    { width: 1280, height: 760 },
    { width: 1672, height: 941 },
    { width: 1920, height: 1020 },
  ]) {
    it(`never puts Spike on open water in cover-plane coordinates at ${viewport.width}×${viewport.height} across all landscapes`, () => {
      const frames = {
        bend: riverFrame({ target: RIVER_DOMAIN, focus: RIVER_IDS.notes, page_size: 4 }),
        bridge: riverFrame({ target: RIVER_DOMAIN, focus: RIVER_IDS.journal, page_size: 5 }),
        falls: riverFrame({ target: RIVER_DOMAIN, focus: RIVER_IDS.y2026, page_size: 4 }),
      } as const;
      const cover = journeyPlane(viewport, "cover");

      for (const id of SCENE_IDS) {
        for (const bottomReserve of [168, 380]) {
          const placed = journeyPlacement(frames[id], LANDSCAPES[id]);
          const boxes = journeyBounds(placed, viewport.width, viewport.height, true, bottomReserve);
          const parent = placed.find((p) => p.place === "parent");
          const parentBox = parent ? boxes.get(parent.stone.node.id) : undefined;

          for (const env of [
            spikeEnvironment(viewport.width, viewport.height, parentBox, 0, bottomReserve),
            spikeEnvironment(viewport.width, viewport.height, undefined, 0, bottomReserve),
          ]) {
            const samples: (number | null)[] = [
              null,
              ...Array.from(
                { length: 12 },
                (_, i) => BRANCH_MIN_T + ((BRANCH_MAX_T - BRANCH_MIN_T) * i) / 11,
              ),
            ];
            for (const place of samples) {
              const pt = spikePoint(env, place);
              // When perched on a solid parent boulder overlay, Spike stands on that rock; on the
              // pine bough or at drive root, Spike's paws must also stay outside the cover-plane
              // water polygon.
              if (place !== null || !env.hasParentRock) {
                const coverPt = {
                  x: ((pt.x - cover.left) / cover.width) * 100,
                  y: ((pt.y - cover.top) / cover.height) * 100,
                };
                expect(
                  insideWater(coverPt, SCENES[id].water),
                  `${id} reserve=${bottomReserve} place=${String(place)} cover=(${coverPt.x.toFixed(1)}%, ${coverPt.y.toFixed(1)}%)`,
                ).toBe(false);
              }
              expect(pt.x).toBeGreaterThanOrEqual(0);
              expect(pt.y).toBeGreaterThanOrEqual(40);
              if (!env.hasParentRock) {
                // Never buried under the bottom waterline inspector at depth 1.
                expect(pt.y).toBeLessThan(viewport.height - bottomReserve + 10);
              }
            }
          }
        }
      }
    });
  }
});

describe("Spike calm movement curves", () => {
  it("walks unhurriedly and eases smoothly from start to end", () => {
    const env = spikeEnvironment(1672, 941, { left: 160, top: 380, width: 240, height: 180 });
    const metrics = walkMetrics(BRANCH_MIN_T, BRANCH_MAX_T, env);
    expect(metrics.duration).toBeGreaterThanOrEqual(2200);
    expect(metrics.cycles).toBeGreaterThanOrEqual(1);

    const step = {
      type: "walk" as const,
      from: BRANCH_MIN_T,
      to: BRANCH_MAX_T,
      duration: metrics.duration,
      cycles: metrics.cycles,
    };
    const start = evaluateSpike(step, 0, BRANCH_MIN_T, env);
    const mid = evaluateSpike(step, metrics.duration / 2, BRANCH_MIN_T, env);
    const end = evaluateSpike(step, metrics.duration, BRANCH_MIN_T, env);
    expect(start.sheet).toBe("walk");
    expect(start.flip).toBe(false);
    expect(mid.x).toBeGreaterThan(start.x);
    expect(end.x).toBeGreaterThan(mid.x);
  });

  it("arcs gently during a jump without clipping above the map", () => {
    const env = spikeEnvironment(1672, 941, { left: 160, top: 400, width: 240, height: 180 });
    const step = {
      type: "jump" as const,
      from: null,
      to: BRANCH_MAX_T,
      duration: JUMP_DURATION_MS,
    };
    for (let ms = 0; ms <= JUMP_DURATION_MS; ms += 120) {
      const frame = evaluateSpike(step, ms, null, env);
      expect(frame.sheet).toBe("leap");
      expect(frame.y).toBeGreaterThan(20);
    }
  });

  it("computes smooth swallow offsets across the full bird pass", () => {
    const start = swallowOffset(0);
    const apex = swallowOffset(BIRDS_DURATION_MS * 0.4);
    const end = swallowOffset(BIRDS_DURATION_MS);
    expect(Number.isFinite(start[0]) && Number.isFinite(start[1])).toBe(true);
    expect(apex[0]).toBeLessThan(start[0]);
    expect(end[0]).toBeGreaterThan(apex[0]);
  });
});
