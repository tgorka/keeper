/**
 * The dry land Spike has on the map: the pine bough, which is a part of the scene and drawn with it, and
 * the parent outcrop. Pure geometry; he comes later (`spike-later.tsx`), and `spike.ts` moves him on it.
 */
import { journeyPlane, type LandscapeId, type Rect } from "./layout";

/**
 * Overall scale multiplier relative to the 1876 px prototype so Spike matches the previous calico's
 * natural miniature proportion (~3.5–3.8 cqw tall) against the woodland landscape.
 */
export const SPIKE_SCALE = 0.44;
export const SPIKE_REF_WIDTH = 1876;

/** Pine bough (`spike-pine`, 2172×724), and where its mossy walkway is. */
export const PINE_WIDTH = 2172;
export const PINE_WALKWAY_Y = 402;

/** Safe dry-land range along the pine branch (`t` in `[0, 1]`). */
export const BRANCH_MIN_T = 0.24;
export const BRANCH_MAX_T = 0.74;

/** How far the bough stands from its place in each scene. */
export const SCENE_Y_OFFSET: Record<LandscapeId, number> = {
  bend: 6,
  bridge: 0,
  falls: -5,
};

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
