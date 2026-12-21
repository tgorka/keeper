/**
 * Spike the longhair tabby (River Journey easter egg): pure geometry, sprite coordinates, dry-land
 * surface placement, calm non-distracting motion math, gentle gaze tracking and swallow flight
 * paths. Nothing here reads the DOM; `spike.tsx` drives the canvas and timers from these curves.
 *
 * Every position is strictly on dry land — either the mossy top of the left-bank parent outcrop
 * (or the dry left-bank boulder on depth 1) or the pine bough emerging from the left forest edge —
 * never on open water (`insideWater` in `ambience.ts` proves this across all three landscapes).
 */
import { journeyPlane, type Rect } from "./layout";

export interface SpriteCell {
  sx: number;
  sy: number;
  w: number;
  h: number;
  /** Contact/anchor point inside the source sheet (feet baseline). */
  ax: number;
  ay: number;
  /** Base scale factor at prototype reference width (1876 px). */
  r: number;
  /** Optional eye centres & iris radius in source-sheet pixels: `[x1, y1, x2, y2, r]`. */
  eyes?: readonly [number, number, number, number, number];
}

/**
 * Overall scale multiplier relative to the 1876 px prototype so Spike matches the previous calico's
 * natural miniature proportion (~3.5–3.8 cqw tall) against the woodland landscape.
 */
export const SPIKE_SCALE = 0.44;
export const SPIKE_REF_WIDTH = 1876;

/**
 * Nine poses in `spike-poses` (1254×1254):
 * 0 majestic sit · 1 curious head tilt · 2 bliss (petted) · 3 loaf · 4 belly-up ·
 * 5 paws dangling off ledge · 6 looking up at sky · 7 reaching up for bird · 8 curled sleeping.
 */
export const SPIKE_POSES: readonly SpriteCell[] = [
  { sx: 20, sy: 1, w: 389, h: 427, ax: 212, ay: 396, r: 0.355, eyes: [139, 100, 190.5, 100, 9.6] },
  { sx: 428, sy: 0, w: 405, h: 428, ax: 627, ay: 396, r: 0.35, eyes: [584, 98, 630, 123, 10.2] },
  { sx: 849, sy: 0, w: 405, h: 428, ax: 1045, ay: 396, r: 0.35 },
  { sx: 8, sy: 459, w: 385, h: 313, ax: 200, ay: 742, r: 0.374, eyes: [130, 598, 193, 597, 11.7] },
  { sx: 395, sy: 438, w: 442, h: 358, ax: 617, ay: 640, r: 0.393, eyes: [542, 729, 573, 702, 8.5] },
  {
    sx: 838,
    sy: 452,
    w: 416,
    h: 339,
    ax: 1043,
    ay: 705,
    r: 0.37,
    eyes: [990, 632, 1050, 632, 11.5],
  },
  { sx: 5, sy: 796, w: 382, h: 455, ax: 190, ay: 1221, r: 0.33 },
  { sx: 395, sy: 796, w: 404, h: 458, ax: 599, ay: 1226, r: 0.373 },
  { sx: 820, sy: 819, w: 434, h: 408, ax: 1035, ay: 1187, r: 0.375 },
];

/** Six jump-cycle keyframes in `spike-leap` (1536×1024), facing right. */
export const SPIKE_LEAPS: readonly SpriteCell[] = [
  { sx: 0, sy: 165, w: 474, h: 287, ax: 260, ay: 424, r: 0.347 },
  { sx: 472, sy: 58, w: 508, h: 404, ax: 727, ay: 443, r: 0.343 },
  { sx: 981, sy: 36, w: 555, h: 389, ax: 1260, ay: 391, r: 0.356 },
  { sx: 0, sy: 576, w: 552, h: 277, ax: 300, ay: 825, r: 0.369 },
  { sx: 552, sy: 495, w: 465, h: 481, ax: 791, ay: 944, r: 0.332 },
  { sx: 1016, sy: 600, w: 520, h: 343, ax: 1300, ay: 898, r: 0.329 },
];

const WALK_FOOT_Y = [297, 296, 612, 611, 924, 925, 1240, 1240] as const;
const WALK_ROW_Y = [0, 315, 626, 941] as const;
const WALK_ROW_H = [314, 311, 314, 313] as const;

