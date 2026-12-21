/**
 * The river map's layout, pure (journey E02 S2; RJ/AD-2, RJ/AD-10): which landscape a depth
 * shows, how many child stones a Journey page holds, which slot of `slots.json` each stone of a
 * `graph.river` frame sits in (Journey and Chart), the Chart's zoom stops, the pager's copy and the
 * keyboard map. Nothing here reads the replica or the DOM; the view hands it frames and keys.
 */

import { type ModifierKeys, readChord } from "@/lib/chord";
import type {
  GraphRiverBankVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverStoneVm,
  GraphStoneMode,
} from "@/lib/core/gen/operations";
import { usePlatformStore } from "@/lib/stores/platform";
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

/** The level inset's place name: the root is the drive root, then the landscape's. */
export function levelTitle(depth: number): string {
  return depth <= 1 ? "Drive root" : LANDSCAPES[landscapeFor(depth)].title;
}

// ── The stones' plane ─────────────────────────────────────────────────────────────────────

/** How the stones' plane sits in the map: covering it (no panel open), or inside it. */
export type PlaneFit = "cover" | "contain";

export interface Rect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** The panels beside the map, as `river.css` sizes them, in CSS pixels. */
export const PANELS = { left: 330, right: 400, rail: 40 } as const;
/** The narrowest map both panels may leave: below it, only the panel opened last stays open. */
export const MIN_MAP_WIDTH = 640;

/** Each panel's width in a `viewport` this wide: `min(330px, 34vw)` and `min(400px, 38vw)`. */
export function panelWidths(viewport: number): { left: number; right: number } {
  return {
    left: Math.min(PANELS.left, viewport * 0.34),
    right: Math.min(PANELS.right, viewport * 0.38),
  };
}

/**
 * Whether both panels may stay open in a view body `body` pixels wide (in a `viewport` this wide):
 * the map between them keeps {@link MIN_MAP_WIDTH}. An unmeasured body (0) folds nothing.
 */
