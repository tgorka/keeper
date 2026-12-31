/**
 * The edge layer (E02-REQ-15; layer 6 of EXPERIENCE.md › Art and layering): each `contains` and
 * `okf:links_to` edge of the frame between two drawn stones, as a smooth cubic in an SVG over the
 * stage, with its name on a pill at the middle — solid cream "Contains", dashed amber "Links to" —
 * and an arrowhead at the target only. A search's answer is joined to where it was found by "Found
 * in", drawn as "Contains" is. An edge to a node with no drawn stone is skipped. The layer
 * is decorative for assistive technology: the stones and rows carry the structure. Where a name can
 * be asked about ({@link RiverEdgesProps.onName}) it is a button that says the whole relation, and
 * the lines stay decorative.
 *
 * A "Links to" edge ends on its target row's near edge (E02-REQ-26, riverlight 05): the left edge
 * for a source left of the row's centre, the right edge otherwise (`data-end`), and leaves its
 * source row's edge facing it. Rows are measured from the DOM; without a measure (no layout yet,
 * or jsdom) an end falls back to its stone's box.
 */
import "./places/relation.css";
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { GraphRiverEdgeVm } from "@/lib/core/gen/operations";
import { edgeAnchors, edgePath, type Point, type Rect, STAGE } from "./layout";

export const LINKS_TO = "okf:links_to";
/** From the search stone to a collection that holds hits: drawn on the map, in no drive. */
export const FOUND_IN = "found-in";

/** The edge from a collection to a stone it contains. */
export const containsEdge = (from: string, to: string): GraphRiverEdgeVm => ({
  id: `contains:${from}:${to}`,
  relation: "contains",
  from,
  to,
  from_stone: from,
  to_stone: to,
});

const NAMES: Readonly<Record<string, string>> = {
  contains: "Contains",
  [LINKS_TO]: "Links to",
  [FOUND_IN]: "Found in",
};

/** Where a drawn stone is, in percent of the stage, and how wide its label is. */
export interface StoneBox {
  x: number;
  y: number;
  width: number;
  /** The expanded outcrop and its banks are stacked on a phone. */
  height?: number;
  stacked?: boolean;
}

/** A row as measured on the stage, in stage units: its left and right edges and its middle. */
export interface RowBox {
  left: number;
  right: number;
  y: number;
}

export interface DrawnEdge {
  id: string;
  name: string;
  /** What it joins, stones or rows; absent for an edge that joins no two nodes of the map. */
  from?: string;
  to?: string;
  links: boolean;
  /** Drawn on the stones, not under them: it ends in front of one. */
  over?: boolean;
  /** On the wide map, show this relation when asked for by pointer or keyboard. */
  parent?: boolean;
  path: string;
  middle: Point;
  /** A "Links to" edge: which edge of its target it ends on. */
  end?: "left" | "right";
}

/** A relation's name inside a sentence: "links to". */
export const verbOf = (name: string): string => `${name.charAt(0).toLowerCase()}${name.slice(1)}`;

/** A relation said whole: "Harbor plan links to Harbor project brief". */
export const relationSentence = (from: string, name: string, to: string): string =>
  `${from} ${verbOf(name)} ${to}`.replace(/\s+/g, " ").trim();

/** What an edge's name may not lie over, and how large one is; in stage units. */
export interface NameRoom {
  /** Where controls are: the face of the opened stone. */
  taken: Rect;
  writing?: boolean;
  width(name: string): number;
  height: number;
}

/** Where along an edge its name is tried, nearest its middle first. */
const NAME_STEPS = [0.5, 0.42, 0.58, 0.34, 0.66, 0.26, 0.74, 0.18, 0.82, 0.1, 0.9];

