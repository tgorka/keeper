/**
 * A name from the drives, clicked in the list: how it is written where the cursor is (E05-REQ-14,
 * EXPERIENCE.md › Look it up). In a place that can take it, it is written there; else at the end of
 * the part of the query such a name belongs to; and as it is where a query has no such part.
 */
import { namesAfter, offersAt, propertiesOf } from "./complete";
import type { CypherVocabulary } from "./contract";
import { CLAUSE_WORDS, type Edit, isKeyword, quote, sameName, tokens } from "./language";
import { type Place, placeAt, sameKind, type Variable, type Want } from "./place";
import { nameKey } from "./sentence";

export type Named = { is: "kind" | "relation" | "property" | "tag"; name: string };

/** An edit and where the cursor is after it. */
export type Fitted = Edit & { cursor: number };

type Vocabulary = CypherVocabulary;
type Offers = ReturnType<typeof offersAt>;
type Written = string | null;
/** Where the cursor goes, in what is written: no name holds it. */
const HERE = "\0";

export function writeName(
  query: string,
  cursor: number,
  named: Named,
  vocabulary: Vocabulary,
): Fitted {
  if (query.trim() === "") return edit(0, query.length, whole(named, vocabulary));
  const here = written(query, cursor, named, vocabulary);
  if (here !== null) return here;
  // Not here: at the end of the last part that can take it.
  const all = tokens(query).filter(({ type }) => type !== "comment");
  const parts = named.is === "property" || named.is === "tag" ? ["WHERE", "MATCH"] : ["MATCH"];
  for (const part of parts) {
    let start = -1;
    all.forEach((token, at) => {
      if (isKeyword(all, at) && token.text.toUpperCase() === part) start = at;
    });
    if (start < 0) continue;
    let end = start + 1;
    while (
      end < all.length &&
      !(isKeyword(all, end) && CLAUSE_WORDS.has(all[end].text.toUpperCase()))
    ) {
      end += 1;
    }
    const there = written(query, all[end - 1].to, named, vocabulary);
    if (there !== null) return there;
    break;
  }
  const plain = { kind: ":", relation: ":", property: ".", tag: "" }[named.is];
  return edit(cursor, cursor, plain + (named.is === "tag" ? quote(named.name) : named.name));
}

function edit(from: number, to: number, text: string): Fitted {
  const at = text.indexOf(HERE);
  const insert = text.replace(HERE, "");
  return { from, to, insert, cursor: from + (at < 0 ? insert.length : at) };
}

/** The name written at one place of the query, `null` when it does not belong there. */
function written(query: string, at: number, named: Named, vocabulary: Vocabulary): Fitted | null {
  const place = placeAt(query, at, vocabulary.joins);
  // A name or a word that is whole is not what the click replaces: it goes after it.
  const known = place.variables.some(({ name }) => name === place.typed);
  const all = tokens(query);
  const word = all.findIndex(({ from, to }) => from === place.from && to === place.to);
  if (place.quote === "" && place.typed !== "" && at === place.to) {
    if (known && (named.is === "property" || named.is === "tag")) {
      const of = place.variables.filter(({ name }) => name === place.typed);
      const operand = place.wants.find((want) => want.want === "operand");
      const use = operand?.want === "operand" ? operand.use : "value";
      const text = named.is === "tag" ? tagOf(of, named.name) : keyOf(of, named.name, vocabulary);
      if (text !== null && use === "show" && named.is === "property") {
        return edit(at, at, `, ${text}`);
      }
      if (text !== null && (use === "where" || named.is === "property")) {
        return edit(place.from, place.to, text);
      }
    }
    // A node's own name is whole wherever it ends.
    const own = place.wants[0]?.want === "inside";
    if (known || own || (word >= 0 && (isKeyword(all, word) || all[word].type === "number"))) {
      const spaced = `${query.slice(0, at)} ${query.slice(at)}`;
      const after = written(spaced, at + 1, named, vocabulary);
      return after && { ...after, from: at, to: at, ...glue(after, " ") };
    }
  }
  const offers = offersAt(vocabulary, place, namesAfter(query, place.to));
  for (const want of place.wants) {
    if (place.quote !== "" && want.want !== "value") continue;
    // It has a kind already.
    if (want.want === "kind" && want.colon && /^\s*:/.test(query.slice(place.to))) continue;
    const text = inPlace(want, named, place, offers, vocabulary);
    if (text !== null) return edit(place.from, place.to, text);
  }
  return null;
}

/** The edit with `space` before it, unless it brings its own. */
function glue({ insert, cursor }: Fitted, space: string): { insert: string; cursor: number } {
  return /^[\s.,\-<]/.test(insert)
    ? { insert, cursor: cursor - 1 }
    : { insert: space + insert, cursor };
}

const keyOf = (variables: readonly Variable[], key: string, vocabulary: Vocabulary): Written => {
  const has = variables.find((variable) =>
    variable.of === "node" || variable.of === "relation"
      ? propertiesOf(vocabulary, variable).some((property) => property.key === key)
      : false,
  );
  return has ? `${has.name}.${key}` : null;
};

const tagOf = (variables: readonly Variable[], tag: string): Written => {
  const thing = variables.find(
    ({ of, kinds }) => of === "node" && !kinds.some((kind) => sameKind(kind, "Tag")),
  );
  return thing ? `${quote(tag)} IN ${thing.name}.tags` : null;
};

