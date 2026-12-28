/**
 * Back and Forward (epic-journey-places, JP/AD-5), pure: where this window's map has been, as whole
 * visits. A visit is where the person stood *and* how they had it (the filter, the page, the row,
 * the scroll); live values are never part of it, so going back shows what is true now.
 *
 * Only going somewhere is a visit (E06-REQ-07). Selecting a row, turning a page, filtering, pausing a
 * recording or a watch event calls nothing here, so none of them loses what is ahead.
 */
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { isSameLeaf } from "@/lib/leaf-key";
import type { KeptOpenLeaf } from "@/lib/stores/leaf-drafts";
import type { LinkPosition } from "../connections";
import type { KeptTops } from "../river-stone-face";
import type { SearchQuestion } from "../search-question";
import type { Filters, SearchScope } from "../use-finder";
import type { RiverRequest } from "../use-river";
import type { KeptPlace } from "./place-stone";

/** What stands in the river. */
export type Stand =
  /** The collection of `request.focus`. */
  | { at: "map" }
  /** A place's own stone, with the row chosen on it and where its list was. */
  | { at: "place"; id: string; onlyFresh: boolean; kept?: KeptPlace | null }
  /** The search stone, with this question's answer. */
  | { at: "answer"; question: SearchQuestion; saved: string | null }
  /** A view of keeper's standing in a room over the river (D-123): view id and id-only inner place. */
  | { at: "room"; view: string; place?: unknown };

/** The current stone's own filter, as plain data. */
export interface KeptFilter {
  open: boolean;
  text: string;
  scope: SearchScope;
  filters: Filters;
}

/** The row a person had selected, as the map keeps it. */
export interface KeptRow {
  connections?: LinkPosition;
  id: string;
  /** The stone it was picked in. */
  holder: string | null;
  node?: GraphRiverNodeVm | null;
  path?: readonly GraphRiverNodeVm[];
}

/** A file open on the stone, and the question of the answer it stands over. */
export interface KeptFile extends KeptOpenLeaf {
  over: SearchQuestion | null;
  /** Its row in the list under it. */
  row: string | null;
}

export interface Visit {
  stand: Stand;
  /** The file that was open there: opening one is a step, and closing it the step back. */
  file?: KeptFile | null;
  /**
   * The map under it: the frame asked, with its page, priority and hidden drives. Its `focus` is the
   * frame's own once one is read (the first request says `null` for the root), so the root is one
   * stone however the person came to it.
   */
  request: RiverRequest;
  /** What it was called, for the control's tooltip. */
  title: string;
  filter: KeptFilter | null;
  row: KeptRow | null;
  /**
   * The stone or the row they left through, by its id: marked when they come back, and where focus
   * lands. `null` when they left by the breadcrumb, a flag or the bar.
   */
  through: string | null;
  /** Where the current stone's two lists were scrolled to, and the right bank's first stone. */
  tops: KeptTops;
  bankOffset: number;
}

/** Two stacks, the nearest visit last in both. */
export interface Visits {
  back: Visit[];
  forward: Visit[];
}

export type Way = "back" | "forward";

/** A step taken: the visits after it, and the one to restore (`null`: there is none that way). */
export interface Step {
  visits: Visits;
  to: Visit | null;
}

/** How many visits one window keeps. */
export const MOST_VISITS = 100;
export const NO_VISITS: Visits = { back: [], forward: [] };

/** What a question asks, without what it is called: two that ask the same have one answer. */
export function asks(question: SearchQuestion): string {
  const set = (values: readonly string[]) => [...values].sort();
  return JSON.stringify([
    question.text,
    question.how,
    question.drives === null ? null : set(question.drives),
    question.under?.id ?? null,
    question.kind,
    set(question.priorities),
    set(question.tags),
    set(question.properties),
    ...(question.excludedTags?.length ? [set(question.excludedTags)] : []),
  ]);
}

