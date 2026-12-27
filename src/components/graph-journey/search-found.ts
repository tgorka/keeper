/**
 * What the map knows of an answer without the stone it stands on (`search-stone.tsx`), which comes with
 * the first search: where that stone is placed, what it is called, and where most of it was found.
 */
import type { GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import type { SearchHit } from "./atlas";
import type { SearchAnswer } from "./use-search";

/** The search stone among the map's: no drive's node has this id. */
export const SEARCH_STONE = "journey-search";

/** The search stone as the map places and joins a stone. */
export const SEARCH_STONE_VM: GraphRiverStoneVm = {
  node: {
    id: SEARCH_STONE,
    kind: "Collection",
    title: "",
    link: "",
    priority: "normal",
    importance: null,
    date: null,
  },
  role: "current",
  bank: null,
  view: { mode: "records", rows: 0, sort: "updated", stored: false },
  collections: 0,
  entries: 0,
  rows: [],
  hidden_nodes: 0,
  below_priority: 0,
  hidden_edges: 0,
  unfolded: false,
};

/** A collection that holds hits, and how many of those read so far. */
export interface FoundIn {
  node: GraphRiverNodeVm;
  count: number;
}

/**
 * Where most of `hits` are, for the bank: the collections that hold them, fullest first. Nothing
 * when they are all in one, or in none. The stone the person is on stands on the other bank already
 * (`here`), and the root holds everything: neither is offered.
 */
export function foundIn(
  hits: readonly SearchHit[],
  here: string,
  isRoot: (id: string) => boolean,
): FoundIn[] {
  const held = new Map<string, FoundIn>();
  for (const { placed } of hits) {
    const node = placed?.collection;
    if (node == null) continue;
    const one = held.get(node.id) ?? { node, count: 0 };
    one.count += 1;
    held.set(node.id, one);
  }
  if (held.size < 2) return [];
  return [...held.values()]
    .filter(({ node }) => node.id !== here && !isRoot(node.id))
    .sort((a, b) => b.count - a.count);
}

export const hitTitle = (hit: SearchHit) => hit.title.map((part) => part.text).join("");

/** The words that name an answer: quoted, or what a query asks. */
export function answerTitle({ question }: SearchAnswer): string {
  if (question.how !== "cypher") return `“${question.text}”`;
  return question.sentence ?? question.text.split("\n", 1)[0];
}
