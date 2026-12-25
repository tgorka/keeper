/**
 * `graph.cypher` and `graph.vocabulary` over the fixture drives (epic-journey-search).
 *
 * The fixture's nodes with more on them than the map needs — statuses, dates, tags, links, a
 * property whose short name two namespaces share — so the names completion offers are the names a
 * query finds something with: the vocabulary is counted from the same graph the answers come from.
 *
 * It runs what the panel writes, the twelve questions and every sentence of the builder, the
 * columns of one pattern a hand may write ({@link runByHand}) and `CALL db.*`, and finds the usual
 * mistakes by simple rules, in the engine's own words. It is not Cypher: that is `keeper-cypher`.
 * Cells are as the engine draws them: the first 20 nodes, and the id of every one in `value`.
 */

import { isKeyword, sameName, tokens, unquote } from "@/components/graph-journey/cypher/language";
import { sameKind } from "@/components/graph-journey/cypher/place";
import {
  type Condition,
  fromQuery,
  kindsOf,
  type Sentence,
} from "@/components/graph-journey/cypher/sentence";
import type { Blank } from "@/components/graph-journey/cypher/templates";
import { findTemplate } from "@/components/graph-journey/cypher/templates";
import { KEYS_OF_NODES } from "@/components/graph-journey/cypher/vocabulary";
import type {
  Cypher,
  GraphCypherCellVm,
  GraphCypherOutput,
  GraphCypherProblemVm,
  GraphPlacedNodeVm,
  GraphVocabularyFunctionVm,
  GraphVocabularyOutput,
  Vocabulary,
} from "@/lib/core/gen/operations";
import { findNodes, RIVER_IDS, riverRevision, TEAM_DOMAIN, viewNode } from "./river-fixture";

type Value = string | number | boolean | string[];

interface Thing {
  id: string;
  kind: string;
  /** Its node; a tag's stands nowhere on the map. */
  placed: GraphPlacedNodeVm;
  has: Record<string, Value>;
}

interface Edge {
  id: string;
  type: string;
  from: Thing;
  to: Thing;
}

interface Graph {
  things: Thing[];
  edges: Edge[];
}

const CONTAINS = "contains";
const LINKS = "links_to";
const HAS_TAG = "HAS_TAG";

const STATUSES = ["draft", "final", "final", "sent", "draft", "final"];
const TAGS = ["work", "harbor", "journal", "travel", "ideas", "work/plan", "photo", "reading"];
const AUTHORS = ["Ada", "Jan Kowalski", "Siobhán O'Brien"];

const graphs = new Map<string, { revision: string; graph: Graph; names: GraphVocabularyOutput }>();

/** Every node of a drive but its root, page by page. */
function everything(target: Vocabulary["target"]): GraphPlacedNodeVm[] {
  const found: GraphPlacedNodeVm[] = [];
  let after: string | null = null;
  do {
    const page = findNodes({ target, priorities: ["high", "normal", "low"], after });
    for (const { collection, path, hits } of page.groups) {
      for (const { node, incoming, file_extension } of hits) {
        found.push({
          node,
          incoming,
          file_extension: file_extension ?? null,
          collection: collection ?? null,
          path,
        });
      }
    }
    after = page.next ?? null;
  } while (after !== null);
  return found.sort((a, b) => a.node.id.localeCompare(b.node.id));
}

const tagged = (text: string): Thing => ({
  id: `tag:${text}`,
  kind: "Tag",
  placed: {
    node: {
      id: `tag:${text}`,
      kind: "Tag",
      title: text,
      link: "",
      priority: "normal",
      importance: null,
      date: null,
    },
    incoming: 0,
    file_extension: null,
    collection: null,
    path: [],
  },
  has: { text },
});

