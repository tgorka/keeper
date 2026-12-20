/**
 * The river map's ambience, pure (journey E02 S5; RJ/AD-10, RJ/AD-12, INV-16): the three lights
 * and their order, the one cookie that keeps the person's Light and Motion choices on this device,
 * whether motion runs at start, the hit-tests the map's pointer handlers ask (open water, a lantern),
 * the drifting leaves of a landscape, the calico's poses and its box. Nothing here reads the DOM;
 * `use-ambience.ts` hands it cookies, points and rects.
 *
 * Every coordinate of `scene.json` is stage percent, as `slots.json`: `x` of the stage's width, `y`
 * of its height (the art's 1672×941).
 */
import SCENE from "./scene.json";
import SLOTS from "./slots.json";

const STAGE = SLOTS.stage;

// ── Lights ────────────────────────────────────────────────────────────────────────────────────

/** Soft shade (the default), Original and Dusk, in the order `L` cycles them (E02-REQ-36). */
export const LIGHTS = ["soft-shade", "original", "dusk"] as const;
export type Light = (typeof LIGHTS)[number];

export const LIGHT_LABEL: Record<Light, string> = {
  "soft-shade": "Soft shade",
  original: "Original",
  dusk: "Dusk",
};

export function nextLight(light: Light): Light {
  return LIGHTS[(LIGHTS.indexOf(light) + 1) % LIGHTS.length];
}

const isLight = (value: string): value is Light => (LIGHTS as readonly string[]).includes(value);

// ── The cookie ────────────────────────────────────────────────────────────────────────────────

/** The one cookie the journey's ambience is kept in, per device (no `localStorage`). */
export const AMBIENCE_COOKIE = "keeper_journey_ambience";
/** A year, as the folds and the column widths keep theirs. */
export const AMBIENCE_MAX_AGE = 60 * 60 * 24 * 365;

/** What the cookie holds: a choice the person never made is `null`. */
export interface StoredAmbience {
  light: Light | null;
  motion: boolean | null;
}

/**
 * The choices `cookie` (a whole `document.cookie` jar) keeps, tolerant: a missing cookie, an entry
 * this build does not know, a value out of range and bytes that are not percent-encoding at all
 * each leave that choice unmade, never a throw.
 */
export function readAmbience(cookie: string): StoredAmbience {
  const stored: StoredAmbience = { light: null, motion: null };
  for (const pair of cookie.split(";")) {
    const separator = pair.indexOf("=");
    if (separator === -1 || pair.slice(0, separator).trim() !== AMBIENCE_COOKIE) continue;
    let decoded: string;
    try {
      decoded = decodeURIComponent(pair.slice(separator + 1).trim());
    } catch {
      // Not percent-encoding: no entry this reader could trust; every choice stays unmade.
      continue;
    }
    for (const entry of decoded.split("|")) {
      const colon = entry.indexOf(":");
      if (colon === -1) continue;
      const key = entry.slice(0, colon);
      const value = entry.slice(colon + 1);
      if (key === "light" && isLight(value)) stored.light = value;
      if (key === "motion" && (value === "on" || value === "off")) stored.motion = value === "on";
    }
  }
  return stored;
}

/** The `document.cookie` assignment that keeps `stored`; an unmade choice is not written. */
export function ambienceCookie(stored: StoredAmbience): string {
  const entries: string[] = [];
  if (stored.light !== null) entries.push(`light:${stored.light}`);
  if (stored.motion !== null) entries.push(`motion:${stored.motion ? "on" : "off"}`);
  return `${AMBIENCE_COOKIE}=${encodeURIComponent(entries.join("|"))}; path=/; max-age=${AMBIENCE_MAX_AGE}; samesite=lax`;
}

/**
 * Whether ambient motion runs when the view opens (E02-REQ-41, E02-REQ-43): never while the
 * system asks for reduced motion, whatever the cookie keeps (a stored "on" does not override it);
 * else the stored choice, on by default. Turning Motion on in the view runs it for the session.
 */
