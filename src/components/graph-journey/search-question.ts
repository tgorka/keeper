/**
 * A question put to the search bar, as one value that can be kept, compared and asked again
 * (epic-journey-search, JS/AD-7): what the bar's state is, what Recent keeps, and what anything
 * outside the bar (a saved search, a step back) hands to `Search.ask` to stand the same answer up.
 *
 * Plain JSON. Drives are named by `driveKey`; an id is an atlas id, which outlives a session only
 * as far as the node does: a question whose `under` is gone is asked everywhere.
 *
 * What it names is what is asked, no more: a drive it names is asked though it is off the map, and
 * waited for while it is not on this device yet.
 */
import type { GraphRiverPriority, GraphSearchMode } from "@/lib/core/gen/operations";

export interface SearchQuestion {
  /** The words, or the Cypher, as written. */
  text: string;
  /** How it is asked: `graph.search`'s modes, or a query. */
  how: GraphSearchMode | "cypher";
  /** What a template or the builder calls the query; `null` for one written by hand. */
  sentence: string | null;
  /** The drives asked, by `driveKey`; `null` is every drive on the map. */
  drives: string[] | null;
  /**
   * Only under this collection, with its name for the chip. `drives` is where it is, one `driveKey`
   * for each `+`-joined part of its id: the bar fills it in when it knows, for a later session,
   * which could not tell a folder that is gone from one whose drive is not there yet.
   */
  under: { id: string; title: string; drives?: string[] } | null;
  kind: "Collection" | "Resource" | null;
  priorities: GraphRiverPriority[];
  tags: string[];
  /** Tags excluded from matches (and any tags below them). */
  excludedTags?: string[];
  /** `key=value` pairs. */
  properties: string[];
  /**
   * Text supplied as data by an agent (`window.show`, CV/AD-7): never interpreted as a bar command
   * (`/` or `::`) or auto-switched to Cypher until the person edits it.
   */
  literal?: boolean;
}

/** Everything, by the best match, with no words yet. */
export const NO_QUESTION: SearchQuestion = {
  text: "",
  how: "best",
  sentence: null,
  drives: null,
  under: null,
  kind: null,
  priorities: [],
  tags: [],
  excludedTags: [],
  properties: [],
};