function build(target: Vocabulary["target"], linkedFiles: boolean): Graph {
  const placed = everything(target);
  const things = new Map<string, Thing>();
  const tags = new Map<string, Thing>();
  const edges: Edge[] = [];
  const files: Thing[] = [];
  const join = (type: string, from: Thing, to: Thing) => {
    edges.push({ id: `e${edges.length + 1}`, type, from, to });
  };
  for (const at of placed) {
    const { node } = at;
    const seen = viewNode({ target, node: node.id });
    const has: Thing["has"] = {
      name: node.title,
      title: node.title,
      path: [...at.path.slice(1).map(({ title }) => title), node.title].join("/"),
      priority: node.priority,
    };
    if (node.date) has.date = node.date;
    if (seen.description) has.description = seen.description;
    const thing = { id: node.id, kind: node.kind, placed: at, has };
    things.set(node.id, thing);
    if (node.kind !== "Resource") continue;
    const n = files.push(thing) - 1;
    has.extension = at.file_extension ?? "md";
    has.status = STATUSES[n % STATUSES.length];
    if (n % 9 === 0) has.started = `2026-${String(1 + (n % 12)).padStart(2, "0")}-03`;
    if (n % 4 === 0) has.author = AUTHORS[n % AUTHORS.length];
    if (n % 3 === 0) has.pages = 1 + (n % 40);
    if (n % 11 === 0) has.reviewed = n % 2 === 0;
    if (n % 13 === 0) has["`okf:source`"] = "scan";
    if (n % 17 === 0) has["`mail:source`"] = "inbox";
    // A property one drive alone uses.
    if (target.domain === TEAM_DOMAIN.domain && n % 2 === 0) has.sprint = `2026-${48 + (n % 5)}`;
    const own = new Set([
      ...seen.tags,
      ...(n % 3 === 1 ? [TAGS[n % TAGS.length], TAGS[(n * 5) % 8]] : []),
    ]);
    has.tags = [...own];
    for (const text of own) {
      const tag = tags.get(text) ?? tagged(text);
      tags.set(text, tag);
      join(HAS_TAG, thing, tag);
    }
  }
  const linked = new Set<string>();
  const link = (from: Thing | undefined, to: Thing) => {
    if (from === undefined || from === to || linked.has(`${from.id} ${to.id}`)) return;
    linked.add(`${from.id} ${to.id}`);
    join(LINKS, from, to);
  };
  for (const thing of things.values()) {
    const parent = thing.placed?.collection && things.get(thing.placed.collection.id);
    if (parent) join(CONTAINS, parent, thing);
    for (const { source } of viewNode({ target, node: thing.id }).incoming) {
      link(things.get(source.id), thing);
    }
  }
  files.forEach((file, n) => {
    if (n % 5 === 2) link(file, files[(n * 7) % files.length]);
    if (n % 10 === 4) link(file, files[(n * 3) % 12]);
  });
  const walk = things.get(RIVER_IDS.harborWalk);
  const winter = things.get(RIVER_IDS.winterLight);
  if (linkedFiles && walk && winter) {
    const add = (type: string, id: string) => {
      const other = things.get(id);
      if (other) join(type, walk, other);
    };
    add("okf:sources", "f-2026-2");
    add("okf:sources", "f-2026-3");
    add("keeper:variant_of", RIVER_IDS.dawnSurvey);
    add("okf:superseded_by", RIVER_IDS.winterLight);
    add("harbor:survey", RIVER_IDS.pierSchedule);
    for (let i = 2; i < 32; i++) link(things.get(`f-2026-${i}`), winter);
    for (let i = 0; i < 30; i++) link(things.get(`f-2023-${i}`), winter);
  }
  return { things: [...things.values(), ...tags.values()], edges };
}

// ── graph.vocabulary ────────────────────────────────────────────────────────────────────────

const LABELS: Record<string, string> = {
  Collection: "folder",
  Resource: "file",
  Tag: "tag",
  links_to: "links to",
  HAS_TAG: "has tag",
};

const fn = (kind: string, signature: string, summary: string): GraphVocabularyFunctionVm => ({
  name: signature.split("(")[0],
  signature,
  summary,
  class: kind,
});

const FUNCTIONS = [
  fn("aggregate", "count(value)", "How many"),
  fn("aggregate", "collect(value)", "All of them, as a list"),
  fn("aggregate", "sum(number)", "Their total"),
  fn("aggregate", "avg(number)", "Their average"),
  fn("aggregate", "min(value)", "The smallest"),
  fn("aggregate", "max(value)", "The largest"),
  fn("scalar", "toLower(text)", "Without capitals"),
  fn("scalar", "toUpper(text)", "In capitals"),
  fn("scalar", "trim(text)", "Without spaces around it"),
  fn("scalar", "size(value)", "How long a text or a list is"),
  fn("scalar", "labels(node)", "Its kinds"),
  fn("scalar", "type(relation)", "Which relation it is"),
  fn("scalar", "coalesce(value, …)", "The first that is set"),
  fn("scalar", "date()", "Today"),
  fn("scalar", "length(path)", "How many steps a path has"),
  fn("list", "nodes(path)", "The things on a path"),
  fn("list", "keys(node)", "The names of its properties"),
  fn("list", "split(text, by)", "A text cut into a list"),
  fn("procedure", "search.best(words, most) YIELD node, score", "By words and by meaning"),
  fn("procedure", "search.words(words, most) YIELD node, score", "By the words in the files"),
  fn("procedure", "search.meaning(words, most) YIELD node, score", "By what it means"),
  fn("procedure", "db.labels() YIELD label", "The kinds in use"),
  fn("procedure", "db.relationshipTypes() YIELD relationshipType", "The relations in use"),
];

