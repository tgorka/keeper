/**
 * The names a query can use in several drives, as one list (JS/AD-6, JS/AD-7): what completion, the
 * questions and the builder offer.
 *
 * A drive writes a name short where only one of its names ends so (`status`), and whole, in
 * backticks, where two do (`` `okf:status` `` beside `` `my:status` ``): there the short one is a
 * mistake. Between the drives a name is offered once, as all that have it read it: whole when any
 * writes it whole. Which name a short one is only its own drive can say, so it is asked, and only
 * when two drives write a name differently. Names that a drive tells apart by their letters' case
 * alone stay apart.
 */
import type { GraphVocabularyOutput } from "@/lib/core/gen/operations";
import type { CypherVocabulary } from "./contract";
import { plainName } from "./language";

/** One drive's names, and the texts a query of it answers: `[]` when it cannot say. */
export interface DriveNames {
  names: GraphVocabularyOutput;
  read(query: string): Promise<readonly string[]>;
}

/** What makes two spellings one name to a query: `Café` in either Unicode form, `STATUS`. */
const fold = (name: string): string => name.normalize("NFC").toLowerCase();
/** A name without its namespace, which ends at the first colon. */
const end = (name: string): string => name.replace(/^[^:]*:(?=[\s\S])/, "");
const isWhole = (written: string): boolean => {
  const name = plainName(written);
  return end(name) !== name;
};
const ticked = (name: string): string => `\`${name.replace(/`/g, "``")}\``;

/**
 * Built-in node and tag fields (`vocabulary.rs` `FIELDS` + `TAG_TEXT`): always written short even
 * when a drive also carries a namespaced property with the same tail (e.g. `keeper:priority` beside
 * `priority`, D-54). Never trigger a `graph.cypher` disambiguation query for them.
 */
const BUILTIN_NODE_KEYS = new Set([
  "title",
  "name",
  "description",
  "path",
  "extension",
  "priority",
  "date",
  "tags",
  "id",
  "kind",
  "text",
]);

/** The names of every node's properties, whole. */
export const KEYS_OF_NODES = "MATCH (n) UNWIND keys(n) AS key RETURN DISTINCT key";

/** Those of `names`, which are whole, that a query reads `written` as: one, unless several end so. */
export function called(written: string, names: readonly string[]): string[] {
  const said = plainName(written.trim());
  if (names.includes(said)) return [said];
  const whole = names.filter((one) => fold(one) === fold(said));
  return whole.length > 0 ? whole : names.filter((one) => fold(end(one)) === fold(said));
}

type Spell = (written: string) => string;
const asIs: Spell = (written) => written;

/** How each drive's names of one sort are written so that every drive that has them reads them. */
function spelled(
  drives: readonly DriveNames[],
  sort: (names: GraphVocabularyOutput) => string[],
  query: string,
  ignore?: ReadonlySet<string>,
): Promise<Spell[]> {
  const written = drives.map(({ names }) => sort(names));
  const shared = new Set(
    written
      .flat()
      .filter(isWhole)
      .map((name) => fold(end(plainName(name)))),
  );
  return Promise.all(
    written.map(async (own, at) => {
      const short = own.filter((name) => {
        const folded = fold(plainName(name));
        return !ignore?.has(folded) && shared.has(folded);
      });
      if (short.length === 0) return asIs;
      const all = await drives[at].read(query);
      const whole = new Map<string, string>();
      for (const name of short) {
        const said = plainName(name);
        // It is itself where the drive has it so, and two that end so were written whole.
        if (all.includes(said)) continue;
        const meant = all.filter((one) => fold(end(one)) === fold(said));
        if (meant.length === 1 && meant[0] !== end(meant[0])) whole.set(name, ticked(meant[0]));
      }
      return (name) => whole.get(name) ?? name;
    }),
  );
}

/** `lists`' entries, those of one `key` as one, most used first. */
function added<T extends { count: number }>(
  lists: readonly (readonly T[])[],
  key: (one: T) => string,
  join: (a: T, b: T) => T = (a) => a,
): T[] {
  const out = new Map<string, T>();
  for (const one of lists.flat()) {
    const held = out.get(key(one));
    out.set(
      key(one),
      held === undefined ? one : { ...join(held, one), count: held.count + one.count },
    );
  }
  return [...out.values()].sort((a, b) => b.count - a.count);
}

