/**
 * A name from the drives, clicked in the list: how it is written into the query (E05-REQ-14,
 * EXPERIENCE.md › Look it up).
 *
 * Nothing a person wrote is taken away but the half of a word before the cursor that the name
 * completes. Where the cursor is in a gap the name fits, it goes there; else to the nearest part of
 * the query that takes such a name: a kind to a node without one, a relation to the end of a path, a
 * property or a tag to the condition. So a query that runs goes on running, or asks for a value.
 */
import { offersAt, propertiesOf } from "./complete";
import type { CypherVocabulary } from "./contract";
import { CLAUSE_WORDS, type Edit, edited, quote, sameName, tokens } from "./language";
import {
  type NodeShape,
  type Part,
  placeAt,
  type Shape,
  sameKind,
  shapeOf,
  type Variable,
} from "./place";
import { nameKey } from "./sentence";

export type Named = { is: "kind" | "relation" | "property" | "tag"; name: string };

/** What to write, and what is selected in the query after it. */
export interface Fitted {
  edits: Edit[];
  from: number;
  to: number;
}

type Vocabulary = CypherVocabulary;
type Offers = ReturnType<typeof offersAt>;
/** Where the cursor goes, in what is written; twice around what it selects. No name holds it. */
const HERE = "\0";

export function writeName(
  query: string,
  cursor: number,
  named: Named,
  vocabulary: Vocabulary,
): Fitted {
  if (query.trim() === "") {
    return fitted(query, [{ from: 0, to: query.length, insert: whole(named, vocabulary) }]);
  }
  const shape = shapeOf(query, vocabulary.joins);
  const edits =
    completed(query, cursor, named, shape, vocabulary) ??
    joined(query, cursor, named, shape, vocabulary);
  return fitted(query, edits);
}

/** The edits without their marks, and the place in the new query that the marks give. */
function fitted(query: string, edits: Edit[]): Fitted {
  const marked = edits.some(({ insert }) => insert.includes(HERE));
  const last = edits[edits.length - 1];
  const all = marked ? edits : [...edits.slice(0, -1), { ...last, insert: last.insert + HERE }];
  const text = edited(query, all);
  const from = text.indexOf(HERE);
  const to = text.replace(HERE, "").indexOf(HERE);
  return {
    edits: all.map((edit) => ({ ...edit, insert: edit.insert.split(HERE).join("") })),
    from,
    to: to < 0 ? from : to,
  };
}

// ── Where the cursor is ───────────────────────────────────────────────────