const literal = (value: Value) =>
  typeof value === "string" ? `'${value.replace(/[\\']/g, "\\$&")}'` : String(value);

/** Each of `values` with how often, most often first. */
function counted<T>(values: readonly T[]): [T, number][] {
  const counts = new Map<T, number>();
  for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
  return [...counts].sort((a, b) => b[1] - a[1]);
}

function valueKind(values: readonly Value[]): string {
  const [first] = values;
  if (Array.isArray(first)) return "list";
  if (typeof first !== "string") return typeof first;
  return values.every((value) => /^\d{4}-\d\d-\d\d$/.test(String(value))) ? "date" : "text";
}

function count(graph: Graph, input: Vocabulary): GraphVocabularyOutput {
  const named = (names: readonly string[]) =>
    counted(names).map(([name, count]) => ({ name, label: LABELS[name] ?? name, count }));
  const joins = counted(graph.edges.map(({ type, from, to }) => `${type} ${from.kind} ${to.kind}`));
  const keys = counted(graph.things.flatMap(({ has }) => Object.keys(has)));
  return {
    ok: true,
    domain: input.target.domain,
    revision: riverRevision(),
    kinds: named(graph.things.map(({ kind }) => kind)),
    relations: named(graph.edges.map(({ type }) => type)),
    joins: joins.map(([join, count]) => {
      const [relation, from, to] = join.split(" ");
      return { relation, from, to, count };
    }),
    properties: keys.map(([key, count]) => {
      const having = graph.things.filter(({ has }) => key in has);
      const values = having.map(({ has }) => has[key]);
      const often = counted(values.filter((value) => !Array.isArray(value)));
      return {
        key,
        label: key.replace(/`|^.*:/g, "").replace(/_/g, " "),
        kinds: [...new Set(having.map(({ kind }) => kind))],
        relations: [],
        value: valueKind(values),
        count,
        samples: often.length > 60 ? [] : often.slice(0, 12).map(([value]) => literal(value)),
      };
    }),
    tags: counted(
      graph.edges.filter(({ type }) => type === HAS_TAG).map(({ to }) => String(to.has.text)),
    ).map(([text, count]) => ({ text, count })),
    functions: FUNCTIONS,
  };
}

function graphOf(input: Vocabulary, linkedFiles: boolean) {
  const key = `${input.target.domain}:${linkedFiles}`;
  const revision = riverRevision();
  const kept = graphs.get(key);
  if (kept?.revision === revision) return kept;
  const graph = build(input.target, linkedFiles);
  const made = { revision, graph, names: count(graph, input) };
  graphs.set(key, made);
  return made;
}

export function readVocabulary(input: Vocabulary, linkedFiles = false): GraphVocabularyOutput {
  return graphOf(input, linkedFiles).names;
}

// ── graph.cypher ────────────────────────────────────────────────────────────────────────────

const name = (thing: Thing) => String(thing.has.name ?? thing.has.text);

/** The most nodes the engine draws in one cell. */
const DRAWN = 20;

const cell = {
  node: (thing: Thing): GraphCypherCellVm => ({
    kind: "node",
    text: name(thing),
    value: thing.id,
    nodes: [thing.placed],
    relations: [],
  }),
  value: (value: Value | null): GraphCypherCellVm => ({
    kind:
      value === null
        ? "null"
        : Array.isArray(value)
          ? "list"
          : typeof value === "string"
            ? "text"
            : (typeof value as "number" | "boolean"),
    text: value === null ? "" : Array.isArray(value) ? value.join(", ") : String(value),
    value,
    nodes: [],
    relations: [],
  }),
  list: (things: Thing[]): GraphCypherCellVm => ({
    kind: "list",
    text:
      things.slice(0, DRAWN).map(name).join(", ") +
      (things.length > DRAWN ? `, … (${things.length} files)` : ""),
    value: things.map(({ id }) => id),
    nodes: things.slice(0, DRAWN).map(({ placed }) => placed),
    relations: [],
  }),
  /** A path: its things, and the edge each was reached by. */
  path: (steps: { thing: Thing; by: Edge | null }[]): GraphCypherCellVm => ({
    kind: "path",
    text: steps
      .map(({ thing, by }) => (by === null ? "" : by.to === thing ? " → " : " ← ") + name(thing))
      .join(""),
    value: steps.flatMap(({ thing, by }) => (by === null ? [thing.id] : [by.id, thing.id])),
    nodes: steps.slice(0, DRAWN).map(({ thing }) => thing.placed),
    relations: steps
      .slice(0, DRAWN + 1)
      .flatMap(({ by }) =>
        by === null ? [] : [{ id: by.id, relation: by.type, from: by.from.id, to: by.to.id }],
      ),
  }),
};

interface Table {
  columns: string[];
  rows: GraphCypherCellVm[][];
}

const byName = (a: Thing, b: Thing) => name(a).localeCompare(name(b));
const newest = (a: Thing, b: Thing) => String(b.has.date).localeCompare(String(a.has.date));
const list = (column: string, things: Thing[]): Table => ({
  columns: [column],
  rows: things.map((thing) => [cell.node(thing)]),
});

function holds({ has }: Thing, { key, is, value }: Condition): boolean {
  const found = Object.entries(has).find(([name]) => sameName(key, name))?.[1];
  if (is === "set") return found !== undefined;
  if (is === "unset") return found === undefined;
  if (is === "holds") return Array.isArray(found) && found.includes(value);
  if (is === "lacks") return Array.isArray(found) && !found.includes(value);
  if (found === undefined) return false;
  const text = String(found);
  switch (is) {
    case "has":
      return text.toLowerCase().includes(value.toLowerCase());
    case "starts":
      return text.toLowerCase().startsWith(value.toLowerCase());
    case "ends":
      return text.toLowerCase().endsWith(value.toLowerCase());
    case "not":
      return text !== value;
    case "more":
      return typeof found === "number" ? found > Number(value) : text > value;
    case "less":
      return typeof found === "number" ? found < Number(value) : text < value;
    default:
      return text === value;
  }
}

function runSentence(graph: Graph, sentence: Sentence): Table {
  const kinds = kindsOf(sentence);
  const fits = (thing: Thing, at: number) =>
    (kinds[at] === null || sameKind(kinds[at] ?? "", thing.kind)) &&
    sentence.where.every((condition) => condition.of !== at || holds(thing, condition));
  let paths = graph.things.filter((thing) => fits(thing, 0)).map((thing) => [thing]);
  sentence.steps.forEach(({ relation, way }, at) => {
    paths = paths.flatMap((path) =>
      graph.edges
        .filter(
          ({ type, from, to }) => type === relation && (way === "out" ? from : to) === path[at],
        )
        .map((edge) => (way === "out" ? edge.to : edge.from))
        .filter((thing) => fits(thing, at + 1))
        .map((thing) => [...path, thing]),
    );
  });
  const found = counted(paths.map(([thing]) => thing));
  if (sentence.show === "many")
    return { columns: ["how many"], rows: [[cell.value(found.length)]] };
  const dated = sentence.order === "newest" || sentence.order === "oldest";
  const things = found.map(([thing]) => thing).filter(({ has }) => !dated || has.date);
  const each = new Map(found);
  if (dated) things.sort(newest);
  else if (sentence.order === "name") things.sort(byName);
  if (sentence.order === "oldest" || sentence.order === "fewest") things.reverse();
  const most = things.slice(0, sentence.most ?? things.length);
  if (sentence.show === "each") {
    return {
      columns: ["thing", "how many"],
      rows: most.map((thing) => [cell.node(thing), cell.value(each.get(thing) ?? 0)]),
    };
  }
  if (sentence.show === "them") return list("thing", most);
  return {
    columns: ["thing", "folder"],
    rows: most.map((thing) => {
      const holder = graph.edges.find(({ type, to }) => type === CONTAINS && to === thing)?.from;
      return [cell.node(thing), holder ? cell.node(holder) : cell.value(null)];
    }),
  };
}

const ends = (graph: Graph, type: string, from: Thing) =>
  graph.edges.filter((edge) => edge.type === type && edge.from === from).map(({ to }) => to);

function under(graph: Graph, folder: string): Thing[] {
  const found = new Set(
    graph.things.filter((thing) => thing.kind === "Collection" && name(thing) === folder),
  );
  const start = [...found];
  for (const thing of found) for (const inner of ends(graph, CONTAINS, thing)) found.add(inner);
  return [...found].filter((thing) => !start.includes(thing));
}

/** The shortest way from something called `from` to something called `to`, and by which edges. */
function connection(graph: Graph, from: string, to: string) {
  const before = new Map<Thing, { thing: Thing; by: Edge } | null>(
    graph.things.filter((thing) => name(thing) === from).map((thing) => [thing, null]),
  );
  for (const thing of before.keys()) {
    if (name(thing) === to) {
      const path: { thing: Thing; by: Edge | null }[] = [];
      for (let at: Thing | null = thing; at !== null; ) {
        const step: { thing: Thing; by: Edge } | null = before.get(at) ?? null;
        path.unshift({ thing: at, by: step?.by ?? null });
        at = step?.thing ?? null;
      }
      return path;
    }
    for (const by of graph.edges) {
      const next = by.from === thing ? by.to : by.to === thing ? by.from : null;
      if (next !== null && !before.has(next)) before.set(next, { thing, by });
    }
  }
  return [];
}

/** The questions the builder cannot say, answered one by one. */
function runQuestion(graph: Graph, id: string, blanks: Blank[]): Table {
  const [first, second] = blanks.map(({ value }) => value);
  const tagged = graph.edges
    .filter(({ type, to }) => type === HAS_TAG && name(to) === first)
    .map(({ from }) => from)
    .sort(byName);
  switch (id) {
    case "everything-in":
      return list("thing", under(graph, first).sort(byName));
    case "changed": {
      const files = under(graph, first)
        .filter(({ has }) => has.date)
        .sort(newest)
        .slice(0, 25);
      return {
        columns: ["file", "changed"],
        rows: files.map((file) => [cell.node(file), cell.value(file.has.date)]),
      };
    }
    case "tagged":
      return {
        columns: ["thing", "links"],
        rows: tagged.map((thing) => [cell.node(thing), cell.list(ends(graph, LINKS, thing))]),
      };
    case "tags-together": {
      const others = tagged.flatMap((thing) => ends(graph, HAS_TAG, thing)).map(name);
      return {
        columns: ["tag", "together"],
        rows: counted(others.filter((tag) => tag !== first)).map(([tag, together]) => [
          cell.value(tag),
          cell.value(together),
        ]),
      };
    }
    case "no-links": {
      const linked = new Set(
        graph.edges.filter(({ type }) => type === LINKS).flatMap(({ from, to }) => [from, to]),
      );
      return list(
        "note",
        graph.things
          .filter((thing) => thing.has.extension === "md" && !linked.has(thing))
          .sort(byName),
      );
    }
    case "connected": {
      const path = connection(graph, first, second);
      return { columns: ["path"], rows: path.length > 0 ? [[cell.path(path)]] : [] };
    }
    case "same-meaning": {
      const files = graph.things.filter(({ kind }) => kind === "Resource").slice(0, 8);
      return {
        columns: ["node", "folder", "score"],
        rows: files.map((file, at) => {
          const holder = graph.edges.find(({ type, to }) => type === CONTAINS && to === file)?.from;
          const score = Math.round((0.91 - at * 0.06) * 100) / 100;
          return [
            cell.node(file),
            holder ? cell.node(holder) : cell.value(null),
            cell.value(score),
          ];
        }),
      };
    }
    default:
      return { columns: [], rows: [] };
  }
}

/** What `CALL db.labels()` and its like answer: every name in use, whole. */
function runDatabase(names: GraphVocabularyOutput, query: string): Table | null {
  if (query === KEYS_OF_NODES) {
    // What a file holds of itself is in the profile's namespace; what keeper says of it is in none.
    const whole = names.properties.map(({ key }) =>
      key.startsWith("`") || (key !== "status" && ALWAYS.properties.includes(key))
        ? key.replace(/`/g, "")
        : `okf:${key}`,
    );
    return { columns: ["key"], rows: whole.map((name) => [cell.value(name)]) };
  }
  const [, asked] = /^CALL\s+db\.(\w+)\(\)/i.exec(query.trim()) ?? [];
  const listed = {
    labels: names.kinds.map(({ name }) => name),
    relationshipTypes: names.relations.map(({ name }) => name),
    propertyKeys: names.properties.map(({ key }) => key),
  }[asked ?? ""];
  if (listed === undefined) return null;
  return {
    columns: [asked],
    rows: listed.map((name) => [cell.value(name.replace(/`/g, ""))]),
  };
}

/**
 * `MATCH (file:Resource) WHERE file.sprint IS NOT NULL RETURN file, file.path, file.pages AS length
 * ORDER BY file.pages DESC LIMIT 5`, with `-[:contains]->(other)` or not, and `count(file)` and
 * `collect(file)` of what the other columns group: the columns a hand asks for, of one pattern.
 */
function runByHand(graph: Graph, query: string): Table | null {
  const text = query.replace(/\s+/g, " ").trim();
  const [, first, kind, relation, second, where, returned, order, down, most] =
    /^MATCH \((\w+)(?::(\w+))?\)(?:-\[:(\w+)\]->\((\w+)[^)]*\))?(?: WHERE (.+?))? RETURN (.+?)(?: ORDER BY ([\w.]+)( DESC)?)?(?: LIMIT (\d+))?$/i.exec(
      text,
    ) ?? [];
  if (first === undefined) return null;
  const items = returned.split(",").map((item) => {
    const [what, as] = item.trim().split(/ AS /i);
    const [, all, of] = /^(count|collect)\((?:DISTINCT )?(\w+)\)$/i.exec(what) ?? [];
    const [variable, key] = (of ?? what).split(".");
    return { variable, key, all: all?.toLowerCase(), column: as ?? what };
  });
  if (items.some(({ variable }) => variable !== first && variable !== second)) return null;
  const found = graph.things.filter((thing) => kind === undefined || sameKind(kind, thing.kind));
  let rows: Record<string, Thing>[] = found.map((thing) => ({ [first]: thing }));
  if (relation !== undefined) {
    rows = rows.flatMap((row) =>
      ends(graph, relation, row[first]).map((other) => ({ ...row, [second]: other })),
    );
  }
  const [, of, wanted] = /^(\w+)\.(\w+) IS NOT NULL$/i.exec(where ?? "") ?? [];
  if (of !== undefined) rows = rows.filter((row) => row[of]?.has[wanted] !== undefined);
  if (order !== undefined) {
    const [variable, key] = order.split(".");
    const by = (row: Record<string, Thing>) => row[variable]?.has[key ?? "name"] ?? "";
    rows.sort((a, b) => {
      const [x, y] = [by(a), by(b)];
      const less =
        typeof x === "number" && typeof y === "number" ? x - y : String(x).localeCompare(String(y));
      return down === undefined ? less : -less;
    });
  }
  // What stands beside a count is the group.
  const groups = new Map<string, Record<string, Thing>[]>();
  const by = items.filter(({ all }) => all === undefined);
  for (const [at, row] of rows.entries()) {
    const key =
      by.length === items.length
        ? `${at}`
        : JSON.stringify(by.map(({ variable, key }) => row[variable].has[key ?? "path"] ?? null));
    groups.set(key, [...(groups.get(key) ?? []), row]);
  }
  return {
    columns: items.map(({ column }) => column),
    rows: [...groups.values()]
      .slice(0, most === undefined ? undefined : Number(most))
      .map((group) =>
        items.map(({ variable, key, all }) => {
          const things = [...new Set(group.map((row) => row[variable]))];
          if (all === "count") return cell.value(things.length);
          if (all === "collect") return cell.list(things);
          const [thing] = things;
          return key === undefined ? cell.node(thing) : cell.value(thing.has[key] ?? null);
        }),
      ),
  };
}