/** Whether both stood on one stone, however they had it. */
export function sameStone(a: Visit, b: Visit): boolean {
  if (a.stand.at === "room") return b.stand.at === "room" && a.stand.view === b.stand.view;
  if (a.stand.at === "place") return b.stand.at === "place" && a.stand.id === b.stand.id;
  if (a.stand.at === "answer")
    return b.stand.at === "answer" && asks(a.stand.question) === asks(b.stand.question);
  return b.stand.at === "map" && a.request.focus === b.request.focus;
}

/** Whether the same file is open at both, or none at either. */
export const sameFile = (a: Visit, b: Visit): boolean => isSameLeaf(a.file ?? null, b.file ?? null);

/** Which conversation stood on a drawn face: `null` for one without a name, `undefined` on any other stone. */
export const drawnAt = (visit: Visit) =>
  (visit.stand as { kept?: KeptPlace | null }).kept?.at?.threadId;

/**
 * Whether going from one to the other goes nowhere: the same stone with the same row. Another row is
 * somewhere else, since a flag or a link may lead to a second file of the folder one stands on. So is a
 * file that is open. For a room, only the view id decides.
 */
export function sameVisit(a: Visit, b: Visit): boolean {
  if (a.stand.at === "room" || b.stand.at === "room") return sameStone(a, b);
  return (
    sameStone(a, b) &&
    drawnAt(a) === drawnAt(b) &&
    sameFile(a, b) &&
    !!a.row?.connections === !!b.row?.connections &&
    (a.row?.id ?? null) === (b.row?.id ?? null)
  );
}

const nearest = (stack: readonly Visit[]): Visit | undefined => stack[stack.length - 1];

/** `visit` on top of `stack`: in place of itself when it is there already, the oldest falling off. */
function put(stack: readonly Visit[], visit: Visit): Visit[] {
  const top = nearest(stack);
  const under = top !== undefined && sameVisit(top, visit) ? stack.slice(0, -1) : stack;
  return [...under, visit].slice(-MOST_VISITS);
}

/** `stack` without the visits next in line that lead to where the person stands already. */
export function past(stack: readonly Visit[], here: Visit): Visit[] {
  let end = stack.length;
  while (end > 0 && sameVisit(stack[end - 1], here)) end -= 1;
  return stack.slice(0, end);
}

/** The person goes somewhere new from `from`: Back returns there, and what was ahead is forgotten. */
export function leave(visits: Visits, from: Visit): Visits {
  return { back: put(visits.back, from), forward: [] };
}

/** One step `way` from `from`, which is then the first visit the other way. */
export function step(visits: Visits, from: Visit, way: Way): Step {
  const ahead = past(visits[way], from);
  const to = ahead.pop() ?? null;
  if (to === null) return { visits: { ...visits, [way]: [] }, to };
  return way === "back"
    ? { visits: { back: ahead, forward: put(visits.forward, from) }, to }
    : { visits: { back: put(visits.back, from), forward: ahead }, to };
}

/**
 * Straight to the visit at `at` of the stack that way, as if by single steps: the ones between lie
 * the other way then. `null` where it runs out before that, and nothing between has moved.
 */
export function stepTo(visits: Visits, from: Visit, way: Way, at: number): Step {
  const near = step(visits, from, way);
  if (near.to === null || near.visits[way].length <= at) return near;
  const far = stepTo(near.visits, near.to, way, at);
  return far.to === null ? { visits, to: null } : far;
}

export const stepBack = (visits: Visits, from: Visit): Step => step(visits, from, "back");
export const stepForward = (visits: Visits, from: Visit): Step => step(visits, from, "forward");

/**
 * The visits without the `gone` ones. What stood on either side of a gone visit may then be one
 * place: it stays once, as it was last. With `here`, where the person stands now, a visit next in
 * line that leads nowhere else goes too, so the control never offers a step that does nothing.
 */
export function drop(
  visits: Visits,
  gone: (visit: Visit) => boolean,
  here: Visit | null = null,
): Visits {
  const left = (stack: readonly Visit[]) => {
    const kept = stack.filter((visit) => !gone(visit)).reduce<Visit[]>(put, []);
    return here === null ? kept : past(kept, here);
  };
  return { back: left(visits.back), forward: left(visits.forward) };
}