export function motionAtStart(reduced: boolean, stored: boolean | null): boolean {
  if (reduced) return false;
  return stored ?? true;
}

// ── The scene ─────────────────────────────────────────────────────────────────────────────────

/** A point in stage percent. */
export interface ScenePoint {
  x: number;
  y: number;
}

export interface Lantern extends ScenePoint {
  /** The glow's radius, in percent of the stage's width. */
  r: number;
}

export interface Pool extends ScenePoint {
  /** The ring's widest, in percent of the stage's width. */
  w: number;
}

export interface SceneRect extends ScenePoint {
  w: number;
  h: number;
}

export interface Glint extends ScenePoint {
  /** How far down the reflection shimmers, in percent of the stage's height. */
  h: number;
}

export interface Scene {
  /** The open water: a polygon of `[x, y]` stage-percent points. */
  water: [number, number][];
  lanterns: Lantern[];
  pools: Pool[];
  /** The river's line, upstream to downstream: where the leaves drift. */
  river: ScenePoint[];
  /** The calico's feet, beside the parent slot. */
  calico: ScenePoint;
  /** The falls' streaks fall inside this rectangle (the falls only). */
  streaks?: SceneRect;
  /** Lantern reflections under the bridge (the bridge only). */
  glints?: Glint[];
}

export type SceneId = keyof typeof SCENE;

export const SCENES = SCENE as unknown as Record<SceneId, Scene>;

/** Distance between two stage-percent points, in art pixels (x and y are of different sides). */
function artDistance(a: ScenePoint, b: ScenePoint): number {
  return Math.hypot(((a.x - b.x) * STAGE.width) / 100, ((a.y - b.y) * STAGE.height) / 100);
}

/** Whether `point` is inside `polygon` (even-odd ray casting), both in stage percent. */
export function insideWater(point: ScenePoint, polygon: readonly (readonly [number, number])[]) {
  let inside = false;
  for (let i = 0, j = polygon.length - 1; i < polygon.length; j = i, i += 1) {
    const [xi, yi] = polygon[i];
    const [xj, yj] = polygon[j];
    if (yi > point.y !== yj > point.y && point.x < ((xj - xi) * (point.y - yi)) / (yj - yi) + xi) {
      inside = !inside;
    }
  }
  return inside;
}

/** How near a lantern a pointer must be to light it, in art pixels (the prototype's 42–48). */
export const LANTERN_HIT = 46;

/** The lantern under `point` (the nearest within {@link LANTERN_HIT}), or `-1`. */
export function lanternAt(point: ScenePoint, lanterns: readonly Lantern[]): number {
  let best = -1;
  let nearest = LANTERN_HIT;
  lanterns.forEach((lantern, index) => {
    const distance = artDistance(point, lantern);
    if (distance <= nearest) {
      best = index;
      nearest = distance;
    }
  });
  return best;
}

// ── Leaves ────────────────────────────────────────────────────────────────────────────────────

/** At most this many leaves are mounted at a time (E02-REQ-39, RJ/AD-12). */
export const MAX_LEAVES = 12;
/** How many drift in each landscape. */
export const LEAF_COUNT = 8;
/** Waypoints a leaf passes, the keyframes `journey-leaf` has (0, 25, 50, 75, 100 %). */
export const LEAF_STOPS = 5;

/** One leaf's drift: its waypoints in `cqw` of the stage, and its timing. */
export interface Leaf {
  /** `[x, y]` per stop, both in percent of the stage's width (`cqw`). */
  points: [number, number][];
  /** Seconds for one drift from the top of the river to the bottom. */
  duration: number;
  /** A negative delay, in seconds: the leaf starts part-way down, so the river is never empty. */
  delay: number;
  /** Degrees it turns at each stop. */
  turns: number[];
  /** The colour it takes: a maple's red or a lantern's gold. */
  tone: "red" | "gold";
}