/** The point at `t` of {@link edgePath}, 0 at `from` and 1 at `to`. */
export function edgePoint(from: Point, to: Point, t: number): Point {
  const back = 1 - t;
  const middle = (from.x + to.x) / 2;
  return {
    x: back ** 3 * from.x + 3 * back * t * middle + t ** 3 * to.x,
    y: from.y + (to.y - from.y) * (3 * t ** 2 - 2 * t ** 3),
  };
}

/**
 * Where an edge's name stands: its middle, or the nearest point where it lies over no control. A
 * name is a button, and over the stone's face it would take the presses meant for what is under it.
 */
export function namePoint(
  from: Point,
  to: Point,
  name: string,
  room?: NameRoom,
  nearSource = false,
): Point {
  const middle = edgePoint(from, to, 0.5);
  if (room === undefined) return middle;
  const { taken } = room;
  const [w, h] = [room.width(name) / 2, room.height / 2];
  const free = ({ x, y }: Point) =>
    x + w <= taken.left ||
    x - w >= taken.left + taken.width ||
    y + h <= taken.top ||
    y - h >= taken.top + taken.height;
  if (nearSource) {
    const at = edgePoint(from, to, 0.2);
    if (free(at)) return at;
  }
  for (const t of NAME_STEPS) {
    const at = edgePoint(from, to, t);
    if (free(at)) return at;
  }
  return middle;
}

/** The edges `boxes` can draw, in stage units; `rows` are the rows measured on the stage. */
export function drawnEdges(
  edges: readonly GraphRiverEdgeVm[],
  boxes: ReadonlyMap<string, StoneBox>,
  rows: ReadonlyMap<string, RowBox> = new Map(),
  room?: NameRoom,
): DrawnEdge[] {
  const toStage = (box: StoneBox): Point => ({
    x: (box.x / 100) * STAGE.width,
    y: (box.y / 100) * STAGE.height,
  });
  const out: DrawnEdge[] = [];
  for (const edge of edges) {
    const name = NAMES[edge.relation];
    if (name === undefined) continue;
    const from = boxes.get(edge.from_stone);
    const to = boxes.get(edge.to_stone);
    if (from === undefined || to === undefined || edge.from_stone === edge.to_stone) continue;
    const width = (box: StoneBox) => (box.width / 100) * STAGE.width;
    let [start, end] = edgeAnchors(toStage(from), width(from), toStage(to), width(to));
    const links = edge.relation === LINKS_TO;
    if (!links && from.stacked && to.stacked && from.height && to.height) {
      const direction = from.y < to.y ? 1 : -1;
      start = toStage({ ...from, y: from.y + direction * from.height * 0.4 });
      end = toStage({ ...to, y: to.y - direction * to.height * 0.4 });
    }
    let side: DrawnEdge["end"];
    const over = !!room?.writing && links && rows.has(edge.to);
    if (links) {
      const target = rows.get(edge.to);
      const source = rows.get(edge.from);
      const fromX = source === undefined ? toStage(from).x : (source.left + source.right) / 2;
      const centre = target === undefined ? toStage(to).x : (target.left + target.right) / 2;
      side = fromX < centre ? "left" : "right";
      if (target !== undefined) {
        end = { x: side === "left" ? target.left : target.right, y: target.y };
        // Fan the arrowheads out in bank order along the row's edge. The 26px
        // height of a name fits inside even the shortest list row.
        if (over && room) {
          const sources = edges
            .filter((e) => e.relation === LINKS_TO && e.to === edge.to && boxes.has(e.from_stone))
            .sort((a, b) => (boxes.get(a.from_stone)?.y ?? 0) - (boxes.get(b.from_stone)?.y ?? 0));
          if (sources.length > 1)
            end.y += (sources.indexOf(edge) / (sources.length - 1) - 0.5) * room.height * 0.85;
        }
      }
      if (source !== undefined) {
        start = { x: side === "left" ? source.right : source.left, y: source.y };
      }
    }
    out.push({
      id: edge.id,
      name,
      from: edge.from,
      to: edge.to,
      links,
      path: edgePath(start, end),
      over,
      parent: room?.writing && edge.relation === "contains",
      middle: namePoint(start, end, name, room, over),
      end: side,
    });
  }
  return out;
}

