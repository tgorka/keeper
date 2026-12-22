/**
 * The builder's sentence (E05-REQ-14) and the query it is: `Find folders that contain files where
 * name contains Harbor, show how many of each`.
 *
 * {@link fromQuery} reads back only what {@link toQuery} writes, token for token, so a query a
 * person wrote or changed by hand is never taken for one of the builder's and never written over.
 */
import { kindLabel, plural, propertiesOf } from "./complete";
import type { CypherVocabulary } from "./contract";
import {
  isKeyword,
  plainName,
  quote,
  sameName,
  type Token,
  tokens,
  unquote,
  variableFor,
} from "./language";
import { joined, sameKind } from "./place";

export interface Step {
  relation: string;
  way: "out" | "in";
  /** `null` is anything. */
  kind: string | null;
}

export type Comparison =
  | "is"
  | "not"
  | "has"
  | "starts"
  | "ends"
  | "more"
  | "less"
  | "holds"
  | "lacks"
  | "set"
  | "unset";

export interface Condition {
  /** Whose: 0 what is found, 1 what the first step leads to, and so on. */
  of: number;
  key: string;
  is: Comparison;
  /** As it is read, without quotes; one that is empty and needed is not written yet. */
  value: string;
}

export type Show = "them" | "many" | "each" | "folder";
export type Order = "name" | "newest" | "oldest" | "most" | "fewest";

export interface Sentence {
  find: string | null;
  steps: Step[];
  where: Condition[];
  show: Show;
  order: Order;
  most: number | null;
}

export const MOST_STEPS = 3;
export const MOST_CONDITIONS = 4;

/** How a sentence starts: them all, by name. */
export function find(kind: string | null): Sentence {
  return { find: kind, steps: [], where: [], ...showing("them") };
}

/** What is shown, with the order and the most that suit it. */
export function showing(show: Show): Pick<Sentence, "show" | "order" | "most"> {
  return show === "each" ? { show, order: "most", most: 25 } : { show, order: "name", most: null };
}

// ── In words ──────────────────────────────────────────────────────────────

const VERBS: [string, string, string][] = [
  ["contains", "contain", "are in"],
  ["links_to", "link to", "are linked from"],
  ["HAS_TAG", "have the tag", "are the tag of"],
];

/** A relation between two plurals: `contain`, `are in`, `mention`. */
export function verb(vocabulary: CypherVocabulary, { relation, way }: Omit<Step, "kind">): string {
  const known = VERBS.find(([name]) => sameName(name, relation));
  if (known) return way === "out" ? known[1] : known[2];
  const label =
    vocabulary.relations.find(({ name }) => sameName(relation, name))?.label ?? plainName(relation);
  if (way === "in") return `have “${label}” from`;
  const [first, ...rest] = label.split(" ");
  const many = { is: "are", has: "have", was: "were" }[first] ?? first.replace(/([^s])s$/, "$1");
  return many === first ? `have “${label}” to` : [many, ...rest].join(" ");
}

export const kindsInWords = (vocabulary: CypherVocabulary, kind: string | null) =>
  kind === null ? "things" : plural(kindLabel(vocabulary, kind));

export interface Field {
  key: string;
  label: string;
  value: string;
}

const NAME: Field = { key: "name", label: "name", value: "text" };
/** A tag's name is its text; everything else has its title as `name`. */
export const nameKey = (kind: string | null) =>
  kind !== null && sameKind(kind, "Tag") ? "text" : "name";
/** Said by `name`, by what is found, or by nobody. */
const LEFT_OUT = new Set(["id", "kind", "name", "title", "text"]);

/** What a condition can ask of a thing of `kind`, its name first. */
export function fieldsOf(vocabulary: CypherVocabulary, kind: string | null): Field[] {
  const having = propertiesOf(vocabulary, { of: "node", kinds: kind === null ? [] : [kind] });
  return [
    { ...NAME, key: nameKey(kind) },
    ...having
      .filter(({ key }) => !LEFT_OUT.has(key.toLowerCase()))
      .map(({ key }) => fieldOf(vocabulary, key)),
  ];
}