/** The name in the gap the cursor is in, or in place of its own first letters; `null` elsewhere. */
function completed(
  query: string,
  cursor: number,
  { is, name }: Named,
  shape: Shape,
  vocabulary: Vocabulary,
): Edit[] | null {
  const place = placeAt(query, cursor, vocabulary.joins);
  const { typed, quote: quoted, variables } = place;
  // The word being written is not yet a name of anything.
  const names = namesIn(query.slice(0, place.from)).concat(namesIn(query.slice(place.to)));
  const offers = offersAt(vocabulary, { variables, typed: "" }, names);
  const write = (insert: string | null): Edit[] | null =>
    insert === null ? null : [{ from: place.from, to: place.to, insert }];
  const after = tokens(query.slice(place.to)).find(({ type }) => type !== "comment");
  const next = after?.text ?? "";
  const word = next.toUpperCase();
  // The next part has begun, or nothing has: what is wanted here is not written yet.
  const part = /^(AND|OR|XOR)$/.test(word) || (CLAUSE_WORDS.has(word) && word !== "MATCH");
  const begun = after === undefined || (after.from > 0 && part);
  const clear = begun || /^[)\]},]$/.test(next);
  // What comes next is the very thing that would be written.
  const there = !begun && after !== undefined && after.type !== "symbol";

  if (quoted !== "") {
    const value = place.wants.find((want) => want.want === "value");
    const text = query.slice(place.from + 1, place.to).replace(/['"]$/, "");
    const tags = value?.want === "value" && (value.member || value.key === "text");
    const rest = quote(name).slice(1);
    if (is !== "tag" || !tags || text !== typed || !rest.startsWith(typed)) return null;
    const closed = place.to > cursor ? -1 : undefined;
    return [{ from: cursor, to: cursor, insert: rest.slice(typed.length, closed) }];
  }
  // In a name in backticks: it is somebody's, however little of it is before the cursor.
  if (typed === "" && place.from < cursor) return null;
  // A word that is whole is somebody's: a name the query has, a word of the language, a number.
  const label = vocabulary.kinds.find((kind) => kind.name === name)?.label ?? "";
  const starts = (text: string) =>
    text.length > typed.length && text.toLowerCase().startsWith(typed.toLowerCase());
  const half =
    typed !== "" &&
    cursor === place.to &&
    query.slice(place.from, cursor) === typed &&
    !names.includes(typed) &&
    (starts(name.replace(/^`/, "")) || (is === "kind" && starts(label)));
  if (typed !== "" && !half) {
    const all = variables.filter((variable) => variable.name === typed);
    const operand = place.wants.some((want) => want.want === "operand" && want.use === "where");
    const what = is === "property" ? keyOf(all, name, vocabulary) : null;
    // `WHERE file`: the thing is said, and what of it is not.
    if (what === null || !operand || cursor !== place.to || !begun) return null;
    const text = compare(what, name, vocabulary);
    const at = text.indexOf(what);
    const before = { from: place.from, to: place.from, insert: text.slice(0, at) };
    const behind = { from: cursor, to: cursor, insert: text.slice(at + typed.length) };
    return at > 0 ? [before, behind] : [behind];
  }

  for (const want of place.wants) {
    switch (want.want) {
      case "kind":
        if (is === "kind" && !there && fits(want.reach, name)) {
          if (!want.colon) return write(name);
          if (clear) return write(`:${name}`);
        }
        break;
      case "relation":
        if (is === "relation" && !there && next !== ":") {
          return write(want.colon ? `:${name}` : name);
        }
        break;
      case "node":
      case "inside": {
        if (!clear || (want.want === "inside" && next !== ")")) break;
        // More than a node only where its path can go on, or none has begun.
        const at = shape.parts
          .flatMap(({ nodes }) => nodes)
          .find((node) => node.from < cursor && cursor < node.to);
        const free = want.reach.length === 0 && (want.want === "node" || at?.open !== false);
        if (is === "kind" && !fits(want.reach, name)) break;
        if (is !== "kind" && !free) break;
        // In a pattern that is a condition no name can be new.
        if (want.want === "inside" && at === undefined && shape.whole) {
          return is === "kind" ? write(`:${name}`) : null;
        }
        const text = pattern({ is, name }, offers, vocabulary);
        if (text === null) break;
        return write(want.want === "node" ? text : text.slice(1, -1));
      }
      case "step": {
        const step = want.given !== "" && clear && is === "relation";
        const found = step ? offers.steps(want.from, want.given) : [];
        const one = found.find((offer) => offer.name.includes(`[:${name}]`));
        if (one) return write(one.insert);
        break;
      }
      case "key": {
        const has = is === "property" && propertiesOf(vocabulary, want.of).some(isKey(name));
        if (!has || there) break;
        if (!want.map) return write(name);
        if (next === ":") return write(name);
        return listed(name, vocabulary)
          ? null
          : write(`${name}: ${blankOf(name, vocabulary)}${clear ? "" : ", "}`);
      }
      case "value":
        if (is === "tag" && clear && want.key === "text") return write(quote(name));
        break;
      case "operand": {
        const what =
          is === "property" ? keyOf(variables, name, vocabulary) : tagOf(variables, name);
        if (what === null || (is !== "property" && is !== "tag")) break;
        if (want.use === "where" && clear) {
          return write(is === "tag" ? what : compare(what, name, vocabulary));
        }
        if (is === "property" && !there && next !== "(" && (half || clear)) {
          return write(what);
        }
        break;
      }
    }
  }
  return null;
}

const isKey = (name: string) => (property: { key: string }) => property.key === name;
const fits = (reach: readonly string[], kind: string) =>
  reach.length === 0 || reach.some((one) => sameKind(one, kind));
/** Every name in the query: a new one is none of them. */
const namesIn = (query: string) =>
  tokens(query).flatMap(({ type, text }) => (type === "word" ? [text] : []));

// ── Where it belongs ──────────────────────────────────────────────────────

/** `text` as a line, the cursor at its end when it is nowhere else in it. */
const ended = (text: string) => `${text}${text.includes(HERE) ? "" : HERE}\n`;

/** `all` from the one that holds `cursor` on: back to the first, then on to the last. */
function nearest<T extends { from: number; to: number }>(all: readonly T[], cursor: number): T[] {
  const before = all.filter(({ from }) => from <= cursor).reverse();
  return [...before, ...all.filter(({ from }) => from > cursor)];
}

function joined(
  query: string,
  cursor: number,
  named: Named,
  { parts }: Shape,
  vocabulary: Vocabulary,
): Edit[] {
  const { is, name } = named;
  const [here] = nearest(parts, cursor);
  const mine = nearest(
    parts.filter(({ branch }) => branch === (here?.branch ?? 0)),
    cursor,
  );
  const patterned = mine.filter(({ patterns }) => patterns !== null);
  const offers = offersAt(vocabulary, { variables: [], typed: "" }, namesIn(query));
  const insert = (at: number, text: string): Edit => ({ from: at, to: at, insert: text });
  // `UNION` of everything shown: a name of its own would be one column more.
  const nameless = parts.some(({ branch }) => branch > 0) && /[^(]\*\s/.test(`${query} `);
  const quiet = (text: string) => (nameless ? text.replace(/\((\w+):/g, "(:") : text);
  // A line of its own ends before a word that would run into it.
  const lined = (at: number, text: string) =>
    insert(at, /[\p{L}\p{N}_]/u.test(query[at] ?? "") ? ended(text) : text);

  if (is === "kind") {
    const node = parts
      .flatMap(({ nodes }) => nodes)
      .find((one) => one.from < cursor && cursor < one.to && one.bare !== null);
    if (node?.bare != null && fits(node.variable.kinds, name)) {
      return [insert(node.bare, `:${name}`)];
    }
  }
  if (is === "relation") {
    const relation = parts
      .flatMap(({ relations }) => relations)
      .find((one) => one.from < cursor && cursor < one.to && one.bare !== null);
    if (relation?.bare != null) return [insert(relation.bare, `:${name}`)];
    // The next step of the nearest path it can go on from.
    for (const { nodes } of patterned) {
      for (const node of nearest(
        nodes.filter(({ open }) => open),
        cursor,
      )) {
        const steps = offers.steps(node.variable.kinds);
        const step = steps.find((one) => one.name.includes(`[:${name}]`));
        if (step) return [insert(node.to, quiet(step.insert))];
      }
    }
  }
  if (is === "property" || is === "tag") {
    const shown = is === "property" ? column(query, cursor, name, parts, vocabulary) : null;
    if (shown !== null) return [shown];
    for (const part of mine) {
      if (part.where === null && part.room === null) continue;
      const all = touched(part, cursor);
      const what = is === "tag" ? tagOf(all, name) : keyOf(all, name, vocabulary);
      if (what === null) continue;
      return conditioned(part, is === "tag" ? what : compare(what, name, vocabulary), lined);
    }
    for (const { relations } of patterned) {
      const has = nearest(relations, cursor).find(
        ({ plain, types }) =>
          plain && types.length > 0 && keyOf([related(types)], name, vocabulary) !== null,
      );
      if (is === "property" && has && !listed(name, vocabulary)) {
        return [insert(has.to - 1, ` {${name}: ${blankOf(name, vocabulary)}}`)];
      }
    }
  }

  // Nothing there can take it: it is asked for beside what is there.
  const [part] = patterned;
  const text = pattern(named, offers, vocabulary);
  if (part?.patterns != null && text !== null) {
    return [insert(part.patterns, quiet(`, ${text}`))];
  }
  const line = whole(named, vocabulary, offers);
  const shows = mine.find((one) => one.is === "RETURN");
  if (part?.patterns != null) {
    // Only a condition says it: the thing first, then what of it.
    const [match, where = ""] = line.split("\n");
    const thing = `, ${match.replace(/^MATCH /, "")}`;
    const condition = where.replace(/^WHERE /, "");
    if (part.where === null) return [lined(part.patterns, `${thing}\nWHERE ${condition}`)];
    return [insert(part.patterns, thing), ...conditioned(part, condition, lined)];
  }
  if (shows !== undefined) {
    const upTo = line.slice(0, line.indexOf("\nRETURN"));
    return [insert(shows.from, ended(upTo))];
  }
  // A query that is not one yet, or that only calls: the whole question after it.
  return [insert(query.trimEnd().length, `\n${line}`)];
}

/** `, file.status` after what is shown at the cursor, where one more column changes nothing else. */
function column(
  query: string,
  cursor: number,
  name: string,
  parts: readonly Part[],
  vocabulary: Vocabulary,
): Edit | null {
  const part = parts.find(({ is, from, to }) => is === "RETURN" && from <= cursor && cursor <= to);
  const item = part?.items.find(({ from, to }) => from <= cursor && cursor <= to);
  const what = part && keyOf(part.variables, name, vocabulary);
  if (part === undefined || item === undefined || what == null) return null;
  if (part.counts || parts.some(({ branch }) => branch > 0)) return null;
  const shown = part.items.some(({ from, to }) => query.slice(from, to) === what);
  return shown ? null : { from: item.to, to: item.to, insert: `, ${what}` };
}

/** `condition` beside what `part` asks already, which stays one thing when an `OR` parts it. */
function conditioned(
  part: Part,
  condition: string,
  lined: (at: number, text: string) => Edit,
): Edit[] {
  if (part.where === null) return [lined(part.room ?? part.to, `\nWHERE ${condition}`)];
  const { from, to, either } = part.where;
  if (!either) return [lined(to, `\n  AND ${condition}`)];
  return [{ from, to: from, insert: "(" }, lined(to, `)\n  AND ${condition}`)];
}

/** What a condition of `part` can be about, the thing the cursor is in first. */
function touched({ nodes, variables }: Part, cursor: number): Variable[] {
  const at = nodes.find((node: NodeShape) => node.from <= cursor && cursor <= node.to);
  const first = variables.filter(({ name }) => name !== "" && name === at?.variable.name);
  return [...first, ...variables];
}

const related = (kinds: string[]): Variable => ({ name: "", of: "relation", kinds });

const keyOf = (
  variables: readonly Variable[],
  key: string,
  vocabulary: Vocabulary,
): string | null => {
  const has = variables.find(
    (variable) =>
      (variable.of === "node" || variable.of === "relation") &&
      propertiesOf(vocabulary, variable).some(isKey(key)),
  );
  return has ? `${has.name}.${key}` : null;
};

const tagOf = (variables: readonly Variable[], tag: string): string | null => {
  const thing = variables.find(
    ({ of, kinds }) => of === "node" && !kinds.some((kind) => sameKind(kind, "Tag")),
  );
  return thing ? `${quote(tag)} IN ${thing.name}.tags` : null;
};

// ── As it is written ──────────────────────────────────────────────────────

/** A name as a pattern of its own; `null` for what only a condition can say. */
function pattern({ is, name }: Named, offers: Offers, vocabulary: Vocabulary): string | null {
  if (is === "kind") return `(${offers.named(name)})`;
  if (is === "relation") return path(name, offers, vocabulary);
  if (is === "tag") return tagged(name, vocabulary, offers);
  const { kinds: [kind] = [], relations: [relation] = [] } = propertyOf(name, vocabulary) ?? {};
  if (listed(name, vocabulary)) return null;
  const map = ` {${name}: ${blankOf(name, vocabulary)}}`;
  if (kind) return `(${offers.named(kind)}${map})`;
  return relation ? path(relation, offers, vocabulary).replace("]->", `${map}]->`) : null;
}

/** `(folder:Collection)-[:contains]->(file:Resource)`, the way the relation joins most. */
function path(relation: string, offers: Offers, { joins }: Vocabulary): string {
  const most = joins
    .filter((join) => join.relation === relation)
    .sort((a, b) => b.count - a.count)[0];
  if (most === undefined) return `()-[:${relation}]->()`;
  const [from, to] = offers.pair(most.from, most.to);
  return `(${from})-[:${relation}]->(${to})`;
}

/** `(thing)-[:HAS_TAG]->(:Tag {text: 'work'})`, `null` where tags are not joined to anything. */
function tagged(tag: string, { relations }: Vocabulary, offers: Offers): string | null {
  const has = relations.find((relation) => sameName("HAS_TAG", relation.name));
  return has ? `(${offers.fresh("thing")})-[:${has.name}]->(:Tag {text: ${quote(tag)}})` : null;
}

const propertyOf = (key: string, { properties }: Vocabulary) => properties.find(isKey(key));
/** A list or a map: never one of its own values. */
const listed = (key: string, vocabulary: Vocabulary) =>
  /^(list|map)$/.test(propertyOf(key, vocabulary)?.value ?? "");

/** The value to put over: a query with one runs, and typing takes its place. */
function blankOf(key: string, vocabulary: Vocabulary): string {
  const value = propertyOf(key, vocabulary)?.value;
  if (value === "number") return `${HERE}0${HERE}`;
  return value === "boolean" ? `${HERE}true${HERE}` : `'${HERE}'`;
}

/** `file.status = ''`; `'' IN file.tags`; a map can only be there or not. */
function compare(what: string, key: string, vocabulary: Vocabulary): string {
  const value = propertyOf(key, vocabulary)?.value;
  if (value === "map") return `${what} IS NOT NULL`;
  const blank = blankOf(key, vocabulary);
  return value === "list" ? `${blank} IN ${what}` : `${what} = ${blank}`;
}

/** The shortest whole query about a name, for an empty field. */
function whole(
  named: Named,
  vocabulary: Vocabulary,
  offers = offersAt(vocabulary, { variables: [], typed: "" }),
): string {
  const { is, name } = named;
  if (is === "relation") {
    const steps = path(name, offers, vocabulary);
    const names = [...steps.matchAll(/\((\w+):/g)].map((match) => match[1]);
    return `MATCH ${steps}\nRETURN ${names.join(", ") || "*"}`;
  }
  const thing = offers.fresh("thing");
  if (is === "tag") {
    const steps =
      tagged(name, vocabulary, offers) ?? `(${thing})\nWHERE ${quote(name)} IN ${thing}.tags`;
    return `MATCH ${steps}\nRETURN ${thing}`;
  }
  const property = is === "kind" ? undefined : propertyOf(name, vocabulary);
  const [relation] = property?.relations ?? [];
  if (relation && property?.kinds.length === 0) {
    const link = offers.fresh("link");
    const steps = path(relation, offers, vocabulary).replace("[:", `[${link}:`);
    return `MATCH ${steps}\nWHERE ${compare(`${link}.${name}`, name, vocabulary)}\nRETURN *`;
  }
  const kind = is === "kind" ? name : property?.kinds[0];
  const node = kind ? offers.named(kind) : thing;
  const it = node.split(":")[0];
  const where = is === "kind" ? "" : `\nWHERE ${compare(`${it}.${name}`, name, vocabulary)}`;
  // As the builder writes it, so its choices go on from here.
  return `MATCH (${node})${where}\nRETURN ${it}\nORDER BY ${it}.${nameKey(kind ?? null)}`;
}