const NO_ROWS: ReadonlyMap<string, RowBox> = new Map();

function sameRows(a: ReadonlyMap<string, RowBox>, b: ReadonlyMap<string, RowBox>): boolean {
  if (a.size !== b.size) return false;
  for (const [id, box] of a) {
    const other = b.get(id);
    if (
      other === undefined ||
      Math.abs(other.left - box.left) > 0.5 ||
      Math.abs(other.right - box.right) > 0.5 ||
      Math.abs(other.y - box.y) > 0.5
    ) {
      return false;
    }
  }
  return true;
}

/**
 * Measured `[data-row]` boxes under `stage` in stage units after each `frame` commits, when the
 * stage resizes, and when `measure` is called (a stone's travel ends). When `wanted` is supplied,
 * only rows whose id is in `wanted` are measured — and an empty set skips all DOM layout queries so
 * scrolling an unlinked list triggers zero forced layouts or map re-renders. Empty without a layout.
 */
export function useRowBoxes(
  stage: RefObject<HTMLElement | null>,
  frame: unknown,
  wanted?: ReadonlySet<string>,
): [ReadonlyMap<string, RowBox>, () => void] {
  const [rows, setRows] = useState<ReadonlyMap<string, RowBox>>(NO_ROWS);
  const wantedRef = useRef(wanted);
  wantedRef.current = wanted;
  const measure = useCallback(() => {
    const filter = wantedRef.current;
    if (filter !== undefined && filter.size === 0) {
      setRows((previous) => (previous.size === 0 ? previous : NO_ROWS));
      return;
    }
    const el = stage.current;
    if (el === null) return;
    const box = el.getBoundingClientRect();
    const next = new Map<string, RowBox>();
    if (box.width > 0 && box.height > 0) {
      const sx = STAGE.width / box.width;
      const sy = STAGE.height / box.height;
      const scrollerRects = new Map<Element, DOMRect>();
      for (const row of el.querySelectorAll<HTMLElement>("[data-row]")) {
        const id = row.dataset.row;
        if (id === undefined || (filter !== undefined && !filter.has(id))) continue;
        // The writing stone's arrow ends outside the whole row, including Open.
        const r = (row.closest("[data-writing] .journey-face-row") ?? row).getBoundingClientRect();
        // A row is never as wide as the stage: a box that is has no layout behind it.
        if (r.width === 0 || r.width >= box.width) continue;
        const scroller = row.closest(".journey-face-scroller");
        let view: DOMRect | undefined;
        if (scroller !== null) {
          view = scrollerRects.get(scroller);
          if (view === undefined) {
            view = scroller.getBoundingClientRect();
            scrollerRects.set(scroller, view);
          }
        }
        if (view && view.height > 0 && (r.bottom <= view.top || r.top >= view.bottom)) continue;
        next.set(id, {
          left: (r.left - box.left) * sx,
          right: (r.right - box.left) * sx,
          y: (r.top + r.height / 2 - box.top) * sy,
        });
      }
    }
    setRows((previous) => (sameRows(previous, next) ? previous : next));
  }, [stage]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new frame or wanted set changes which rows need measuring.
  useLayoutEffect(() => measure(), [measure, frame, wanted]);
  useEffect(() => {
    const el = stage.current;
    if (el === null || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => measure());
    observer.observe(el);
    return () => observer.disconnect();
  }, [measure, stage]);
  return [rows, measure];
}

/** Where an edge's name stands on the stage. */
const nameAt = ({ middle }: DrawnEdge) => ({
  left: `${(middle.x / STAGE.width) * 100}%`,
  top: `${(middle.y / STAGE.height) * 100}%`,
});

export interface RiverEdgesProps {
  edges: readonly DrawnEdge[];
  /**
   * An edge's name was pressed. With it the names are buttons, drawn over the stones and the lines
   * under them wherever this stands among the stage's children: put it after the stones, and Tab
   * reaches the names after them.
   */
  onName?(edge: DrawnEdge, button: HTMLElement): void;
  /** The title of a stone or a row, for what a name says aloud. */
  titleOf?(id: string): string | undefined;
}

/** The curves, each with its arrow. */
function Lines({ edges, over = false }: { edges: readonly DrawnEdge[]; over?: boolean }) {
  const suffix = over ? "-over" : "";
  return (
    <svg
      aria-hidden="true"
      className="journey-edges"
      viewBox={`0 0 ${STAGE.width} ${STAGE.height}`}
      preserveAspectRatio="none"
    >
      <defs>
        <marker
          id={`journey-arrow-contains${suffix}`}
          viewBox="0 0 10 10"
          refX="9"
          refY="5"
          markerWidth="7"
          markerHeight="7"
          orient="auto-start-reverse"
        >
          <path d="M0 0 L10 5 L0 10 Z" className="journey-arrow-contains" />
        </marker>
        <marker
          id={`journey-arrow-links${suffix}`}
          viewBox="0 0 10 10"
          refX="9"
          refY="5"
          markerWidth={over ? 5 : 7}
          markerHeight={over ? 5 : 7}
          orient="auto-start-reverse"
        >
          <path d="M0 0 L10 5 L0 10 Z" className="journey-arrow-links" />
        </marker>
      </defs>
      {edges.map((edge) => (
        <path
          key={edge.id}
          d={edge.path}
          data-edge={edge.id}
          data-parent-edge={edge.parent ? "" : undefined}
          data-end={edge.end}
          className={edge.links ? "journey-edge-links" : "journey-edge-contains"}
          markerEnd={`url(#${edge.links ? "journey-arrow-links" : "journey-arrow-contains"}${suffix})`}
        />
      ))}
    </svg>
  );
}

export function RiverEdges({ edges, onName, titleOf }: RiverEdgesProps) {
  const spoken = ({ from, name, to }: DrawnEdge): string | undefined => {
    const source = from === undefined ? undefined : titleOf?.(from);
    const target = to === undefined ? undefined : titleOf?.(to);
    return source === undefined || target === undefined
      ? undefined
      : relationSentence(source, name, target);
  };
  return (
    <>
      <div
        className="journey-edge-layer"
        data-under={onName === undefined ? undefined : ""}
        aria-hidden
      >
        <Lines edges={edges.filter((edge) => !edge.over)} />
        {onName === undefined &&
          edges.map((edge) => (
            <span
              key={edge.id}
              className="journey-pill"
              data-links={edge.links ? "" : undefined}
              style={nameAt(edge)}
            >
              {edge.name}
            </span>
          ))}
      </div>
      {edges.some((edge) => edge.over) && (
        <div className="journey-edge-layer" data-over="" aria-hidden>
          <Lines over edges={edges.filter((edge) => edge.over)} />
        </div>
      )}
      {onName !== undefined && edges.length > 0 && (
        // biome-ignore lint/a11y/useSemanticElements: names on a map, not a form's fieldset.
        <div
          role="group"
          aria-label="Relationships"
          className="journey-edge-layer journey-edge-names"
        >
          {edges.map((edge) => (
            <button
              key={edge.id}
              type="button"
              className="journey-edge-name"
              data-edge-name={edge.id}
              data-parent-edge={edge.parent ? "" : undefined}
              aria-haspopup="dialog"
              aria-label={spoken(edge)}
              style={nameAt(edge)}
              onClick={(event) => onName(edge, event.currentTarget)}
            >
              <span className="journey-pill" data-links={edge.links ? "" : undefined}>
                {edge.name}
              </span>
            </button>
          ))}
        </div>
      )}
    </>
  );
}