/** The field of that very key: `description` is not `okf:description`, and is not called so. */
function fieldOf({ properties }: CypherVocabulary, key: string): Field {
  if (key === "name" || key === "text") return { ...NAME, key };
  const found = properties.find((property) => property.key === key);
  const alike = properties.filter(({ label }) => label === found?.label).length > 1;
  const label = found === undefined || alike ? plainName(key) : found.label;
  return { key, label, value: found?.value ?? "text" };
}

/** The comparisons that fit a field, each in words. */
export function comparisonsFor(value: string): [Comparison, string][] {
  const set: [Comparison, string][] = [
    ["set", "is set"],
    ["unset", "is not set"],
  ];
  switch (value) {
    case "number":
      return [
        ["is", "is"],
        ["not", "is not"],
        ["more", "is more than"],
        ["less", "is less than"],
        ...set,
      ];
    case "date":
      return [["more", "is after"], ["less", "is before"], ["starts", "starts with"], ...set];
    case "boolean":
      return [["is", "is"], ...set];
    case "map":
      return set;
    case "list":
      return [["holds", "include"], ["lacks", "do not include"], ...set];
    default:
      return [
        ["has", "contains"],
        ["is", "is"],
        ["starts", "starts with"],
        ["ends", "ends with"],
        ["not", "is not"],
        ...set,
      ];
  }
}

export const needsValue = (is: Comparison) => is !== "set" && is !== "unset";
const isWhole = (condition: Condition) =>
  !needsValue(condition.is) || condition.value.trim() !== "";

/** The kind at each place of the sentence: what is found, then where each step leads. */
export const kindsOf = ({ find, steps }: Sentence) => [find, ...steps.map(({ kind }) => kind)];

/** Whose field: nobody's while one thing alone can have it, else `folder `, `other file `. */
export function whose(sentence: Sentence, of: number, vocabulary: CypherVocabulary): string {
  if (sentence.steps.length === 0) return "";
  const labels = kindsOf(sentence).map((kind) =>
    kind === null ? "thing" : kindLabel(vocabulary, kind),
  );
  const before = labels.slice(0, of).filter((label) => label === labels[of]).length;
  return `${["", "other ", "third "][before] ?? "last "}${labels[of]} `;
}

export const SHOWS: Record<Show, string> = {
  them: "them",
  many: "how many",
  each: "how many of each",
  folder: "them and their folder",
};

export const ORDERS: Record<Order, string> = {
  name: "by name",
  newest: "newest first",
  oldest: "oldest first",
  most: "most first",
  fewest: "fewest first",
};

/** The orders that fit: by date only where what is found has one. */
export function ordersFor(
  { find, show }: Pick<Sentence, "find" | "show">,
  vocabulary: CypherVocabulary,
): Order[] {
  if (show === "each") return ["most", "fewest", "name"];
  const dated = fieldsOf(vocabulary, find).some(({ key }) => key === "date");
  return dated ? ["name", "newest", "oldest"] : ["name"];
}

/** The sentence as a title: `Folders that contain files, name contains “Harbor”, how many of each`. */
export function inWords(sentence: Sentence, vocabulary: CypherVocabulary): string {
  const words = [
    kindsInWords(vocabulary, sentence.find),
    ...sentence.steps.map(
      (step) => `that ${verb(vocabulary, step)} ${kindsInWords(vocabulary, step.kind)}`,
    ),
  ].join(" ");
  const where = sentence.where.filter(isWhole).map((condition) => {
    const field = fieldOf(vocabulary, condition.key);
    const said = comparisonsFor(field.value).find(([is]) => is === condition.is)?.[1] ?? "is";
    const name = whose(sentence, condition.of, vocabulary);
    return `${name}${field.label} ${said}${needsValue(condition.is) ? ` “${condition.value}”` : ""}`;
  });
  const said =
    words +
    (where.length > 0 ? ` where ${where.join(" and ")}` : "") +
    (sentence.show === "them" ? "" : `, ${SHOWS[sentence.show]}`);
  return said[0].toUpperCase() + said.slice(1);
}

// ── As a query ────────────────────────────────────────────────────────────