/** Eight calm walk-cycle frames in `spike-walk` (1254×1254), facing right. */
export const SPIKE_WALKS: readonly SpriteCell[] = WALK_FOOT_Y.map((footY, i) => {
  const row = i >> 1;
  const x = (i % 2) * 627;
  const y = WALK_ROW_Y[row];
  return { sx: x + 6, sy: y, w: 613, h: WALK_ROW_H[row], ax: x + 336, ay: footY, r: 0.342 };
});

/** Pine bough (`spike-pine`, 2172×724) mossy walkway top contour knots `[t, yPx]`. */
export const PINE_WIDTH = 2172;
export const PINE_WALKWAY_Y = 402;
export const PINE_KNOTS: readonly (readonly [number, number])[] = [
  [0.07, 337],
  [0.135, 326],
  [0.185, 342],
  [0.23, 380],
  [0.28, 396],
  [0.337, 405],
  [0.39, 402],
  [0.431, 412],
  [0.54, 400],
  [0.66, 404],
  [0.7, 404],
  [0.77, 389],
  [0.79, 389],
];

/** Safe dry-land range along the pine branch (`t` in `[0, 1]`). */
export const BRANCH_MIN_T = 0.24;
export const BRANCH_MAX_T = 0.74;

/** Where Spike's two dry-land surfaces sit in map CSS pixels. */
export interface SpikeEnvironment {
  /** Base perch: mossy top of the parent outcrop (or pine walkway center at depth 1). */
  base: { x: number; y: number };
  /** Whether a separate parent boulder sits below the pine bough. */
  hasParentRock: boolean;
  /** Pine bough bounding placement in map CSS pixels. */
  pineLeft: number;
  pineTop: number;
  pineWidth: number;
  /** Walkway baseline Y of the pine branch in map CSS pixels. */
  level: number;
  /** Render scale multiplier for Spike sprites at this map size. */
  spriteScale: number;
}

export function clamp(x: number, min = 0, max = 1): number {
  return Math.max(min, Math.min(max, x));
}

