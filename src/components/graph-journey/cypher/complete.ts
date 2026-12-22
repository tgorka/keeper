/**
 * What fits at the cursor of a query (E05-REQ-13), from its text, the names in the drives and
 * nothing else: half-written text is what it is for. The editor draws it; the tests read it.
 */
import type { CypherVocabulary } from "./contract";
import { isKeyword, plainName, quote, sameName, tokens, unquote, variableFor } from "./language";
import { joined, type Place, placeAt, sameKind, type Variable, type Want } from "./place";

export type OfferIs =
  | "template"
  | "clause"
  | "operator"
  | "kind"
  | "relation"
  | "property"
  | "value"
  | "tag"
  | "title"
  | "variable"
  | "function";

export interface Offer {
  is: OfferIs;
  /** What it is called in the list. */
  name: string;
  /** What it means, in words. */
  words: string;
  /** How many there are of it. */
  count: number | null;
  insert: string;
  /** Where the cursor goes, from the start of `insert`; its end when absent. */
  cursor?: number;
  /** Something must follow: completion opens again after it. */
  more?: boolean;
}

export interface Completion {
  /** What the picked offer takes the place of. */
  from: number;
  to: number;
  offers: Offer[];
  /** The drives' own names fit here, too: those that say `text`. */
  titles: { text: string; collection: boolean | null } | null;
  /** The list opens here by itself; elsewhere it waits for Ctrl Space. */
  opens: boolean;
}

export const EMPTY_VOCABULARY: CypherVocabulary = {
  kinds: [],
  relations: [],
  joins: [],
  properties: [],
  tags: [],
  functions: [],
};

// ── Words ─────────────────────────────────────────────────────────────────

/** The words of the language and what each does; the ones that compare are written after a value. */
const SAYS: Record<string, string> = {
  MATCH: "find things and how they are joined",
  "OPTIONAL MATCH": "and this, where there is one",
  WHERE: "keep only what fits",
  RETURN: "what to show",
  WITH: "take these on to the next part",
  UNWIND: "one row for each of a list",
  CALL: "search, or ask for the names in use",
  YIELD: "what to take from it",
  "ORDER BY": "in this order",
  LIMIT: "at most this many rows",
  SKIP: "leave out the first rows",
  UNION: "and another query's rows, each once",
  "UNION ALL": "and another query's rows",
  ALL: "each row, even twice",
  AS: "call it",
  DISTINCT: "each only once",
  DESC: "highest or newest first",
  ASC: "lowest or oldest first",
  AND: "and also",
  OR: "or else",
  NOT: "is not so",
  "EXISTS {": "there is such a pattern",
  CASE: "one thing or another",
  WHEN: "if this is so",
  THEN: "then this",
  ELSE: "otherwise this",
  END: "the end of CASE",
  IN: "is one of",
  "=": "is exactly",
  "<>": "is not",
  CONTAINS: "has these letters in it",
  "STARTS WITH": "begins with these letters",
  "ENDS WITH": "ends with these letters",
  "IS NULL": "is not set",
  "IS NOT NULL": "is set",
  NULL: "it is not set",
  "NOT NULL": "it is set",
  BY: "in the order of",
  ">": "is more, or later",
  "<": "is less, or earlier",
  ">=": "is at least",
  "<=": "is at most",
  "=~": "matches a regular expression",
  "shortestPath(": "the shortest way between two",
};

/** The comparisons that fit a kind of value, the likely ones first. */
const FITS: Record<string, string[]> = {
  text: ["=", "CONTAINS", "STARTS WITH", "IN", "<>", "IS NOT NULL", "IS NULL", "ENDS WITH", "=~"],
  number: ["=", ">", "<", ">=", "<=", "<>", "IN", "IS NOT NULL", "IS NULL"],
  date: [">", "<", ">=", "<=", "=", "IS NOT NULL", "IS NULL", "STARTS WITH", "<>"],
  boolean: ["=", "<>", "IS NOT NULL", "IS NULL"],
  list: ["IS NOT NULL", "IS NULL"],
  any: ["=", "<>", "IN", "IS NOT NULL", "IS NULL"],
};

