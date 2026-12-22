/**
 * What a cell of a query's answer is to a person (EXPERIENCE.md › A table): a thing on the map, some
 * of them and how many more, a path, a number that stands in line with the others of its column, or
 * words.
 *
 * A drive draws the first nodes of a cell — twenty, and fewer once a row has drawn very many — and
 * says all of them in its `value`: a node there is its id, a path its nodes' and relations' ids in
 * turn.
 */
import type { GraphCypherRelationVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import type { SearchHit } from "./atlas";
import type { AnswerCell, AnswerPart } from "./use-search";

/** Things of a list that are shown before the person asks for the others. */
export const FEW = 3;
/** Digits after the point that are shown: the rest is in the cell's title, and in what is copied. */
const MOST_DECIMALS = 4;

/** A node in a cell. */
export interface Thing {
  title: string;
  node: GraphRiverNodeVm;
  /** What it is as a result; `null` for a tag. */
  hit: SearchHit | null;
}

/** One relation of a path, as it is gone along. */
export interface Way {
  /** `links to`. */
  words: string;
  /** Whether the path goes as the relation does. */
  forward: boolean;
}

export type Shown =
  | { is: "nothing" }
  | { is: "number"; value: number; text: string }
  | { is: "words"; text: string }
  | { is: "thing"; thing: Thing }
  /** `more` are those the drive only counted. */
  | { is: "things"; things: readonly Thing[]; more: number }
  | { is: "path"; steps: readonly { thing: Thing; way: Way | null }[]; more: number };

/** A relation's type in words: `okf:links_to` is `links to`. */
export function relationWords({ relation }: GraphCypherRelationVm): string {
  return relation
    .replace(/^[^:]*:(?=[\s\S])/, "")
    .replace(/_/g, " ")
    .toLowerCase();
}

function thingsOf({ nodes, hits }: AnswerCell): Thing[] {
  return nodes.map(({ node }, at) => ({ title: node.title, node, hit: hits[at] ?? null }));
}

/** The end of a cell's words when not all of its nodes were drawn. */
const CUT = /… \(\d+ \w+\)$/;

/** Whether `ids` are those of a cell's nodes: all of them, or the first where the drive says so. */
function areNodes(ids: readonly unknown[], { nodes, text }: AnswerCell): boolean {
  return (
    nodes.length > 0 &&
    (nodes.length === ids.length || (nodes.length < ids.length && CUT.test(text))) &&
    nodes.every(({ node }, at) => node.id === ids[at])
  );
}

export function shownOf(cell: AnswerCell): Shown {
  const { kind, text, value, relations } = cell;
  if (kind === "null") return { is: "nothing" };
  if (kind === "number" && typeof value === "number") return { is: "number", value, text };
  const things = thingsOf(cell);
  if (kind === "node" && things.length === 1) return { is: "thing", thing: things[0] };
  const ids: readonly unknown[] = Array.isArray(value) ? value : [];
  if (kind === "list" && ids.length === 0) return { is: "nothing" };
  if (kind === "list" && areNodes(ids, cell)) {
    return { is: "things", things, more: ids.length - things.length };
  }
  const along = ids.filter((_, at) => at % 2 === 0);
  if (kind === "path" && areNodes(along, cell)) {
    return {
      is: "path",
      more: along.length - things.length,
      steps: things.map((thing, at) => {
        const relation = at === 0 ? undefined : relations[at - 1];
        const way = relation && {
          words: relationWords(relation),
          forward: relation.to === thing.node.id,
        };
        return { thing, way: way ?? null };
      }),
    };
  }
  return { is: "words", text };
}

/** The things of a cell that are drawn as things, in order: a map's nodes are only in its words. */
export function thingsIn(shown: Shown): readonly Thing[] {
  switch (shown.is) {
    case "thing":
      return [shown.thing];
    case "things":
      return shown.things;
    case "path":
      return shown.steps.map(({ thing }) => thing);
    default:
      return [];
  }
}

export interface ColumnShape {
  name: string;
  /** It holds numbers and nothing else: they stand at the right, in line. */
  numbers: boolean;
  /** Digits after the point, in every one of them. */
  decimals: number;
  /** How many letters its longest words are, of the {@link LETTERS} that are given room. */
  letters: number;
  /** Whether a cell of it holds several things, a list or a path: it has two shares of the room. */
  several: boolean;
}

/** Room a column of words never has less than, when it has as many. */
const LETTERS = 18;

const decimals = (value: number): number => {
  const [, after = ""] = /^-?\d+\.(\d+)$/.exec(String(value)) ?? [];
  return Math.min(after.length, MOST_DECIMALS);
};

/** The columns of an answer. A query names them, so every drive's are the same. */
export function columnsOf(parts: readonly AnswerPart[]): ColumnShape[] {
  return (parts[0]?.columns ?? []).map((name, at) => {
    const cells = parts.flatMap(({ rows }) => rows.flatMap((row) => row[at] ?? []));
    const numbers = cells.flatMap(({ kind, value }) =>
      kind === "number" && typeof value === "number" ? value : [],
    );
    return {
      name,
      numbers:
        numbers.length > 0 && cells.every(({ kind }) => kind === "number" || kind === "null"),
      decimals: numbers.reduce((most, value) => Math.max(most, decimals(value)), 0),
      letters: cells.reduce(
        (most, { text, nodes }) =>
          nodes.length > 0 ? most : Math.max(most, Math.min(LETTERS, text.length)),
        0,
      ),
      several: cells.some(
        ({ kind, nodes }) => (kind === "list" || kind === "path") && nodes.length > 1,
      ),
    };
  });
}

/** `value` with the digits its column has. One too small or too large for that is as it is. */
export function numberText(value: number, text: string, places: number): string {
  const size = Math.abs(value);
  if (places === 0 || size >= 1e15 || (size > 0 && size < 10 ** -places)) return text;
  return value.toFixed(places);
}
