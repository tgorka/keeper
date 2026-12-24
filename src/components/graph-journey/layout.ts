/**
 * The river map's layout, pure (journey E02 S2; RJ/AD-2, RJ/AD-10): which landscape a depth
 * shows, how many child stones a Journey page holds, which slot of `slots.json` each stone of a
 * `graph.river` frame sits in, the pager's copy and the
 * keyboard map. Nothing here reads the replica or the DOM; the view hands it frames and keys.
 */

import { type ModifierKeys, readChord } from "@/lib/chord";
import type {
  GraphRiverBankVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
import { usePlatformStore } from "@/lib/stores/platform";
import type { Room } from "./places/slots";
import SLOTS from "./slots.json";

/** The stage the art and the slots share: the landscapes' own size (1672×941). */
export const STAGE = SLOTS.stage;

export type LandscapeId = keyof typeof SLOTS.landscapes;
export type ScrimId = "scrim" | "scrim-strong";

/** One place a stone may sit in a landscape, in stage percent. */
export interface Slot {
  x: number;
  y: number;
  /** The stone's width, in percent of the stage's width. */
  scale: number;
  /** The boulder cut-out under the stone's label. */
  cutout: string;
  /** The forest-floor strip at its foot, if any. */
  floor: string | null;
  scrim: ScrimId;
}

export interface Landscape {
  art: string;
  title: string;
  rootCutout: string;
  recordsCutout: string;
  river: Slot;
  parent: Slot;
  right: Slot[];
  sources: Slot[];
}

export const LANDSCAPES = SLOTS.landscapes as Record<LandscapeId, Landscape>;

/** E02-REQ-16: depth (root = 1) ≤ 2 is the bend, 3 the bridge, deeper the falls (RJ/AD-9). */
export function landscapeFor(depth: number): LandscapeId {
  if (depth <= 2) return "bend";
  if (depth === 3) return "bridge";
  return "falls";
}

/** E02-REQ-47: a Journey page holds as many child stones as the landscape's right bank has slots. */
export function pageSizeFor(depth: number): number {
  return LANDSCAPES[landscapeFor(depth)].right.length;
}

// ── The stones' plane ─────────────────────────────────────────────────────────────────────

/** How the art's plane sits in a map: covering it, or inside it. */
export type PlaneFit = "cover" | "contain";

export interface Rect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * The most a Journey label may be tall, in percent of the stage's width (`cqw`, `river.css`), by
 * where its stone sits: what keeps every label inside the map and clear of every other label in
 * each landscape's slots (proven in `layout.test.ts`). Taller content is clipped, never spilled.
 */
export const LABEL_MAX_HEIGHT = { river: 40, parent: 16, right: 7.5, source: 10 } as const;
/** A label is at most this share of its stone's width (`.journey-label { max-width: 88% }`). */
export const LABEL_MAX_WIDTH = 0.88;

/**
 * The stage (the stones' and edges' plane, the art's 1672:941) in a `width`×`height` map, as
 * `river.css` places `.journey-stage`: `cover` is at least the map's width and height, centred
 * horizontally and anchored to the bottom (the river stays in view); `contain` fits inside the
 * map, centred both ways.
 */
export function journeyPlane(map: { width: number; height: number }, fit: PlaneFit): Rect {
  const ratio = STAGE.width / STAGE.height;
  const width =
    fit === "cover"
      ? Math.max(map.width, map.height * ratio)
      : Math.min(map.width, map.height * ratio);
  const height = width / ratio;
  return {
    left: (map.width - width) / 2,
    top: fit === "cover" ? map.height - height : (map.height - height) / 2,
    width,
    height,
  };
}

/**
 * A stone's box in the map: centred on its slot, its slot's width, and as tall as its cut-out
 * (`aspect` is the cut-out's height over its width), as `.journey-stone` lays one out.
 */
export function stoneRect(
  plane: Rect,
  slot: { x: number; y: number; scale: number },
  aspect: number,
): Rect {
  const width = (plane.width * slot.scale) / 100;
  const height = width * aspect;
  return {
    left: plane.left + (plane.width * slot.x) / 100 - width / 2,
    top: plane.top + (plane.height * slot.y) / 100 - height / 2,
    width,
    height,
  };
}

/** The most lines a stone gives its sentence. */
const SENTENCE_LINES = 2;

/**
 * How many lines of its sentence a stone of `box` has room for, beside its name and `more` lines, with
 * its type as `river.css` sizes it by the map's width; `scale` is the share of that width its slot has.
 * Where the sentence stands alone under the name it always has the one line the names had.
 */
export function sentenceLines(box: Rect | undefined, scale: number, more: number): number {
  if (box === undefined) return SENTENCE_LINES;
  const map = (box.width * 100) / scale;
  const sized = (least: number, share: number, most: number) =>
    Math.max(least, Math.min(most, map * share)) * 1.3;
  const name = map <= 1020 ? sized(13, 0.019, 18) : sized(13, 0.0145, 28);
  // The rock bears words on about four fifths of its height.
  const free = (box.height * 0.8 - name) / sized(11, 0.0095, 18) - 0.5 - more;
  return Math.max(more === 0 ? 1 : 0, Math.min(SENTENCE_LINES, Math.floor(free)));
}

/**
 * How many lines of its overview an opened stone of `height` folds to: fewer on a low map, and none
 * where they would leave its list no row.
 */
export function overviewLines(height: number): number {
  return height >= 360 ? 3 : height >= 300 ? 2 : height >= 250 ? 1 : 0;
}

/** Where a stone sits in Journey, and as what. */
export interface PlacedStone {
  stone: GraphRiverStoneVm;
  place: "river" | "parent" | "right" | "source";
  slot: Slot;
}

/** The bank whose owner is `owner`, if the frame drew one. */
export function bankOf(frame: GraphRiverOutput, owner: string): GraphRiverBankVm | undefined {
  return frame.banks.find((bank) => bank.owner === owner);
}

/** The stone of the frame whose rows hold row `id`. */
export function stoneOfRow(frame: GraphRiverOutput, id: string): GraphRiverStoneVm | undefined {
  return frame.stones.find((stone) => stone.rows.some((row) => row.node.id === id));
}

/**
 * The path from the domain's root to stone `id` of `frame`: the frame's path up to it when it is on
 * the path, else its bank owner's path and the stone (an unfolded Chart grandchild: the focus, its
 * child, the stone), walked as {@link stoneDepth} walks it. A stone no owner chain brings to the
 * path (a source stone) is the frame's path and the stone, as far as this frame knows.
 */
export function pathTo(frame: GraphRiverOutput, id: string): GraphRiverNodeVm[] {
  const byId = new Map(frame.stones.map((stone) => [stone.node.id, stone.node]));
  const of = (node: string, seen: ReadonlySet<string>): GraphRiverNodeVm[] | null => {
    const at = frame.path.findIndex((p) => p.id === node);
    if (at >= 0) return frame.path.slice(0, at + 1);
    const self = byId.get(node);
    if (seen.has(node) || self === undefined) return null;
    const bank = frame.banks.find((b) => b.stones.includes(node));
    if (bank === undefined) return null;
    const owner = of(bank.owner, new Set([...seen, node]));
    return owner === null ? null : [...owner, self];
  };
  const walked = of(id, new Set());
  if (walked !== null) return walked;
  const stone = byId.get(id);
  return stone === undefined ? [...frame.path] : [...frame.path, stone];
}

/** The row `id` on any stone of the frame: the selected row's node. */
export function rowOf(frame: GraphRiverOutput, id: string): GraphRiverNodeVm | undefined {
  for (const stone of frame.stones) {
    const row = stone.rows.find((r) => r.node.id === id);
    if (row !== undefined) return row.node;
  }
  return undefined;
}

/**
 * The depth (root = 1) a stone of `frame` would have as the focus, so a step asks for its
 * landscape's page size at once: a path node's own, a bank member's its owner's plus one (an
 * unfolded Chart bank's grandchild is two below the focus). A source stone's depth is unknown here:
 * the focus's, corrected by the frame that answers.
 */
export function stoneDepth(frame: GraphRiverOutput, id: string, source = false): number {
  const focusDepth = Math.max(frame.path.length, 1);
  const of = (node: string, seen: ReadonlySet<string>): number | null => {
    const at = frame.path.findIndex((p) => p.id === node);
    if (at >= 0) return at + 1;
    if (seen.has(node)) return null;
    const bank = frame.banks.find((b) => b.stones.includes(node));
    if (bank === undefined) return null;
    const owner = of(bank.owner, new Set([...seen, node]));
    return owner === null ? null : owner + 1;
  };
  return of(id, new Set()) ?? (source ? focusDepth : focusDepth + 1);
}

/**
 * Journey's placement (E02-REQ-09): the current stone in the river, its parent on the left bank,
 * the current stone's bank on the right in the bank's order, source stones in the source slots. A
 * stone with no free slot is not drawn (the frame never holds more than the landscape has).
 */
export function journeyPlacement(frame: GraphRiverOutput, landscape: Landscape): PlacedStone[] {
  const placed: PlacedStone[] = [];
  const byId = new Map(frame.stones.map((stone) => [stone.node.id, stone]));
  const current = byId.get(frame.focus);
  if (current !== undefined) {
    const depth = frame.path.length;
    const cutout =
      depth <= 1
        ? landscape.rootCutout
        : current.view.mode === "records"
          ? landscape.recordsCutout
          : landscape.river.cutout;
    placed.push({ stone: current, place: "river", slot: { ...landscape.river, cutout } });
  }
  const parent = frame.parent == null ? undefined : byId.get(frame.parent);
  if (parent !== undefined) {
    placed.push({ stone: parent, place: "parent", slot: landscape.parent });
  }
  const children = bankOf(frame, frame.focus)?.stones ?? [];
  children.forEach((id, index) => {
    const stone = byId.get(id);
    const slot = landscape.right[index];
    if (stone !== undefined && slot !== undefined) {
      placed.push({ stone, place: "right", slot });
    }
  });
  frame.stones
    .filter((stone) => stone.role === "source")
    .forEach((stone, index) => {
      const slot = landscape.sources[index];
      if (slot !== undefined) placed.push({ stone, place: "source", slot });
    });
  return placed;
}

/** Two boxes share a point: touching sides do not count. */
const meets = (a: Rect, b: Rect) =>
  a.left < b.left + b.width &&
  b.left < a.left + a.width &&
  a.top < b.top + b.height &&
  b.top < a.top + a.height;

/** Air between two stones of one bank that the flags pushed together. */
const STONE_GAP = 6;
/** What the parent still says its name and its count in. */
const PARENT_MIN = 56;
/** Under this the current stone rather gives width to a source above it than height. */
const RIVER_MIN = 200;

/**
 * The left bank between `top` and `bottom`: the first source, the parent, the second source, each
 * where it was when that is free. What does not fit is taken from the parent first, which has the
 * most, then from all alike.
 */
function settleLeft(
  column: readonly { box: Rect; parent: boolean }[],
  { top, bottom }: Room["left"],
): void {
  const free = bottom - top - STONE_GAP * (column.length - 1);
  const tall = () => column.reduce((sum, { box }) => sum + box.height, 0);
  const parent = column.find((one) => one.parent)?.box;
  if (parent !== undefined && tall() > free) {
    parent.height = Math.max(PARENT_MIN, parent.height - (tall() - free));
  }
  const share = Math.min(1, free / tall());
  let head = top;
  for (const { box } of column) {
    // Shrunk about its own middle, so a stone keeps its spot while there is room for it.
    const middle = box.top + box.height / 2;
    box.height *= share;
    box.top = Math.max(head, middle - box.height / 2);
    head = box.top + box.height + STONE_GAP;
  }
  let foot = bottom;
  for (const { box } of [...column].reverse()) {
    box.top = Math.min(box.top, foot - box.height);
    foot = box.top - STONE_GAP;
  }
}

/**
 * The right bank between `top` and `bottom`: where the landscape has its stones when they all fit
 * there, else evenly spread, each as tall as it may be.
 */
function settleRight(column: readonly Rect[], { top, bottom }: Room["right"]): void {
  let end = top;
  const fits = column.every((box) => {
    const free = box.top >= end && box.top + box.height <= bottom;
    end = box.top + box.height;
    return free;
  });
  if (fits) return;
  const free = bottom - top - STONE_GAP * (column.length - 1);
  for (const box of column) box.height = Math.min(box.height, free / column.length);
  const spare = column.reduce((left, box) => left - box.height, free) / (column.length + 1);
  let head = top + spare;
  for (const box of column) {
    box.top = head;
    head += box.height + STONE_GAP + spare;
  }
}

/** The current stone between `top` and `bottom`: moved while it fits, then shortened. */
function settleRiver(box: Rect, { top, bottom }: Room["river"]): void {
  box.height = Math.min(box.height, bottom - top);
  box.top = Math.max(top, Math.min(box.top, bottom - box.height));
}

/**
 * Actual bounds on the visible Journey map in CSS pixels. The landscape can still crop
 * behind this plane, but neither a cropped bank nor the waterline inspector can hide a control.
 *
 * `room` is what the pinned places' flags leave (`placesLayout`): every stone keeps inside it, and a
 * child past `room.right.slots` has no box at all, so the caller draws no more than that. With
 * `null` the map is as it is without flags.
 */
export function journeyBounds(
  placed: readonly PlacedStone[],
  width: number,
  height: number,
  expanded: boolean,
  bottomReserve = 0,
  room: Room | null = null,
): Map<string, Rect> {
  const phone = width <= 630;
  const tight = width <= 1020;
  const usableHeight = phone ? height : Math.max(280, height - bottomReserve);
  const children = placed
    .filter((p) => p.place === "right")
    .slice(0, room?.right.slots ?? Number.POSITIVE_INFINITY);
  const sources = placed.filter((p) => p.place === "source");
  // A tight map's lone stone is wide enough to reach the flags on both banks: with flags up it keeps
  // the column it has beside children.
  const mixed = children.length > 0 || (room !== null && tight);
  const boxes = new Map<string, Rect>();
  const put = (p: PlacedStone, x: number, y: number, w: number, h: number) => {
    boxes.set(p.stone.node.id, { left: x - w / 2, top: y - h / 2, width: w, height: h });
  };
  for (const p of placed) {
    const { place, slot } = p;
    const x = (width * slot.x) / 100;
    const y = (usableHeight * slot.y) / 100;
    const w = (width * slot.scale) / 100;
    if (place === "parent") {
      const size = phone ? Math.min(130, width * 0.3) : tight ? width * 0.205 : w;
      put(
        p,
        phone ? width * 0.176 : tight ? width * 0.132 : x,
        phone ? 139 : y,
        size,
        Math.min(size * 0.81, usableHeight * 0.3),
      );
    } else if (place === "right") {
      const i = children.indexOf(p);
      if (i < 0) continue;
      const size = phone ? Math.min(110, width * 0.222) : tight ? width * 0.193 : w;
      if (phone) {
        put(
          p,
          width * (i % 2 ? 0.61 : 0.855),
          80 + Math.floor(i / 2) * 54 + (i % 2) * 21,
          size,
          Math.min(49, size * 0.5),
        );
      } else if (bottomReserve > 0) {
        // Leave vertical room at the bottom of the right column for the scroll indicator pill.
        const slotY = Math.min(usableHeight - 44, (usableHeight * (slot.y * 0.94)) / 100);
        put(
          p,
          tight ? width * (i % 2 ? 0.862 : 0.835) : x - width * 0.012,
          slotY,
          size,
          Math.min(size * 0.48, usableHeight * (children.length === 5 ? 0.15 : 0.17)),
        );
      } else {
        put(
          p,
          tight ? width * (i % 2 ? 0.879 : 0.85) : x,
          y,
          size,
          Math.min(size * 0.48, height * (children.length === 5 ? 0.142 : 0.158)),
        );
      }
    } else if (place === "source") {
      const i = sources.indexOf(p);
      if (phone) {
        put(
          p,
          ((i + 0.5) * width) / sources.length,
          250,
          Math.min(160, width / sources.length - 6),
          54,
        );
      } else {
        // Keep the two left sources above/below the parent, and the third below the crumbs.
        const size = Math.min(w, usableHeight * 0.29);
        const h = Math.max(50, Math.min(size * 0.6, usableHeight * 0.15));
        put(p, i < 2 && tight ? width * 0.132 : x, Math.max(y, 61 + h / 2), size, h);
      }
    }
  }
  if (room !== null && !phone) {
    const boxOf = (p: PlacedStone | undefined) => p && boxes.get(p.stone.node.id);
    const parent = boxOf(placed.find((p) => p.place === "parent"));
    const [above, below] = [boxOf(sources[0]), boxOf(sources[1])];
    settleLeft(
      [
        { box: above, parent: false },
        { box: parent, parent: true },
        { box: below, parent: false },
      ].filter((one): one is { box: Rect; parent: boolean } => one.box !== undefined),
      room.left,
    );
    settleRight(
      children.flatMap((p) => boxOf(p) ?? []),
      room.right,
    );
  }
  const current = placed.find((p) => p.place === "river");
  if (!current) return boxes;
  if (phone) {
    // Over the bottom bar, or over the flags that stand on it.
    const foot = room === null ? 58 : height - room.river.bottom;
    const free = height - ((sources.length ? 290 : 219) + foot);
    const h = expanded ? Math.min(455, free) : Math.min(220, free);
    put(
      current,
      width / 2,
      height - foot - free / 2 + (expanded ? (free - h) / 2 : 0),
      Math.min(width * (expanded ? 0.99 : 0.63), expanded ? 475 : 290),
      h,
    );
    return boxes;
  }
  const { slot } = current;
  if (!expanded) {
    const w = Math.min((width * slot.scale) / 100, usableHeight * 0.65);
    put(current, (width * slot.x) / 100, (usableHeight * slot.y) / 100, w, w * 0.8);
    const box = boxes.get(current.stone.node.id);
    if (room !== null && box !== undefined) settleRiver(box, room.river);
    return boxes;
  }
  const w = Math.min(
    width * (tight ? (mixed ? 0.48 : 0.512) : mixed ? 0.409 : 0.435),
    bottomReserve > 0 ? usableHeight * 1.05 : height * 0.97,
  );
  const h = Math.min(
    usableHeight *
      (bottomReserve > 0
        ? slot.y === LANDSCAPES.falls.river.y
          ? 0.74
          : 0.78
        : slot.y === LANDSCAPES.falls.river.y
          ? 0.668
          : 0.7),
    width * (bottomReserve > 0 ? 0.52 : 0.55),
  );
  const x = tight ? width * (mixed ? 0.493 : 0.523) : (width * slot.x) / 100;
  if (room !== null) {
    const middle = (usableHeight * (bottomReserve > 0 ? Math.min(slot.y, 58) : slot.y)) / 100;
    const box = { left: x - w / 2, top: middle - h / 2, width: w, height: h };
    settleRiver(box, room.river);
    const bank = Math.min(
      width * 0.747,
      ...children.map((p) => boxes.get(p.stone.node.id)?.left ?? width),
    );
    for (const [i, source] of sources.entries()) {
      const beside = boxes.get(source.stone.node.id);
      if (beside === undefined) continue;
      if (i === 2) beside.left = Math.min(beside.left, bank - 4 - beside.width);
      if (!meets(box, beside)) continue;
      if (i < 2) {
        const left = beside.left + beside.width + 4;
        box.width -= left - box.left;
        box.left = left;
        continue;
      }
      // The third source hangs under the search field. It stands over the current stone while that
      // leaves it its height, else beside it, as far toward the right bank as that bank lets it.
      beside.top = Math.min(beside.top, room.river.top);
      const top = beside.top + beside.height + 4;
      if (box.top + box.height - top >= RIVER_MIN) {
        box.height -= top - box.top;
        box.top = top;
        continue;
      }
      beside.left = bank - 4 - beside.width;
      box.width = Math.min(box.width, beside.left - 4 - box.left);
    }
    boxes.set(current.stone.node.id, box);
    return boxes;
  }
  const y =
    bottomReserve > 0
      ? Math.min(usableHeight - h / 2 - 8, (usableHeight * Math.min(slot.y, 58)) / 100)
      : (height * slot.y) / 100;
  let left = x - w / 2;
  let top = bottomReserve > 0 ? Math.max(46, y - h / 2) : y - h / 2;
  for (const [i, source] of sources.entries()) {
    const box = boxes.get(source.stone.node.id);
    if (
      !box ||
      box.left >= x + w / 2 ||
      box.top >= top + h ||
      box.left + box.width <= left ||
      box.top + box.height <= top
    )
      continue;
    if (i < 2) left = box.left + box.width + 4;
    else top = box.top + box.height + 4;
  }
  boxes.set(current.stone.node.id, {
    left,
    top,
    width: x + w / 2 - left,
    height:
      bottomReserve > 0
        ? Math.max(180, top + h > usableHeight - 4 ? usableHeight - 4 - top : h)
        : y + h / 2 - top,
  });
  return boxes;
}

/** How far over a phone's unfolded bar its veil reaches, fading (`river-search.css`). */
export const BAR_FADE = 32;
/** The share of a stone's height that is rock under its face (`.journey-face`). */
const UNDER_FACE = 0.13;
/** Where a phone's bank ends, and the stone in the river may begin. */
const UNDER_BANK = 219;
/** So tall the stone that answers is at least: its head, and the first results. */
const ANSWER_LEAST = 260;

/**
 * The stone that answers, on a phone while its bar is unfolded over the `room` pixels at the map's
 * foot: its face ends where the bar's veil begins, so what is read on it is under nothing. It gives
 * height for that, and in a low map stands over the bank as well.
 */
export function aboveBar(box: Rect, height: number, room: number): Rect {
  const end = height - room - BAR_FADE;
  const tall = (top: number) => (end - top) / (1 - UNDER_FACE);
  const h = Math.min(box.height, Math.max(tall(UNDER_BANK), Math.min(ANSWER_LEAST, tall(56))));
  return { ...box, top: end - h * (1 - UNDER_FACE), height: h };
}

// ── Copy ──────────────────────────────────────────────────────────────────────────────────────

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

/** A stone's counts line: "11 collections · 47 files"; an empty one is "Nothing here yet". */
/** What a row says of the files that are variants of its own (D-90). */
export const variantsLine = (count: number): string => plural(count, "variant", "variants");

export function countsLine(stone: GraphRiverStoneVm): string {
  const parts: string[] = [];
  if (stone.collections > 0) parts.push(plural(stone.collections, "collection", "collections"));
  if (stone.entries > 0) parts.push(plural(stone.entries, "file", "files"));
  return parts.length === 0 ? "Nothing here yet" : parts.join(" · ");
}

/** Every member of a stone: its collections and its entries. */
export const itemCount = (stone: GraphRiverStoneVm) => stone.collections + stone.entries;

export function itemsLine(stone: GraphRiverStoneVm): string {
  return plural(itemCount(stone), "item", "items");
}

/** The Journey pager (E02-REQ-14): its two lines and which way it may turn. */
export interface PagerCopy {
  range: string;
  hidden: string | null;
  canPrevious: boolean;
  canNext: boolean;
  /** Members below the shown priority that Reveal would bring in. */
  belowPriority: number;
}

/**
 * "1–4 of 11 collections" / "4 hidden by priority" (never those a later page holds), or "All 5
 * collections" when one page holds them all. The last page is the one that reaches the members at or above the shown priority.
 */
export function pagerCopy(bank: GraphRiverBankVm): PagerCopy {
  const shown = bank.stones.length;
  const from = bank.first + 1;
  const to = bank.first + shown;
  const reachable = Math.max(bank.total - bank.below_priority, 0);
  const noun = bank.total === 1 ? "collection" : "collections";
  const range =
    bank.first === 0 && shown === bank.total
      ? `All ${plural(bank.total, "collection", "collections")}`
      : shown === 0
        ? `0 of ${bank.total} ${noun}`
        : `${from}–${to} of ${bank.total} ${noun}`;
  return {
    range,
    hidden: bank.below_priority > 0 ? `${bank.below_priority} hidden by priority` : null,
    canPrevious: bank.first > 0,
    canNext: to < reachable,
    belowPriority: bank.below_priority,
  };
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** "18 Dec" from an ISO date, as the rows show it; anything else as it is. */
export function shortDate(date: string | null | undefined): string | null {
  if (date == null) return null;
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(date);
  if (match === null) return date;
  const month = MONTHS[Number(match[2]) - 1];
  return month === undefined ? date : `${Number(match[3])} ${month}`;
}

/** "18 Dec 2026" from an ISO date, as the inspector shows it; anything else as it is. */
export function longDate(date: string | null | undefined): string | null {
  const short = shortDate(date);
  if (short === null || date == null || short === date) return short;
  return `${short} ${date.slice(0, 4)}`;
}

/** A priority band as words (D-54). */
export const PRIORITY_LABEL: Record<GraphRiverPriority, string> = {
  high: "High",
  normal: "Normal",
  low: "Low",
};

// ── Edges ─────────────────────────────────────────────────────────────────────────────────────

export interface Point {
  x: number;
  y: number;
}

/** A smooth cubic from `from` to `to` (stage units), bending horizontally like a stream. */
export function edgePath(from: Point, to: Point): string {
  const dx = (to.x - from.x) * 0.5;
  return `M ${from.x} ${from.y} C ${from.x + dx} ${from.y}, ${to.x - dx} ${to.y}, ${to.x} ${to.y}`;
}

/**
 * {@link edgePath} between what stands one over the other: it leaves and arrives upright, so its
 * arrow points up or down as the line goes, not aside.
 */
export function uprightPath(from: Point, to: Point): string {
  const dy = (to.y - from.y) * 0.5;
  return `M ${from.x} ${from.y} C ${from.x} ${from.y + dy}, ${to.x} ${to.y - dy}, ${to.x} ${to.y}`;
}

/** The point at the middle of {@link edgePath} and {@link uprightPath} (t = 0.5 of the cubic). */
export function edgeMiddle(from: Point, to: Point): Point {
  return { x: (from.x + to.x) / 2, y: (from.y + to.y) / 2 };
}

/**
 * The anchors of an edge between two stones of width `w1`, `w2` (stage units): the near edges of
 * the two labels, so a curve leaves the right of the left stone and ends on the left of the right.
 */
export function edgeAnchors(
  from: Point,
  fromWidth: number,
  to: Point,
  toWidth: number,
): [Point, Point] {
  const rightward = to.x >= from.x;
  const sign = rightward ? 1 : -1;
  return [
    { x: from.x + (sign * fromWidth) / 2, y: from.y },
    { x: to.x - (sign * toWidth) / 2, y: to.y },
  ];
}

// ── Keyboard ──────────────────────────────────────────────────────────────────────────────────

export type KeyAction =
  | { type: "parent" }
  | { type: "first-child" }
  | { type: "move"; delta: 1 | -1 }
  | { type: "open" }
  | { type: "deselect" }
  | { type: "inspector" }
  | { type: "new-window" }
  | { type: "light" }
  | { type: "motion" };

/** Whether a key event's target is a field the person types in: the map ignores it there. */
export function isTyping(target: EventTarget | null): boolean {
  if (typeof HTMLElement === "undefined" || !(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

/**
 * E02-REQ-20: ← parent, → first child, ↑/↓ within a bank or a stone's rows, Enter open, Esc
 * deselect (the view closes the inspector first), I the inspector, L the
 * light and M motion (E02-REQ-36, E02-REQ-43); E02-REQ-32: `Ctrl Enter` (`⌘ Enter`) opens a new
 * window. Every other modified key is the shell's, never the map's — except {@link isSearchChord}.
 */
export function keyAction(
  key: string,
  modifiers: { ctrl: boolean; meta: boolean; alt: boolean },
): KeyAction | null {
  if (key === "Enter" && (modifiers.ctrl || modifiers.meta) && !modifiers.alt) {
    return { type: "new-window" };
  }
  if (modifiers.ctrl || modifiers.meta || modifiers.alt) return null;
  switch (key) {
    case "ArrowLeft":
      return { type: "parent" };
    case "ArrowRight":
      return { type: "first-child" };
    case "ArrowUp":
      return { type: "move", delta: -1 };
    case "ArrowDown":
      return { type: "move", delta: 1 };
    case "Enter":
      return { type: "open" };
    case "Escape":
      return { type: "deselect" };
    case "i":
    case "I":
      return { type: "inspector" };
    case "l":
    case "L":
      return { type: "light" };
    case "m":
    case "M":
      return { type: "motion" };
    default:
      return null;
  }
}

/**
 * keeper's app chord + K (`@/lib/chord`: ⌘K or Ctrl K on a Mac build, Alt K on a Linux chord
 * build) while the River view holds focus: its own search field (Flow C), not the shell's palette.
 * The second modifier and Shift are never it.
 */
export function isSearchChord(
  event: ModifierKeys & { key: string; shiftKey: boolean; isComposing?: boolean },
): boolean {
  // A key mid-composition (IME, dead key) is the text's, never a chord.
  if (event.isComposing === true) return false;
  const { mod, option } = readChord(event);
  return mod && !option && !event.shiftKey && event.key.toLowerCase() === "k";
}

/** The search chord as the legend and the field write it: "Alt K" on a Linux chord build. */
export function searchChordLabel(linux: boolean): string {
  return linux ? "Alt K" : "Ctrl K";
}

/** {@link searchChordLabel} for this build, updated when the platform answers. */
export function useSearchChordLabel(): string {
  return searchChordLabel(usePlatformStore((state) => state.desktop?.chord === "linux"));
}