// ── The drives' names ─────────────────────────────────────────────────────

const fold = (text: string) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

/** How well `name` or its words say `typed`: 0 not at all, 5 exactly. */
export function says(typed: string, name: string, words = ""): number {
  const want = fold(typed);
  if (want === "") return 1;
  const have = fold(plainName(name));
  if (have.startsWith(want)) return have === want ? 5 : 4;
  const parts = (text: string) => text.split(/[^\p{L}\p{N}]+|(?<=\p{Ll})(?=\p{Lu})/u);
  if (parts(plainName(name)).some((part) => fold(part).startsWith(want))) return 3;
  if (parts(words).some((part) => fold(part).startsWith(want))) return 2;
  return want.length > 1 && have.includes(want) ? 1 : 0;
}

/** `s`, `es`, `ies`. */
export function plural(label: string): string {
  if (/[^aeiou]y$/i.test(label)) return `${label.slice(0, -1)}ies`;
  return /(s|x|z|ch|sh)$/i.test(label) ? `${label}es` : `${label}s`;
}

export function kindLabel(vocabulary: CypherVocabulary, kind: string): string {
  return vocabulary.kinds.find(({ name }) => sameKind(kind, name))?.label ?? plainName(kind);
}

/** What a relation joins, in words: `folder → file`. */
export function joinsInWords(vocabulary: CypherVocabulary, relation: string, most = 2): string {
  return vocabulary.joins
    .filter((join) => join.relation === relation)
    .sort((a, b) => b.count - a.count)
    .slice(0, most)
    .map((join) => `${kindLabel(vocabulary, join.from)} → ${kindLabel(vocabulary, join.to)}`)
    .join(", ");
}

/** The properties of what a variable can be; every node's when nothing says. */
export function propertiesOf(
  vocabulary: CypherVocabulary,
  of: Pick<Variable, "of" | "kinds"> | null,
) {
  const relation = of?.of === "relation";
  const same = relation ? sameName : sameKind;
  const can = of?.kinds ?? [];
  return vocabulary.properties.filter((property) => {
    const on = relation ? property.relations : property.kinds;
    return on.length > 0 && (can.length === 0 || on.some((o) => can.some((k) => same(k, o))));
  });
}

type Property = CypherVocabulary["properties"][number];

function propertyWords(
  vocabulary: CypherVocabulary,
  { value, kinds, relations, samples }: Property,
) {
  const on = kinds.map((kind) => plural(kindLabel(vocabulary, kind))).slice(0, 2);
  const where = on.length > 0 ? on : relations.slice(0, 2).map(plainName);
  const short = samples.map(unquote).filter((sample) => sample.length <= 24);
  const examples = short.slice(0, 3).join(", ");
  return `${value} on ${where.join(" and ")}${examples && ` · ${examples}`}`;
}

/** The keys that hold a thing's name, completed with the drives' titles. */
const TITLES = new Set(["name", "title"]);
const isTag = ({ kinds }: Pick<Variable, "kinds">) => kinds.some((kind) => sameKind(kind, "Tag"));

/** Whether a value of `key` is a tag: a tag's own text, or one of a thing's tags. */
const holdsTags = ({ of, key, member }: Kinded<"value">) =>
  member ? sameName(key, "tags") : key === "text" && of !== null && isTag(of);

/** `true` when it can only be a folder, `false` when it can only be something else. */
function onlyFolders(of: Variable | null): boolean | null {
  if (of === null || of.kinds.length === 0) return null;
  const folders = of.kinds.map((kind) => sameKind(kind, "Collection"));
  return folders.every((folder) => folder === folders[0]) ? folders[0] : null;
}

// ── Offers ────────────────────────────────────────────────────────────────

const offer = (
  is: OfferIs,
  name: string,
  words: string,
  insert: string,
  count: number | null = null,
): Offer => ({ is, name, words, insert, count });

const CLAUSES = /^(MATCH|OPTIONAL|WHERE|RETURN|WITH|UNWIND|CALL|YIELD|ORDER|SKIP|LIMIT|UNION)/;