export function bothPanelsFit(body: number, viewport: number): boolean {
  if (body <= 0) return true;
  const { left, right } = panelWidths(viewport);
  return body - left - right >= MIN_MAP_WIDTH;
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

/** Actual bounds on the visible Journey map in CSS pixels. The landscape can still crop
 * behind this plane, but neither a cropped bank nor the waterline inspector can hide a control. */
export function journeyBounds(
  placed: readonly PlacedStone[],
  width: number,
  height: number,
  expanded: boolean,
  bottomReserve = 0,
): Map<string, Rect> {
  const phone = width <= 630;
  const tight = width <= 1020;
  const usableHeight = phone ? height : Math.max(280, height - bottomReserve);
  const children = placed.filter((p) => p.place === "right");
  const sources = placed.filter((p) => p.place === "source");
  const mixed = children.length > 0;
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
  const current = placed.find((p) => p.place === "river");
  if (!current) return boxes;
  if (phone) {
    const room = height - (sources.length ? 348 : 277);
    const h = expanded ? Math.min(455, room) : Math.min(220, room);
    put(
      current,
      width / 2,
      height - 58 - room / 2 + (expanded ? (room - h) / 2 : 0),
      Math.min(width * (expanded ? 0.99 : 0.63), expanded ? 475 : 290),
      h,
    );
    return boxes;
  }
  const { slot } = current;
  if (!expanded) {
    const w = Math.min((width * slot.scale) / 100, usableHeight * 0.65);
    put(current, (width * slot.x) / 100, (usableHeight * slot.y) / 100, w, w * 0.8);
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

// ── Chart ─────────────────────────────────────────────────────────────────────────────────────

export interface GridSlot {
  x: number;
  y: number;
  side: "left" | "right";
  ring: "inner" | "outer";
  row: number;
}

export type GridId = "grid9" | "grid16";

export const CHART = {
  center: SLOTS.chart.center,
  grids: { grid9: SLOTS.chart.grid9, grid16: SLOTS.chart.grid16 } as Record<GridId, GridSlot[]>,
  scale: SLOTS.chart.scale as Record<GridId, number>,
};

/** E02-REQ-17: 9 stones with a panel open, 16 with both folded. */
export function chartBudget(panelsOpen: boolean): 9 | 16 {
  return panelsOpen ? 9 : 16;
}

export function gridFor(budget: number): GridId {
  return budget > 9 ? "grid16" : "grid9";
}

/** Which grid slot each stone id holds; the current stone is the centre (`-1`). */
export type ChartSlots = ReadonlyMap<string, number>;

export const CENTRE = -1;

/**
 * Chart placement (E02-REQ-18): the current stone at the centre; a stone that held a slot in
 * `previous` keeps it; every other stone takes a free slot — the current stone's children the
 * inner columns, right then left, top to bottom; an unfolded stone's bank the outer column on its
 * owner's side, nearest its owner's row; the parent and sources any free slot. A stone with no
 * free slot is not drawn. Pass `previous` only while the focus is the same.
 */
export function chartPlacement(
  frame: GraphRiverOutput,
  grid: readonly GridSlot[],
  previous: ChartSlots = new Map(),
): Map<string, number> {
  const out = new Map<string, number>();
  const taken = new Set<number>();
  const drawn = new Set(frame.stones.map((stone) => stone.node.id));
  out.set(frame.focus, CENTRE);
  for (const [id, index] of previous) {
    if (id !== frame.focus && drawn.has(id) && index >= 0 && index < grid.length) {
      if (!taken.has(index)) {
        out.set(id, index);
        taken.add(index);
      }
    }
  }
  const free = (prefer: (slot: GridSlot, index: number) => number) => {
    let best = -1;
    let bestScore = Number.POSITIVE_INFINITY;
    grid.forEach((slot, index) => {
      if (taken.has(index)) return;
      const score = prefer(slot, index);
      if (score < bestScore) {
        best = index;
        bestScore = score;
      }
    });
    return best;
  };
  const place = (id: string, prefer: (slot: GridSlot, index: number) => number) => {
    if (out.has(id)) return;
    const index = free(prefer);
    if (index >= 0) {
      out.set(id, index);
      taken.add(index);
    }
  };
  const inner = (slot: GridSlot, index: number) => (slot.ring === "inner" ? 0 : 1000) + index;
  // The parent: the inner left column's middle when free.
  if (frame.parent != null && drawn.has(frame.parent)) {
    place(
      frame.parent,
      (slot, index) => (slot.side === "left" ? 0 : 500) + Math.abs(slot.row - 1.5) * 10 + index,
    );
  }
  for (const id of bankOf(frame, frame.focus)?.stones ?? []) {
    place(id, inner);
  }
  for (const bank of frame.banks) {
    if (bank.owner === frame.focus) continue;
    const ownerSlot = grid[out.get(bank.owner) ?? Number.NaN];
    for (const id of bank.stones) {
      place(id, (slot, index) => {
        if (ownerSlot === undefined) return inner(slot, index);
        const sameSide = slot.side === ownerSlot.side ? 0 : 1000;
        const outer = slot.ring === "outer" ? 0 : 500;
        return sameSide + outer + Math.abs(slot.row - ownerSlot.row) * 10 + index / 100;
      });
    }
  }
  for (const stone of frame.stones) {
    place(stone.node.id, inner);
  }
  return out;
}

/** The Chart's semantic zoom (E02-REQ-19): a display mode and rows per stone for each stop. */
export interface ZoomStop {
  id: "drive" | "groups" | "items" | "detail";
  label: string;
  mode: GraphStoneMode;
  rows: number;
}

export const ZOOM_STOPS: readonly ZoomStop[] = [
  { id: "drive", label: "Drive", mode: "title", rows: 1 },
  { id: "groups", label: "Groups", mode: "names", rows: 2 },
  { id: "items", label: "Items", mode: "names", rows: 3 },
  { id: "detail", label: "Detail", mode: "records", rows: 4 },
];

export type ZoomId = ZoomStop["id"];

export function zoomStop(id: ZoomId): ZoomStop {
  return ZOOM_STOPS.find((stop) => stop.id === id) ?? ZOOM_STOPS[1];
}

// ── Copy ──────────────────────────────────────────────────────────────────────────────────────

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

/** A stone's counts line: "11 collections · 47 files"; an empty one is "Nothing here yet". */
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
 * "1–4 of 11 collections" / "7 hidden by priority", or "All 5 collections" when one page holds
 * them all. The last page is the one that reaches the members at or above the shown priority.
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
    hidden: bank.hidden_nodes > 0 ? `${bank.hidden_nodes} hidden by priority` : null,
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

/** A priority band as words (RJ/AD-4). */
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

/** The point at the middle of {@link edgePath} (t = 0.5 of the cubic). */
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
  | { type: "unfold" }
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
 * deselect (the view closes an open panel first), U unfold (Chart only), I the inspector, L the
 * light and M motion (E02-REQ-36, E02-REQ-43); E02-REQ-32: `Ctrl Enter` (`⌘ Enter`) opens a new
 * window. Every other modified key is the shell's, never the map's — except {@link isSearchChord}.
 */
export function keyAction(
  key: string,
  modifiers: { ctrl: boolean; meta: boolean; alt: boolean },
  layout: "journey" | "chart",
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
    case "u":
    case "U":
      return layout === "chart" ? { type: "unfold" } : null;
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
