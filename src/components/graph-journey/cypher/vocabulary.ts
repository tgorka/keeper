/**
 * The names a query can use in several drives, as one list (JS/AD-6, JS/AD-7): what completion, the
 * questions and the builder offer.
 *
 * A drive writes a name short where only one of its names ends so (`status`), and whole, in
 * backticks, where two do (`` `okf:status` `` beside `` `my:status` ``): there the short one is a
 * mistake. Between the drives a name is offered once, as all that have it read it: whole when any
 * writes it whole. Which name a short one is only its own drive can say, so it is asked, and only
 * when two drives write a name differently.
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

type Spell = (written: string) => string;
const asIs: Spell = (written) => written;

/** How each drive's names of one sort are written so that every drive that has them reads them. */
function spelled(
  drives: readonly DriveNames[],
  sort: (names: GraphVocabularyOutput) => string[],
  query: string,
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
      const short = own.filter((name) => !isWhole(name) && shared.has(fold(plainName(name))));
      if (short.length === 0) return asIs;
      const all = await drives[at].read(query);
      const whole = new Map<string, string>();
      for (const name of short) {
        const said = fold(plainName(name));
        const meant = all.filter((one) => fold(end(one)) === said);
        // A name with no namespace is itself, and two that end so were written whole.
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

const nameOf = (written: string): string => fold(plainName(written));
/** `a`, then what `b` has more. */
const union = (a: readonly string[], b: readonly string[], key: Spell): string[] => {
  const held = new Set(a.map(key));
  return [...a, ...b.filter((one) => !held.has(key(one)))];
};

/** Every drive's names, each once, as all the drives that have it read it. */
export async function oneVocabulary(drives: readonly DriveNames[]): Promise<CypherVocabulary> {
  const keys = "CALL db.propertyKeys() YIELD propertyKey RETURN propertyKey";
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
    // A relation has a `type` of its own and a node has not, so one short name can be two keys.
    spelled(
      drives,
      (names) => names.properties.flatMap((one) => (one.kinds.length > 0 ? one.key : [])),
      keys,
    ),
    spelled(
      drives,
      (names) => names.properties.flatMap((one) => (one.kinds.length > 0 ? [] : one.key)),
      keys,
    ),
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
  const functions = new Map(all.flatMap((one) => one.functions).map((one) => [one.name, one]));
  return {
    kinds: added(
      all.map((one) => one.kinds),
      (one) => nameOf(one.name),
    ),
    relations: added(
      all.map((one) => one.relations),
      (one) => nameOf(one.name),
    ),
    joins: added(
      all.map((one) => one.joins),
      (one) => JSON.stringify([one.relation, one.from, one.to].map(nameOf)),
    ),
    properties: added(
      all.map((one) => one.properties),
      (one) => nameOf(one.key),
      (a, b) => ({
        ...a,
        kinds: union(a.kinds, b.kinds, nameOf),
        relations: union(a.relations, b.relations, nameOf),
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