/** `MATCH path = (:Collection {name: 'Notes'})-[:contains*]->(thing) RETURN path, …`: each way down. */
function runWaysDown(graph: Graph, query: string): Table | null {
  const [, path, from, more] =
    /^MATCH\s+(\w+)\s*=\s*\([^)]*name: '([^']+)'\}\)-\[:contains\*\]->\(\w+\)\s+RETURN\s+\1(\s*,\s*length\()?/i.exec(
      query,
    ) ?? [];
  if (path === undefined) return null;
  type Step = { thing: Thing; by: Edge | null };
  const ways: Step[][] = [];
  const down = (way: Step[]) => {
    const last = way[way.length - 1].thing;
    for (const by of graph.edges) {
      if (by.type !== CONTAINS || by.from !== last) continue;
      ways.push([...way, { thing: by.to, by }]);
      down([...way, { thing: by.to, by }]);
    }
  };
  const start = graph.things.find((thing) => thing.kind === "Collection" && name(thing) === from);
  if (start !== undefined) down([{ thing: start, by: null }]);
  ways.sort((a, b) => b.length - a.length);
  return {
    columns: more === undefined ? [path] : [path, "steps"],
    rows: ways.map((way) => [
      cell.path(way),
      ...(more === undefined ? [] : [cell.value(way.length - 1)]),
    ]),
  };
}