/** The most frequent values kept of a property, as `graph.vocabulary` answers them. */
const MOST_SAMPLES = 12;

/** What makes a name of `lists`, a drive's each, the same as another. */
function sameness(lists: readonly (readonly string[])[]): Spell {
  const cased = new Set<string>();
  for (const own of lists) {
    const held = new Map<string, string>();
    for (const name of own.map(plainName)) {
      if ((held.get(fold(name)) ?? name) !== name) cased.add(fold(name));
      held.set(fold(name), name);
    }
  }
  return (written) => {
    const name = plainName(written);
    return cased.has(fold(name)) ? name : fold(name);
  };
}
/** `a`, then what `b` has more. */
const union = (a: readonly string[], b: readonly string[], key: Spell): string[] => {
  const held = new Set(a.map(key));
  return [...a, ...b.filter((one) => !held.has(key(one)))];
};

/** Every drive's names, each once, as all the drives that have it read it. */
export async function oneVocabulary(
  drives: readonly DriveNames[],
  options?: { readonly resolveProperties?: boolean },
): Promise<CypherVocabulary> {
  const resolveProperties = options?.resolveProperties ?? true;
  const identity = () => Promise.resolve(drives.map(() => asIs));
  const [kinds, relations, ofNodes, ofRelations] = await Promise.all([
    spelled(
      drives,
      (names) => names.kinds.map(({ name }) => name),
      "CALL db.labels() YIELD label RETURN label",
    ),
    spelled(
      drives,
      (names) => names.relations.map(({ name }) => name),
      "CALL db.relationshipTypes() YIELD relationshipType RETURN relationshipType",
    ),
    // A relation has a `type` of its own and a node has not, so one short name can be two keys, and
    // `db.propertyKeys()` has both. Built-in node fields (`priority`, `title`, etc.) are never
    // short aliases for a namespaced property, so skip disambiguation queries for them.
    resolveProperties
      ? spelled(
          drives,
          (names) => names.properties.flatMap((one) => (one.kinds.length > 0 ? one.key : [])),
          KEYS_OF_NODES,
          BUILTIN_NODE_KEYS,
        )
      : identity(),
    resolveProperties
      ? spelled(
          drives,
          (names) => names.properties.flatMap((one) => (one.kinds.length > 0 ? [] : one.key)),
          "MATCH ()-[r]->() UNWIND keys(r) AS key RETURN DISTINCT key",
        )
      : identity(),
  ]);
  const all = drives.map(({ names }, at) => ({
    ...names,
    kinds: names.kinds.map((one) => ({ ...one, name: kinds[at](one.name) })),
    relations: names.relations.map((one) => ({ ...one, name: relations[at](one.name) })),
    joins: names.joins.map((one) => ({
      ...one,
      relation: relations[at](one.relation),
      from: kinds[at](one.from),
      to: kinds[at](one.to),
    })),
    properties: names.properties.map((one) => ({
      ...one,
      key: (one.kinds.length > 0 ? ofNodes : ofRelations)[at](one.key),
      kinds: one.kinds.map(kinds[at]),
      relations: one.relations.map(relations[at]),
    })),
  }));
  const kind = sameness(all.map((one) => one.kinds.map(({ name }) => name)));
  const relation = sameness(all.map((one) => one.relations.map(({ name }) => name)));
  const key = sameness(all.map((one) => one.properties.map(({ key }) => key)));
  const functions = new Map(all.flatMap((one) => one.functions).map((one) => [one.name, one]));
  return {
    kinds: added(
      all.map((one) => one.kinds),
      (one) => kind(one.name),
    ),
    relations: added(
      all.map((one) => one.relations),
      (one) => relation(one.name),
    ),
    joins: added(
      all.map((one) => one.joins),
      (one) => JSON.stringify([relation(one.relation), kind(one.from), kind(one.to)]),
    ),
    properties: added(
      all.map((one) => one.properties),
      (one) => key(one.key),
      (a, b) => ({
        ...a,
        kinds: union(a.kinds, b.kinds, kind),
        relations: union(a.relations, b.relations, relation),
        samples: union(a.samples, b.samples, (one) => one).slice(0, MOST_SAMPLES),
      }),
    ),
    tags: added(
      all.map((one) => one.tags),
      (one) => one.text,
    ),
    functions: [...functions.values()],
  };
}