function inPlace(
  want: Want,
  { is, name }: Named,
  place: Place,
  offers: Offers,
  vocabulary: Vocabulary,
): Written {
  if (is === "kind") {
    const fits = (reach: readonly string[]) =>
      offers.kinds(reach).some((kind) => kind.name === name);
    if (want.want === "kind" && fits(want.reach)) return want.colon ? `:${name}` : name;
    if (want.want === "inside" && fits(want.reach)) return offers.named(name);
    if (want.want === "node" && fits(want.reach)) return `(${offers.named(name)})`;
    if (want.want === "step" && want.given === "") return `, (${offers.named(name)})`;
    return null;
  }
  if (is === "relation") {
    if (want.want === "relation") return want.colon ? `:${name}` : name;
    if (want.want === "step") {
      const steps = offers.steps(want.from, want.given);
      return steps.find((step) => step.name.includes(`[:${name}]`))?.insert ?? null;
    }
    if ((want.want !== "node" && want.want !== "inside") || want.reach.length > 0) return null;
    // Inside a `(…)` its brackets are there: `(` … `)`.
    const steps = path(name, offers, vocabulary);
    return want.want === "node" ? steps : steps.slice(1, -1);
  }
  if (want.want === "key" && is === "property") {
    const has = propertiesOf(vocabulary, want.of).some(({ key }) => key === name);
    return has ? `${name}${want.map ? ": " : ""}` : null;
  }
  if (want.want === "value" && is === "tag") return quote(name);
  if ((want.want === "node" || want.want === "inside") && want.reach.length === 0) {
    const node = is === "tag" ? tagged(name, vocabulary) : having(name, offers, vocabulary);
    return want.want === "node" ? node : (node?.slice(1, -1) ?? null);
  }
  const condition =
    is === "tag" ? tagOf(place.variables, name) : keyOf(place.variables, name, vocabulary);
  if (condition === null) return null;
  const compared = is === "tag" ? condition : compare(condition, name, vocabulary);
  if (want.want === "operand") {
    return want.use === "where" ? compared : is === "tag" ? null : condition;
  }
  if (want.want !== "words") return null;
  if (want.words.includes("WHERE")) return `\nWHERE ${compared}`;
  // `AND` first is after a whole condition; elsewhere it is only possible.
  return want === place.wants[0] && want.words.includes("AND") ? `\n  AND ${compared}` : null;
}

/** `(folder:Collection)-[:contains]->(file:Resource)`, the way the relation joins most. */
function path(relation: string, offers: Offers, { joins }: Vocabulary): string {
  const most = joins
    .filter((join) => join.relation === relation)
    .sort((a, b) => b.count - a.count)[0];
  if (most === undefined) return `()-[:${relation}]->()`;
  const from = offers.named(most.from);
  const to = most.from === most.to ? `other:${most.to}` : offers.named(most.to);
  return `(${from})-[:${relation}]->(${to})`;
}

/** `(thing)-[:HAS_TAG]->(:Tag {text: 'work'})`, `null` where tags are not joined to anything. */
function tagged(tag: string, { relations }: Vocabulary): Written {
  const has = relations.find((relation) => sameName("HAS_TAG", relation.name));
  return has ? `(thing)-[:${has.name}]->(:Tag {text: ${quote(tag)}})` : null;
}

const propertyOf = (key: string, { properties }: Vocabulary) =>
  properties.find((property) => property.key === key);

/** Where the value of `key` goes: a text's between its quotes. */
const blankOf = (key: string, vocabulary: Vocabulary): string =>
  /^(text|date|list)$/.test(propertyOf(key, vocabulary)?.value ?? "") ? `'${HERE}'` : HERE;

/** `file.status = ''`, and `'' IN file.tags`, for a list is never one of its own values. */
function compare(what: string, key: string, vocabulary: Vocabulary): string {
  const blank = blankOf(key, vocabulary);
  const list = propertyOf(key, vocabulary)?.value === "list";
  return list ? `${blank} IN ${what}` : `${what} = ${blank}`;
}

/** `(file:Resource {status: ''})`, the cursor between the quotes. */
function having(key: string, offers: Offers, vocabulary: Vocabulary): Written {
  const { kinds: [kind] = [], value } = propertyOf(key, vocabulary) ?? {};
  return kind && value !== "list"
    ? `(${offers.named(kind)} {${key}: ${blankOf(key, vocabulary)}})`
    : null;
}

/** The shortest whole query about a name, for an empty field. */
function whole({ is, name }: Named, vocabulary: Vocabulary): string {
  const offers = offersAt(vocabulary, { variables: [], typed: "" });
  if (is === "relation") {
    const steps = path(name, offers, vocabulary);
    const names = [...steps.matchAll(/\((\w+):/g)].map((match) => match[1]);
    return `MATCH ${steps}\nRETURN ${names.join(", ") || "*"}`;
  }
  if (is === "tag") {
    const steps = tagged(name, vocabulary) ?? `(thing)\nWHERE ${quote(name)} IN thing.tags`;
    return `MATCH ${steps}\nRETURN thing`;
  }
  const property = is === "kind" ? undefined : propertyOf(name, vocabulary);
  const [relation] = property?.relations ?? [];
  if (relation && property?.kinds.length === 0) {
    const steps = path(relation, offers, vocabulary).replace("[:", "[link:");
    return `MATCH ${steps}\nWHERE ${compare(`link.${name}`, name, vocabulary)}\nRETURN *`;
  }
  const kind = is === "kind" ? name : property?.kinds[0];
  const node = kind ? offers.named(kind) : "thing";
  const it = node.split(":")[0];
  const where = is === "kind" ? "" : `\nWHERE ${compare(`${it}.${name}`, name, vocabulary)}`;
  // As the builder writes it, so its choices go on from here.
  return `MATCH (${node})${where}\nRETURN ${it}\nORDER BY ${it}.${nameKey(kind ?? null)}`;
}