/** A word of the language, with what always follows it. */
function ofWord(word: string): Offer {
  const close = word.endsWith("(") ? ")" : word.endsWith("{") ? " }" : "";
  const insert = word + (close === ")" ? "" : " ");
  const name = word.replace(/ ?[({]$/, "");
  return {
    ...offer(CLAUSES.test(word) ? "clause" : "operator", name, SAYS[word] ?? "", insert + close),
    cursor: insert.length,
    more: !/NULL$|^(DE|A)SC$/.test(word),
  };
}

type Kinded<W extends Want["want"]> = Extract<Want, { want: W }>;

/** What can be written at one place, by what is wanted there. */
export function offersAt(
  vocabulary: CypherVocabulary,
  place: Pick<Place, "variables" | "typed">,
  /** The names the query uses after the cursor, so a new one is its own. */
  later: readonly string[] = [],
) {
  const { variables, typed } = place;
  const taken = new Set([...variables.map(({ name }) => name), ...later]);
  const word = (kind: string) => kindLabel(vocabulary, kind);

  /** `folder:Collection`, with a name nothing has yet. */
  const named = (kind: string) => `${variableFor(word(kind), taken)}:${kind}`;

  /** The kinds that can stand there: the ones `reach` leads to, or all. */
  const kinds = (reach: readonly string[]) =>
    vocabulary.kinds.filter(
      ({ name }) => reach.length === 0 || reach.some((kind) => sameKind(kind, name)),
    );

  /** Kinds, each written by `write`; `whole` lists them by all that is written. */
  const ofKinds = (reach: readonly string[], write: (kind: string) => string, whole = true) =>
    kinds(reach).map(({ name, label, count }) =>
      offer("kind", whole ? write(name) : plainName(name), label, write(name), count),
    );

  /** Whole steps from a node, `given` of each already written. */
  const steps = (from: readonly string[], given = ""): Offer[] =>
    vocabulary.joins.flatMap(({ relation, from: a, to: b, count }) => {
      const fits = (kind: string) => from.length === 0 || from.some((k) => sameKind(k, kind));
      const step = (fit: boolean, text: string, words: string) =>
        fit && text.startsWith(given)
          ? [offer("relation", text, words, text.slice(given.length), count)]
          : [];
      return [
        ...step(fits(a), `-[:${relation}]->(${named(b)})`, `${word(a)} → ${word(b)}`),
        ...step(fits(b), `<-[:${relation}]-(${named(a)})`, `${word(b)} ← ${word(a)}`),
      ];
    });

  const relations = ({ from, to, way, colon }: Kinded<"relation">): Offer[] => {
    const rank = (relation: string) => {
      const far = joined(vocabulary.joins, from, [relation], way);
      if (far.length === 0) return 0;
      const right = to.length === 0 || far.some((kind) => sameKind(kind, to[0]));
      // With no arrow yet, the ones that start on the left come first.
      const starts = way !== "both" || joined(vocabulary.joins, from, [relation], "out").length > 0;
      return 1 + (starts ? 1 : 0) + (right ? 2 : 0);
    };
    return vocabulary.relations
      .map(({ name, count }) => ({ name, count, rank: rank(name) }))
      .sort((a, b) => b.rank - a.rank || b.count - a.count)
      .map(({ name, count }) =>
        offer(
          "relation",
          plainName(name),
          joinsInWords(vocabulary, name),
          colon ? `:${name}` : name,
          count,
        ),
      );
  };

  const ofProperty = (property: Property, before = "", after = ""): Offer => ({
    ...offer(
      "property",
      before + plainName(property.key),
      propertyWords(vocabulary, property),
      before + property.key + after,
      property.count,
    ),
    more: after !== "",
  });

  const values = (want: Kinded<"value">): Offer[] => {
    const { of, key } = want;
    if (holdsTags(want)) {
      return vocabulary.tags.map(({ text, count }) =>
        offer("tag", text, "tag", quote(text), count),
      );
    }
    const known = propertiesOf(vocabulary, of).filter((property) => sameName(key, property.key));
    const samples = new Map(known.flatMap(({ samples, label }) => samples.map((s) => [s, label])));
    if (known.some(({ value }) => value === "boolean"))
      samples.set("true", "yes").set("false", "no");
    return [...samples].map(([sample, words]) => offer("value", unquote(sample), words, sample));
  };

  const ofVariable = ({ name, of, kinds }: Variable): Offer => {
    const nothing = {
      value: "named in this query",
      node: "a thing",
      relation: "a relation",
      path: "a path",
    };
    return offer("variable", name, kinds.map(word).join(" or ") || nothing[of], name);
  };

  /** `file.status` for who thinks of the status: every one that says what is typed, or a few. */
  const fields = (few: boolean): Offer[] =>
    variables
      .filter(({ of }) => of === "node" || of === "relation")
      .flatMap((variable) => {
        const having = propertiesOf(vocabulary, variable);
        const said = having.filter(({ key, label }) => says(typed, key, label) > 1);
        return (typed !== "" ? said : few ? having.slice(0, 5) : []).map((property) =>
          ofProperty(property, `${variable.name}.`),
        );
      });

  const functions = (aggregates: boolean): Offer[] => {
    const ofClass = (aggregate: boolean) =>
      vocabulary.functions.filter(
        ({ class: kind }) => kind !== "procedure" && (kind === "aggregate") === aggregate,
      );
    return [...(aggregates ? ofClass(true) : []), ...ofClass(false)].map(
      ({ name, signature, summary }) => {
        const none = signature.includes("()");
        const call = `${name}()`;
        const cursor = call.length - (none ? 0 : 1);
        return { ...offer("function", call, summary, call), cursor, more: !none };
      },
    );
  };

  const procedures = (): Offer[] =>
    vocabulary.functions
      .filter(({ class: kind }) => kind === "procedure")
      .map(({ name, signature, summary }) => {
        const [call, fields] = signature.split(/\s+YIELD\s+/i);
        const none = call.includes("()");
        const insert = `${name}(${none ? "" : "''"})${fields ? ` YIELD ${fields}` : ""}`;
        const cursor = none ? insert.length : name.length + 2;
        return { ...offer("function", name, summary, insert), cursor };
      });

  const operators = ({ key, of }: Kinded<"operator">): Offer[] => {
    const known = propertiesOf(vocabulary, of).find((one) => sameName(key ?? "", one.key));
    const fits = key === null ? (of?.of === "node" ? "list" : "any") : (known?.value ?? "text");
    return (FITS[fits] ?? FITS.text).map(ofWord);
  };

  const of = (want: Want): Offer[] => {
    switch (want.want) {
      case "words":
        return want.words.map(ofWord);
      case "node":
        return ofKinds(want.reach, (kind) => `(${named(kind)})`);
      case "inside":
        return [
          ...ofKinds(want.reach, named),
          ...variables.filter(({ of }) => of === "node").map(ofVariable),
        ];
      case "kind":
        return ofKinds(want.reach, (kind) => (want.colon ? `:${kind}` : kind), false);
      case "relation":
        return relations(want);
      case "step":
        return steps(want.from, want.given);
      case "tail": {
        // Without an arrow behind it, only an arrow ahead says which way it goes.
        const arrow = (want.given === "]" ? "-" : "") + (want.back ? "" : ">");
        return ofKinds(want.reach[want.back ? "in" : "out"], (kind) => `${arrow}(${named(kind)})`);
      }
      case "key":
        return want.of.of === "path"
          ? []
          : propertiesOf(vocabulary, want.of)
              .filter(({ key }) => !want.used.some((name) => sameName(name, key)))
              .map((property) => ofProperty(property, "", want.map ? ": " : ""));
      case "value":
        return values(want);
      case "operand": {
        const shown = want.use === "show" || want.use === "order";
        const few = want.use === "where" || want.use === "order";
        return [...variables.map(ofVariable), ...fields(few), ...functions(shown)];
      }
      case "operator":
        return operators(want);
      case "procedure":
        return procedures();
      case "yield": {
        const known = vocabulary.functions.find(({ name }) => sameName(want.procedure, name));
        const fields = known?.signature.split(/\bYIELD\s+/i)[1]?.split(/\s*,\s*/) ?? [];
        const words: Record<string, string> = { node: "what was found", score: "how well, 0 to 1" };
        return fields.map((field) => offer("variable", field, words[field] ?? "", field));
      }
      case "most":
        return ["10", "25", "100"].map((most) => offer("value", most, "rows at most", most));
    }
  };

  return { of, named, kinds, steps };
}

/** Whether the list opens by itself here: after what the contract names, and in a word begun. */
function opensAt(query: string, place: Place): boolean {
  if (place.quote !== "") return true;
  if (place.typed !== "") return !/^\d/.test(place.typed);
  const before = query.slice(0, place.from);
  if (/[(:[.{]$/.test(before)) return true;
  if (/(<>|[<>]=?|=~?|:)\s*$/.test(before)) return place.wants[0]?.want === "value";
  // A space after a word of the language.
  const all = tokens(before);
  return all[all.length - 1]?.to === before.length - 1 && isKeyword(all, all.length - 1);
}

/** The names nodes have in `query` after `at`, which a new one must not take. */
export const namesAfter = (query: string, at: number): string[] =>
  [...query.slice(at).matchAll(/\(([\p{L}_][\p{L}\p{N}_]*)/gu)].map((match) => match[1]);

export function completeAt(
  query: string,
  cursor: number,
  vocabulary: CypherVocabulary | null,
): Completion {
  const names = vocabulary ?? EMPTY_VOCABULARY;
  const place = placeAt(query, cursor, names.joins);
  let { from, typed } = place;
  const procedure = place.wants.find((want) => want.want === "procedure");
  if (procedure?.want === "procedure" && procedure.from >= 0) {
    from = procedure.from;
    typed = query.slice(from, cursor);
  }
  // In a string only a value fits; before anything is typed, the values are what is meant.
  const only = place.quote !== "" || typed === "";
  const values = only ? place.wants.filter((want) => want.want === "value") : [];
  const wants = place.quote !== "" || values.length > 0 ? values : place.wants;
  // What is compared as it is cannot be a list.
  const single = /^[\p{L}\p{N}_`:]*\s*[=<>]/u.test(query.slice(cursor));
  const all = offersAt(names, { ...place, typed }, namesAfter(query, place.to));
  const seen = new Set<string>();
  const offers = wants
    .flatMap((want, at) =>
      all.of(want).map((offer) => {
        // What a list calls by the words around it is still found by what it writes.
        const name = offer.is === "kind" ? offer.insert.replace(/^.*:/, "") : offer.name;
        // A letter or two of what a word of the language means says nothing yet.
        const language =
          offer.is === "clause" || offer.is === "operator" || offer.is === "function";
        const words = language && typed.length < 3 ? "" : offer.words;
        return { offer, at, fits: says(typed, name.replace(/^[-<[:(]+/, ""), words) };
      }),
    )
    .filter(({ offer, fits }) => {
      if (fits === 0 || seen.has(offer.insert)) return false;
      if (single && offer.is === "property" && offer.words.startsWith("list")) return false;
      seen.add(offer.insert);
      return true;
    })
    // Best first: how well it says what is typed, then the grammar's own order.
    .sort((a, b) => (typed === "" ? 0 : b.fits - a.fits) || a.at - b.at)
    .map(({ offer }) => offer);
  const value = wants[0]?.want === "value" ? wants[0] : null;
  const titled =
    value !== null && TITLES.has(value.key.toLowerCase()) && !(value.of && isTag(value.of));
  return {
    from,
    to: place.to,
    // A thing's name comes from the drives, not from the few names most used.
    offers: titled ? offers.filter(({ is }) => is !== "value") : offers,
    titles: titled
      ? { text: unquote(place.quote + typed), collection: onlyFolders(value.of) }
      : null,
    opens: (offers.length > 0 || titled) && opensAt(query, place),
  };
}