/** `count` stage-percent points evenly spaced along the polyline `line`. */
function resample(line: readonly ScenePoint[], count: number): ScenePoint[] {
  const lengths = [0];
  for (let i = 1; i < line.length; i += 1) {
    lengths.push(lengths[i - 1] + artDistance(line[i - 1], line[i]));
  }
  const total = lengths[lengths.length - 1];
  return Array.from({ length: count }, (_, k) => {
    const at = (total * k) / (count - 1);
    const found = lengths.findIndex((length) => length >= at);
    if (found === 0) return line[0];
    const i = found < 0 ? line.length - 1 : found;
    const span = lengths[i] - lengths[i - 1] || 1;
    const u = (at - lengths[i - 1]) / span;
    return {
      x: line[i - 1].x + (line[i].x - line[i - 1].x) * u,
      y: line[i - 1].y + (line[i].y - line[i - 1].y) * u,
    };
  });
}

const round = (value: number) => Math.round(value * 100) / 100;

/**
 * The leaves drifting down `scene`'s river (≤ {@link MAX_LEAVES}): each follows the river's line,
 * set off to one side by its own lateral offset that widens downstream, with its own duration and
 * a negative delay spreading them along the river. Deterministic: the same landscape always gives
 * the same leaves, so a re-render (a watch tick) changes nothing the animation reads.
 */
export function leavesFor(scene: Scene, count = LEAF_COUNT): Leaf[] {
  const n = Math.min(Math.max(count, 0), MAX_LEAVES);
  const line = resample(scene.river, LEAF_STOPS);
  const toCqw = (point: ScenePoint): [number, number] => [
    round(point.x),
    round((point.y * STAGE.height) / STAGE.width),
  ];
  return Array.from({ length: n }, (_, i) => {
    // Spread across the river, both banks visited in turn: −0.9, 0.36, −0.36, 0.9, 0.18, …
    const side = ((((i * 7) % 11) - 5) / 5) * 0.9;
    const points = line.map((point, k) => {
      const widen = 0.4 + (k / (LEAF_STOPS - 1)) * 1.1;
      return toCqw({ x: point.x + side * 2.2 * widen, y: point.y + side * 0.6 * widen });
    });
    const duration = 26 + ((i * 5) % 9);
    return {
      points,
      duration,
      delay: -round((duration * i) / n),
      turns: [0, 50, -25, 70, 15].map((degrees) => (i % 2 === 0 ? degrees : -degrees)),
      tone: i % 3 === 1 ? "gold" : "red",
    };
  });
}

// ── The calico ────────────────────────────────────────────────────────────────────────────────

/** The calico's three poses: back turned, looking back, the sleeping loaf (E02-REQ-40). */
export type Pose = 1 | 2 | 3;
export const POSES: Record<Pose, string> = {
  1: "calico-back",
  2: "calico-look",
  3: "calico-loaf",
};

/** The pose after the one shown: back → look → loaf → back. */
export function nextPose(shown: Pose): Pose {
  return shown === 1 ? 2 : shown === 2 ? 3 : 1;
}

/**
 * The calico's box, in percent of the stage's width (`cqw`, river.css `.journey-calico`): as tall
 * as its tallest pose (look, 618 px in the derived art) and as wide as its widest (the loaf, 491
 * px), all three at one scale, so the back-turned cat is about 60 px tall on a 1672 px stage
 * (DESIGN.md `calico-height`).
 */
export const CALICO = { height: 3.4, width: 2.7 } as const;

export interface CalicoRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * The calico's box in a map whose stones' plane is `plane` (`journeyPlane` in layout.ts): its feet
 * at `at` (stage percent), centred on them.
 */
export function calicoRect(
  plane: { left: number; top: number; width: number; height: number },
  at: ScenePoint,
): CalicoRect {
  const width = (plane.width * CALICO.width) / 100;
  const height = (plane.width * CALICO.height) / 100;
  return {
    left: plane.left + (plane.width * at.x) / 100 - width / 2,
    top: plane.top + (plane.height * at.y) / 100 - height,
    width,
    height,
  };
}