/** How many letters to change to make `a` into `b`. */
function distance(a: string, b: string): number {
  let row = Array.from({ length: b.length + 1 }, (_, at) => at);
  for (let i = 1; i <= a.length; i += 1) {
    const next = [i];
    for (let j = 1; j <= b.length; j += 1) {
      next[j] = Math.min(row[j] + 1, next[j - 1] + 1, row[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
    row = next;
  }
  return row[b.length];
}

/** The known name `written` probably means, by its letters or by what it is called in words. */
function nearest(
  written: string,
  known: readonly { name: string; label: string }[],
): string | null {
  const text = written.toLowerCase();
  const singular = text.replace(/s$/, "");
  const said = known.find(({ label }) => label === text || label === singular);
  if (said) return said.name;
  const [best] = known
    .map(({ name }) => ({ name, far: distance(text, name.toLowerCase()) }))
    .sort((a, b) => a.far - b.far);
  return best !== undefined && best.far <= 3 ? best.name : null;
}

/** A name nothing has, in the engine's words, and what was probably meant. */
function unknown(what: string, word: string, near: string | null): [string, string | null] {
  const says = `No ${what} is called \`${word}\` here`;
  return [
    near === null ? `${says}.` : `${says}; did you mean \`${near.replace(/`/g, "")}\`?`,
    near,
  ];
}

/** Names a query may always use, whatever a drive's graph holds: the contract's own. */
const ALWAYS = {
  kinds: ["Collection", "Resource", "Tag", "Folder", "File"],
  relations: [CONTAINS, LINKS, HAS_TAG],
  properties: "id kind title name description path extension priority date tags status text".split(
    " ",
  ),
};
const known = (used: { name: string; label: string }[], always: readonly string[]) => [
  ...used,
  ...always
    .filter((name) => !used.some((one) => sameName(name, one.name)))
    .map((name) => ({ name, label: name })),
];

/** What a query calls its columns: each as it is written after `RETURN`, or as it says `AS`. */
function columnsOf(query: string): string[] {
  const [, returned = ""] =
    /\bRETURN\s+(?:DISTINCT\s+)?([\s\S]+?)(?=\s+(?:ORDER\s+BY|SKIP|LIMIT)\b|$)/i.exec(query) ?? [];
  return returned.split(/,(?![^(]*\))/).map((item) => {
    const [what, as] = item.trim().split(/\s+AS\s+/i);
    return as ?? what;
  });
}

const WRITES = /^(CREATE|MERGE|SET|DELETE|DETACH|REMOVE|DROP|FOREACH|LOAD)$/;

function problemWith(query: string, names: GraphVocabularyOutput): GraphCypherProblemVm | null {
  const all = tokens(query).filter(({ type }) => type !== "comment");
  const at = (index: number, message: string, replacement: string | null = null) => ({
    message,
    start: all[index].from,
    end: all[index].to,
    unfinished: false,
    replacement,
  });
  const text = (index: number) => all[index]?.text ?? "";
  const bound = new Set<string>();
  all.forEach((_, i) => {
    if (/^(\(|\[|AS|YIELD|,)$/i.test(text(i)) && all[i + 1]?.type === "word")
      bound.add(text(i + 1));
    if (text(i + 1) === "=" && /^(MATCH|,)$/i.test(text(i - 1))) bound.add(text(i));
  });
  for (const [i, token] of all.entries()) {
    const typing = i === all.length - 1;
    if (token.type === "word" && WRITES.test(token.text.toUpperCase()) && isKeyword(all, i)) {
      const word = token.text.toUpperCase();
      return at(i, `A query here only reads the graph: \`${word}\` would change something.`);
    }
    const before = text(i - 1);
    if (typing || (token.type !== "word" && token.type !== "name")) continue;
    if (before === ":" && text(i + 1) !== ":") {
      const relation = text(i - 2) === "[" || text(i - 3) === "[";
      const named = relation
        ? known(names.relations, ALWAYS.relations)
        : known(names.kinds, ALWAYS.kinds);
      const same = relation ? sameName : sameKind;
      const isKey = !relation && text(i - 3) !== "(" && text(i - 2) !== "(";
      if (!isKey && !named.some(({ name }) => same(token.text, name))) {
        const what = relation ? "relation" : "kind";
        return at(i, ...unknown(what, token.text, nearest(token.text, named)));
      }
    }
    const thing = text(i - 2);
    if (before === "." && bound.has(thing) && text(i + 1) !== "(") {
      const keys = known(
        names.properties.map(({ key, label }) => ({ name: key, label })),
        ALWAYS.properties,
      );
      const two = keys.filter(({ name }) => sameName(token.text, name));
      if (two.length > 1 && two.every(({ name }) => name.startsWith("`"))) {
        const both = two.map(({ name }) => name).join(" or ");
        const says = `\`${token.text}\` could be ${both}: write the one you mean in backticks.`;
        return at(i, says);
      }
      if (two.length === 0) {
        return at(i, ...unknown("property of a node", token.text, nearest(token.text, keys)));
      }
    }
    const used =
      /^(RETURN|WHERE|AND|OR|NOT|BY|DISTINCT|\()$/i.test(before) &&
      text(i + 1) !== "(" &&
      !/^(true|false|null)$/i.test(token.text);
    if (used && token.type === "word" && !isKeyword(all, i) && !bound.has(token.text)) {
      const near = nearest(
        token.text,
        [...bound].map((name) => ({ name, label: name })),
      );
      const says = `Nothing is called \`${token.text}\` here`;
      return at(i, near === null ? `${says}.` : `${says}; did you mean \`${near}\`?`, near);
    }
  }
  const open = all.reduce(
    (depth, { text }) => depth + (/^[([{]$/.test(text) ? 1 : /^[)\]}]$/.test(text) ? -1 : 0),
    0,
  );
  const last = all[all.length - 1];
  const returns = all.some(
    (token, i) => isKeyword(all, i) && token.text.toUpperCase() === "RETURN",
  );
  const waits =
    last === undefined ||
    !last.closed ||
    /^([-=<>.,:|+*/]|<>|<=|>=)$/.test(last.text) ||
    (isKeyword(all, all.length - 1) && !/^(DESC|ASC|NULL|END)$/i.test(last.text));
  if (open > 0 || !returns || waits) {
    const end = query.length;
    return { message: "The query goes on.", start: end, end, unfinished: true, replacement: null };
  }
  return null;
}

/** A query that is stopped at its time, as the engine says it. */
export function stopped(input: Cypher): GraphCypherOutput {
  return {
    ...runCypher({ ...input, check: true }),
    problem: {
      message:
        "This takes too long: the query was stopped after 5 seconds. Say more about what you look for.",
      start: 0,
      end: input.query.length,
      unfinished: false,
      replacement: null,
    },
  };
}

/** The writing stone's parameterized queries, over the same edges as the panel. */
function connections(graph: Graph, input: Cypher): Table | null {
  if (!input.params || !input.query.includes("NOT type(r) IN ['contains', 'HAS_TAG']")) return null;
  const { ids, file } = JSON.parse(input.params);
  const edges = graph.edges.filter((edge) => edge.type !== CONTAINS && edge.type !== HAS_TAG);
  if (Array.isArray(ids) && input.query.includes("count(DISTINCT r) AS links")) {
    const counts = new Map<string, number>();
    for (const edge of edges)
      for (const id of new Set([edge.from.id, edge.to.id]))
        counts.set(id, (counts.get(id) ?? 0) + 1);
    return {
      columns: ["file", "links"],
      rows: ids
        .filter((id) => counts.has(id))
        .map((id) => [cell.value(id), cell.value(counts.get(id) ?? 0)]),
    };
  }
  if (typeof file === "string" && input.query.includes("r.id AS edge")) {
    const skip = Number(/SKIP (\d+)/.exec(input.query)?.[1] ?? 0);
    return {
      columns: ["edge", "r", "other"],
      rows: edges
        .filter(({ from, to }) => from.id === file || to.id === file)
        .sort((a, b) => a.id.localeCompare(b.id))
        .slice(skip)
        .map(({ id, type, from, to }) => [
          cell.value(id),
          {
            kind: "relation",
            value: id,
            text: type,
            nodes: [],
            relations: [{ id, relation: type, from: from.id, to: to.id }],
          },
          cell.node(from.id === file ? to : from),
        ]),
    };
  }
  return null;
}

export function runCypher(input: Cypher, linkedFiles = false): GraphCypherOutput {
  const { graph, names, revision } = graphOf(input, linkedFiles);
  const connected = connections(graph, input);
  const problem = connected ? null : problemWith(input.query, names);
  let table: Table = { columns: [], rows: [] };
  if (problem === null && input.check !== true) {
    const sentence = fromQuery(input.query, names);
    const question = findTemplate(input.query, names);
    if (connected) table = connected;
    else if (sentence !== null) table = runSentence(graph, sentence);
    else if (question !== null) table = runQuestion(graph, question.template.id, question.blanks);
    else {
      const kind = /\(\w*:(\w+)/.exec(input.query)?.[1] ?? "Resource";
      const of = graph.things.filter((thing) => sameKind(kind, thing.kind));
      table =
        runDatabase(names, input.query) ??
        runWaysDown(graph, input.query) ??
        runByHand(graph, input.query) ??
        list(unquote(kind), of.sort(byName));
    }
  }
  const said = columnsOf(input.query);
  if (said.length === table.columns.length) table.columns = said;
  const limit = input.limit ?? 200;
  return {
    ok: true,
    domain: input.target.domain,
    revision,
    columns: table.columns,
    rows: table.rows.slice(0, limit),
    truncated: table.rows.length > limit,
    elapsed_ms: 3 + (input.target.domain.length % 8),
    problem,
  };
}