const ownName = (vocabulary: CypherVocabulary, kind: string | null) =>
  variableFor(kind === null ? "thing" : kindLabel(vocabulary, kind), new Set());

/** `folder`, `file`, `other`: a name a place, that reads like the sentence. */
function variablesOf(sentence: Sentence, vocabulary: CypherVocabulary): string[] {
  const taken = new Set<string>();
  return kindsOf(sentence).map((kind) => {
    const own = ownName(vocabulary, kind);
    const name =
      [own, "other", "another"].find((name) => !taken.has(name)) ?? variableFor(own, taken);
    taken.add(name);
    return name;
  });
}

const SIGNS: Partial<Record<Comparison, string>> = {
  is: "=",
  not: "<>",
  more: ">",
  less: "<",
  has: "CONTAINS",
  starts: "STARTS WITH",
  ends: "ENDS WITH",
};

function writeCondition(variable: string, condition: Condition, field: Field): string {
  const { is } = condition;
  const what = `${variable}.${field.key}`;
  if (is === "set") return `${what} IS NOT NULL`;
  if (is === "unset") return `${what} IS NULL`;
  const text = condition.value.trim();
  const plain =
    (field.value === "number" && /^-?\d+(\.\d+)?$/.test(text)) ||
    (field.value === "boolean" && /^(true|false)$/.test(text));
  const value = plain ? text : quote(text);
  if (is === "holds") return `${value} IN ${what}`;
  if (is === "lacks") return `NOT ${value} IN ${what}`;
  // A person who asks for a part of a word does not mean its capitals.
  const parts = (is === "has" || is === "starts" || is === "ends") && field.value === "text";
  return parts
    ? `toLower(${what}) ${SIGNS[is]} toLower(${value})`
    : `${what} ${SIGNS[is]} ${value}`;
}

const DATED: Condition = { of: 0, key: "date", is: "set", value: "" };
const byDate = (order: Order) => order === "newest" || order === "oldest";
const isDated = (condition: Condition) =>
  condition.of === 0 && condition.is === "set" && condition.key === "date";

export function toQuery(sentence: Sentence, vocabulary: CypherVocabulary): string {
  const { steps, show, order, most } = sentence;
  const names = variablesOf(sentence, vocabulary);
  const kinds = kindsOf(sentence);
  const node = (at: number) => `(${names[at]}${kinds[at] === null ? "" : `:${kinds[at]}`})`;
  const path = steps.map(({ relation, way }, at) =>
    way === "out" ? `-[:${relation}]->${node(at + 1)}` : `<-[:${relation}]-${node(at + 1)}`,
  );
  const lines = [`MATCH ${node(0)}${path.join("")}`];
  const where = sentence.where.filter(isWhole);
  // What has no date would stand before the newest.
  if (show !== "many" && byDate(order) && !where.some(isDated)) where.push(DATED);
  where.forEach((condition, at) => {
    const written = writeCondition(
      names[condition.of],
      condition,
      fieldOf(vocabulary, condition.key),
    );
    lines.push(`${at === 0 ? "WHERE" : "  AND"} ${written}`);
  });
  const [it] = names;
  const once = steps.length > 0 ? "DISTINCT " : "";
  const last = names.length - 1;
  const counted = plural(ownName(vocabulary, kinds[show === "each" ? last : 0]));
  if (show === "many") return [...lines, `RETURN count(${once}${it}) AS ${counted}`].join("\n");
  if (show === "folder") {
    const holder = names.includes("folder") ? "parent" : "folder";
    const contains = vocabulary.relations.find(({ name }) => sameName("contains", name))?.name;
    lines.push(`OPTIONAL MATCH (${holder}:Collection)-[:${contains ?? "contains"}]->(${it})`);
    lines.push(`RETURN ${once}${it}, ${holder}`);
  } else if (show === "each") {
    const each = `${steps.length > 1 ? "DISTINCT " : ""}${names[last]}`;
    lines.push(`RETURN ${it}, count(${each}) AS ${counted}`);
  } else {
    lines.push(`RETURN ${once}${it}`);
  }
  const by = byDate(order)
    ? `${it}.date`
    : order === "name"
      ? `${it}.${nameKey(sentence.find)}`
      : counted;
  lines.push(`ORDER BY ${by}${order === "newest" || order === "most" ? " DESC" : ""}`);
  if (most !== null) lines.push(`LIMIT ${most}`);
  return lines.join("\n");
}