export function mix(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

/** Smooth C1 cubic ease-in-out so starts and stops never feel abrupt. */
export function smoothstep(t: number): number {
  const c = clamp(t);
  return c * c * (3 - 2 * c);
}

/**
 * Compute Spike's dry-land surfaces in map CSS pixels:
 * 1. The pine bough emerging from the left edge (`x = -2.5% .. +21.5%`, dry forest bank in all
 *    three scenes), positioned comfortably below the breadcrumb pill.
 * 2. `base`: the mossy top of the parent stone when present, otherwise the central mossy walkway
 *    of the pine bough itself so Spike's paws always rest flush on solid moss and wood.
 */
export function spikeEnvironment(
  mapWidth: number,
  mapHeight: number,
  parentBox: Rect | undefined,
  sceneOffset = 0,
  bottomReserve = 0,
): SpikeEnvironment {
  const k = clamp(mapWidth / SPIKE_REF_WIDTH, 0.45, 1.15);
  const spriteScale = SPIKE_SCALE * k;
  const usableHeight = Math.max(220, mapHeight - bottomReserve);
  const cover = journeyPlane({ width: mapWidth, height: mapHeight }, "cover");
  // Keep the branch wholly on the dry left forest bank in cover-plane coordinates: above ~34%
  // cover height, open water starts at x >= 45% in every scene; below that, the left bank ends at
  // x ≈ 23%. Clamp pine width so the rightmost paw (`BRANCH_MAX_T`) stays clear of the river even
  // on narrow/tall desktop viewports (e.g. 640×760).
  const narrowCover = cover.left < -40;
  const maxSafeCoverX = narrowCover ? 0.36 : 0.225;
  const maxRightPx = Math.max(130, cover.left + cover.width * maxSafeCoverX);
  const desiredPineWidth = Math.min(mapWidth * 0.24, Math.max(190, 410 * k));
  const pineWidth = Math.min(desiredPineWidth, maxRightPx / (BRANCH_MAX_T - 0.1));
  const pineLeft = -pineWidth * 0.1;
  const minLevel = Math.max(76, mapHeight * 0.17);
  if (parentBox !== undefined) {
    const base = {
      x: parentBox.left + parentBox.width * 0.52,
      y: parentBox.top + parentBox.height * 0.11,
    };
    const desiredLevel = base.y - Math.max(70, 134 * k) + sceneOffset * k;
    const maxCoverY = narrowCover ? cover.top + cover.height * 0.34 : base.y - 52;
    const maxLevel = Math.max(minLevel, Math.min(base.y - 52, maxCoverY));
    const level = clamp(desiredLevel, minLevel, maxLevel);
    const pineTop = level - (pineWidth * PINE_WALKWAY_Y) / PINE_WIDTH;
    return { base, hasParentRock: true, pineLeft, pineTop, pineWidth, level, spriteScale };
  }
  // At drive root (no parent boulder), Spike perches right on top of the mossy pine bough,
  // comfortably above the bottom waterline inspector even when expanded.
  const maxRootLevel = Math.min(
    usableHeight * 0.52,
    narrowCover ? cover.top + cover.height * 0.34 : mapHeight * 0.48,
  );
  const level = clamp(
    usableHeight * 0.42 + sceneOffset * k,
    Math.min(Math.max(minLevel, mapHeight * 0.2), maxRootLevel),
    Math.max(minLevel, maxRootLevel),
  );
  const pineTop = level - (pineWidth * PINE_WALKWAY_Y) / PINE_WIDTH;
  const base = {
    x: pineLeft + pineWidth * 0.44,
    y: level - pineWidth * 0.002,
  };
  return { base, hasParentRock: false, pineLeft, pineTop, pineWidth, level, spriteScale };
}

/** Map-pixel coordinates of a perch (`null` = base rock, `number` = `t` along the pine branch). */
export function spikePoint(env: SpikeEnvironment, place: number | null): { x: number; y: number } {
  if (place === null) return env.base;
  const t = clamp(place, BRANCH_MIN_T, BRANCH_MAX_T);
  let i = 1;
  while (i < PINE_KNOTS.length - 1 && PINE_KNOTS[i][0] < t) i += 1;
  const [a, ay] = PINE_KNOTS[i - 1];
  const [b, by] = PINE_KNOTS[i];
  const u = clamp((t - a) / Math.max(1e-6, b - a));
  return {
    x: env.pineLeft + t * env.pineWidth,
    y: env.level + ((mix(ay, by, u) - PINE_WALKWAY_Y) * env.pineWidth) / PINE_WIDTH,
  };
}

/** Calm, unhurried walk duration (ms) and stride cycles for a branch stroll. */
export function walkMetrics(
  from: number,
  to: number,
  env: SpikeEnvironment,
): {
  distance: number;
  duration: number;
  cycles: number;
} {
  const distance = Math.abs(to - from) * env.pineWidth;
  // Gentle, calm pace (~42 px/s on a 1876px map) so movement never distracts from work.
  const duration = Math.max(2200, distance * 24);
  const stride = Math.max(36, 90 * env.spriteScale * 1.45);
  const cycles = Math.max(1, Math.round(distance / stride));
  return { distance, duration, cycles };
}

/** Gentle, unhurried jump duration (ms). */
export const JUMP_DURATION_MS = 1480;
/** Calm, gliding bird-pass duration (ms). */
export const BIRDS_DURATION_MS = 6800;
/** Gentle bliss duration after petting (ms). */
export const PET_DURATION_MS = 2200;

/** Swallow spline control points `[ms, dx, dy]` (relative to Spike, scaled by `spriteScale`). */
const BIRD_POINTS: readonly (readonly [number, number, number])[] = [
  [0, 885, -580],
  [815, 562, -345],
  [1655, 205, -224],
  [2225, 72, -160],
  [2680, 13, -224],
  [3280, 108, -289],
  [3825, 201, -233],
  [4305, 80, -157],
  [4775, 26, -212],
  [5255, 130, -284],
  [6160, 610, -415],
  [6800, 870, -660],
];

/** Catmull-Rom position along the swallow pass at `ms` in `[0, BIRDS_DURATION_MS]`. */
export function swallowOffset(ms: number): [number, number] {
  const clamped = clamp(ms, 0, BIRDS_DURATION_MS);
  let i = 0;
  while (i < BIRD_POINTS.length - 2 && clamped > BIRD_POINTS[i + 1][0]) i += 1;
  const a = BIRD_POINTS[Math.max(0, i - 1)];
  const b = BIRD_POINTS[i];
  const d = BIRD_POINTS[i + 1];
  const e = BIRD_POINTS[Math.min(i + 2, BIRD_POINTS.length - 1)];
  const t = clamp((clamped - b[0]) / Math.max(1, d[0] - b[0]));
  const interp = (k: 1 | 2) =>
    0.5 *
    (2 * b[k] +
      (-a[k] + d[k]) * t +
      (2 * a[k] - 5 * b[k] + 4 * d[k] - e[k]) * t * t +
      (-a[k] + 3 * b[k] - 3 * d[k] + e[k]) * t * t * t);
  return [interp(1), interp(2)];
}

export type SpikeStep =
  | { type: "pose"; pose: number; duration: number; from: number | null }
  | {
      type: "walk";
      to: number;
      from: number;
      duration: number;
      cycles: number;
    }
  | { type: "jump"; to: number | null; from: number | null; duration: number }
  | { type: "birds"; from: number | null; duration: number }
  | { type: "pet"; from: number | null; duration: number };

export interface SpikeFrame {
  x: number;
  y: number;
  pose: number;
  sheet: "poses" | "walk" | "leap";
  flip: boolean;
  ground: number;
  /** Current normalized position along branch, or `null` on base perch. */
  place: number | null;
}

/** Pure pose/position evaluation for a given step & elapsed ms. */
export function evaluateSpike(
  step: SpikeStep,
  elapsed: number,
  place: number | null,
  env: SpikeEnvironment,
): SpikeFrame {
  const u = clamp(elapsed / Math.max(1, step.duration));
  if (step.type === "walk") {
    // Subtle smooth ease at start and end so Spike starts and stops walking gently.
    const progress = mix(u, smoothstep(u), 0.35);
    const currentPlace = mix(step.from, step.to, progress);
    const coord = spikePoint(env, currentPlace);
    return {
      x: coord.x,
      y: coord.y,
      pose: Math.floor(progress * 8 * step.cycles) % 8,
      sheet: "walk",
      flip: step.to < step.from,
      ground: 1,
      place: currentPlace,
    };
  }
  if (step.type === "jump") {
    const start = spikePoint(env, step.from);
    const end = spikePoint(env, step.to);
    const flip = end.x < start.x;
    const ascending = step.to !== null;
    const prep = step.duration * 0.21;
    const air = step.duration * 0.59;
    const rawT = clamp((elapsed - prep) / Math.max(1, air));
    const t = smoothstep(rawT);
    const arc = ascending
      ? Math.abs(start.y - end.y) * 0.55 + 8
      : Math.abs(start.y - end.y) * 0.48 + 6;
    const x = mix(start.x, end.x, t);
    const y = mix(start.y, end.y, t) - 4 * arc * t * (1 - t);
    const ground = Math.abs(2 * t - 1) ** 6;
    let pose = 5;
    if (elapsed < prep) pose = 0;
    else if (rawT < 0.16) pose = 1;
    else if (rawT < (ascending ? 0.53 : 0.29)) pose = 2;
    else if (rawT < (ascending ? 0.79 : 0.56)) pose = 3;
    else if (rawT < 1) pose = 4;
    return { x, y, pose, sheet: "leap", flip, ground, place: rawT >= 1 ? step.to : step.from };
  }
  const coord = spikePoint(env, place);
  if (step.type === "birds") {
    const reach1 = elapsed > step.duration * 0.29 && elapsed < step.duration * 0.4;
    const reach2 = elapsed > step.duration * 0.61 && elapsed < step.duration * 0.71;
    return {
      x: coord.x,
      y: coord.y,
      pose: reach1 || reach2 ? 7 : 6,
      sheet: "poses",
      flip: false,
      ground: 1,
      place,
    };
  }
  if (step.type === "pet") {
    return { x: coord.x, y: coord.y, pose: 2, sheet: "poses", flip: false, ground: 1, place };
  }
  return { x: coord.x, y: coord.y, pose: step.pose, sheet: "poses", flip: false, ground: 1, place };
}
