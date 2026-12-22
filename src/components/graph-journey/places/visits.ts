/**
 * Back and Forward (epic-journey-places, JP/AD-5), pure: where this window's map has been, as whole
 * visits. A visit is where the person stood *and* how they had it (the filter, the page, the row,
 * the scroll); live values are never part of it, so going back shows what is true now.
 */
import type { SearchQuestion } from "../search-question";
import type { SearchScope } from "../use-finder";
import type { RiverRequest } from "../use-river";

/** What stands in the river. */
export type Stand =
  /** The collection of `request.focus`. */
  | { at: "map" }
  /** A place's own stone. */
  | { at: "place"; id: string; onlyFresh: boolean }
  /** The search stone, with this question's answer. */
  | { at: "answer"; question: SearchQuestion; saved: string | null };

/** The current stone's own filter, as plain data. */
export interface KeptFilter {
  open: boolean;
  text: string;
  scope: SearchScope;
}

export interface Visit {
  stand: Stand;
  /** The map under it: the frame asked, with its page, priority and hidden drives. */
  request: RiverRequest;
  /** What it was called, for the control's tooltip. */
  title: string;
  filter: KeptFilter | null;
  /** The selected row, and the stone it was picked in. */
  row: { id: string; holder: string | null } | null;
  /** The current stone's list, in pixels, and the right bank's first stone. */
  scrollTop: number;
  bankOffset: number;
}

export interface Visits {
  back: Visit[];
  forward: Visit[];
}

/** How many visits one window keeps. */
export const MOST_VISITS = 100;
export const NO_VISITS: Visits = { back: [], forward: [] };