// ── And back ──────────────────────────────────────────────────────────────

/** The query without what does not change it: spaces, and the case of the language's words. */
function essence(all: readonly Token[]): string {
  return all
    .map((token, at) => (isKeyword(all, at) ? token.text.toUpperCase() : token.text))
    .join(" ");
}

/**
 * The sentence `query` is, when {@link toQuery} would write it and the builder's own choices say it
 * all; `null` for anything else. A `:Folder` or a `<>` between dates runs, and is somebody's own:
 * the builder would have to put another word for it.
 */
export function fromQuery(query: string, vocabulary: CypherVocabulary): Sentence | null {
  const all = tokens(query);
  const read = readSentence(all);
  if (read === null || !canSay(read, vocabulary)) return null;
  return essence(tokens(toQuery(read, vocabulary))) === essence(all) ? read : null;
}

function canSay(sentence: Sentence, vocabulary: CypherVocabulary): boolean {
  const { find, where } = sentence;
  if (find !== null && !vocabulary.kinds.some(({ name }) => name === find)) return false;
  if (JSON.stringify(fitted(sentence, vocabulary)) !== JSON.stringify(sentence)) return false;
  return where.every(({ key, is }) =>
    comparisonsFor(fieldOf(vocabulary, key).value).some(([one]) => one === is),
  );
}

/** Whether `query` is written as {@link toQuery} would write `sentence`. */
export function isQueryOf(
  sentence: Sentence,
  query: string,
  vocabulary: CypherVocabulary,
): boolean {
  return essence(tokens(toQuery(sentence, vocabulary))) === essence(tokens(query));
}

/** A first reading, right for what the builder writes; {@link fromQuery} checks it. */
function readSentence(all: readonly Token[]): Sentence | null {
  let at = 0;
  const eat = (...texts: string[]) => {
    const there = texts.every((text, i) => all[at + i]?.text.toUpperCase() === text.toUpperCase());
    if (there) at += texts.length;
    return there;
  };
  const next = () => all[at++]?.text ?? "";
  const names: string[] = [];
  const node = (): string | null => {
    if (!eat("(")) return null;
    names.push(next());
    const kind = eat(":") ? next() : null;
    return eat(")") ? kind : null;
  };
  if (!eat("MATCH")) return null;
  const sentence = find(node());
  while (all[at]?.text === "-" || all[at]?.text === "<") {
    const back = eat("<", "-", "[", ":");
    if (!back && !eat("-", "[", ":")) return null;
    const relation = next();
    if (!eat("]", "-") || (!back && !eat(">"))) return null;
    sentence.steps.push({ relation, way: back ? "in" : "out", kind: node() });
  }
  if (eat("WHERE")) {
    do {
      const condition = readCondition(all, at, names);
      if (condition === null) return null;
      sentence.where.push(condition.condition);
      at = condition.to;
    } while (eat("AND"));
  }
  const holder = eat("OPTIONAL", "MATCH");
  if (holder) while (at < all.length && all[at].text.toUpperCase() !== "RETURN") at += 1;
  if (!eat("RETURN")) return null;
  const many = all[at]?.text === "count";
  const rest = all.slice(at).map(({ text }) => text);
  Object.assign(
    sentence,
    showing(holder ? "folder" : many ? "many" : rest.includes("count") ? "each" : "them"),
  );
  const order = rest.findIndex((text) => text.toUpperCase() === "ORDER");
  if (order >= 0) {
    const down =
      rest[order + 3]?.toUpperCase() === "DESC" || rest[order + 5]?.toUpperCase() === "DESC";
    const by = rest[order + 3] === "." ? rest[order + 4] : "";
    sentence.order =
      by === "name" || by === "text"
        ? "name"
        : by === "date"
          ? down
            ? "newest"
            : "oldest"
          : down
            ? "most"
            : "fewest";
  }
  if (byDate(sentence.order)) {
    const last = sentence.where[sentence.where.length - 1];
    if (last && isDated(last)) sentence.where.pop();
  }
  const limit = rest.findIndex((text) => text.toUpperCase() === "LIMIT");
  sentence.most = limit >= 0 ? Number(rest[limit + 1]) : null;
  return sentence;
}

function readCondition(
  all: readonly Token[],
  start: number,
  names: readonly string[],
): { condition: Condition; to: number } | null {
  let end = start;
  while (end < all.length && !/^(AND|RETURN|OPTIONAL)$/i.test(all[end].text)) end += 1;
  const written = all.slice(start, end).filter(({ text }) => !/^(toLower|\(|\))$/.test(text));
  const list = written.findIndex(({ text }) => text.toUpperCase() === "IN");
  const not = written[0]?.text.toUpperCase() === "NOT";
  const what = list >= 0 ? written.slice(list + 1) : written;
  const of = names.indexOf(what[0]?.text ?? "");
  const key = what[2]?.text;
  if (of < 0 || what[1]?.text !== "." || key === undefined) return null;
  const done = (is: Comparison, value: string) => ({ condition: { of, key, is, value }, to: end });
  const text = (tokens: readonly Token[]) => unquote(tokens.map((token) => token.text).join(""));
  if (list >= 0) return done(not ? "lacks" : "holds", text(written.slice(not ? 1 : 0, list)));
  const sign = what[3]?.text.toUpperCase();
  if (sign === "IS") return done(what.length === 6 ? "set" : "unset", "");
  const words = sign === "STARTS" || sign === "ENDS" ? 2 : 1;
  const is = (Object.keys(SIGNS) as Comparison[]).find((one) => SIGNS[one]?.split(" ")[0] === sign);
  return is === undefined ? null : done(is, text(what.slice(3 + words)));
}

// ── Choices ───────────────────────────────────────────────────────────────

/** The steps the drives have from things of `kind`, most used first. */
export function stepsFrom(vocabulary: CypherVocabulary, kind: string | null): Omit<Step, "kind">[] {
  const near = kind === null ? [] : [kind];
  return (["out", "in"] as const).flatMap((way) =>
    vocabulary.relations
      .filter(({ name }) => joined(vocabulary.joins, near, [name], way).length > 0)
      .map(({ name }) => ({ relation: name, way })),
  );
}

/** What a step from `kind` can lead to. */
export function leadsTo(
  vocabulary: CypherVocabulary,
  kind: string | null,
  { relation, way }: Omit<Step, "kind">,
): string[] {
  const reach = joined(vocabulary.joins, kind === null ? [] : [kind], [relation], way);
  return vocabulary.kinds
    .map(({ name }) => name)
    .filter((name) => reach.some((r) => sameKind(r, name)));
}

/**
 * The sentence after a choice, with what no longer fits put right: a step the new kind has not, a
 * condition on a field that is gone, a count of nothing.
 */
export function fitted(sentence: Sentence, vocabulary: CypherVocabulary): Sentence {
  const steps: Step[] = [];
  let from = sentence.find;
  for (const step of sentence.steps) {
    const can = stepsFrom(vocabulary, from);
    const same =
      can.find((one) => one.relation === step.relation && one.way === step.way) ?? can[0];
    if (same === undefined) break;
    const reach = leadsTo(vocabulary, from, same);
    const kind = step.kind === null || reach.includes(step.kind) ? step.kind : (reach[0] ?? null);
    steps.push({ ...same, kind });
    from = kind;
  }
  const kinds = [sentence.find, ...steps.map(({ kind }) => kind)];
  const where = sentence.where.filter(
    ({ of, key }) =>
      of < kinds.length && fieldsOf(vocabulary, kinds[of]).some((field) => key === field.key),
  );
  const show = sentence.show === "each" && steps.length === 0 ? "them" : sentence.show;
  const fits =
    show === sentence.show && ordersFor({ ...sentence, show }, vocabulary).includes(sentence.order);
  return { ...sentence, steps, where, ...(fits ? {} : showing(show)) };
}
