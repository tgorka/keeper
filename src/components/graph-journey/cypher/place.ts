/**
 * What may stand at a place in a query, half-written or whole: a reader of openCypher's reading
 * clauses that stops at the cursor and says what it would have read next. Completion and the names
 * a person clicks both ask it, so neither offers what cannot follow.
 *
 * It is not a check: a mistake before the cursor loses only the rest of its own clause.
 */
import type { CypherVocabulary } from "./contract";
import { CLAUSE_WORDS, type Edit, sameName, type Token, tokens } from "./language";

/** A name the query has bound before the cursor. */
export interface Variable {
  name: string;
  of: "node" | "relation" | "path" | "value";
  /** The kinds a node, the types a relation can be; empty when nothing says. */
  kinds: string[];
}

/** Which way a step goes from what is on its left. */
export type Way = "out" | "in" | "both";

export type Want =
  /** Words of the language. */
  | { want: "words"; words: readonly string[] }
  /** A node: `node` whole, `inside` after its `(`; `reach` is what the relation leads to. */
  | { want: "node" | "inside"; reach: string[] }
  | { want: "kind"; reach: string[]; colon: boolean }
  /** A relation's type, from what is on its left to what is on its right. */
  | { want: "relation"; from: string[]; to: string[]; way: Way; colon: boolean }
  /** A step from a node, or the rest of one: `given` of it is written. */
  | { want: "step"; from: string[]; given: "" | "-" | "<" | "<-" }
  | { want: "tail"; reach: Record<"in" | "out", string[]>; given: "]" | "]-"; back: boolean }
  /** A property's key: after `.`, or in a `{map}`. */
  | { want: "key"; of: Variable; map: boolean; used: string[] }
  /** A value to compare `key` of `of` with, or one that is a `member` of the list it is. */
  | { want: "value"; of: Variable | null; key: string; member: boolean }
  | { want: "operand"; use: Use }
  | { want: "operator"; key: string | null; of: Variable | null }
  | { want: "procedure"; from: number }
  | { want: "yield"; procedure: string }
  | { want: "most" };

/** What an expression is for: it decides which functions fit and what may come after. */
export type Use = "where" | "show" | "order" | "value";

export interface Place {
  /** What is being written there: a word, a name or a string, whole. */
  from: number;
  to: number;
  /** What of it is before the cursor, without its quote. */
  typed: string;
  /** `'` or `"` when the cursor is in a string. */
  quote: string;
  /** Best first; what is possible and seldom meant comes last. */
  wants: Want[];
  variables: Variable[];
}

/** A node of a pattern, whole: from its `(` to after its `)`. */
export interface NodeShape {
  from: number;
  to: number;
  variable: Variable;
  /** Where a kind goes, when it has none: after its name, or after the `(`. */
  bare: number | null;
  /** A step can follow it: it ends its path, and the path may have more steps. */
  open: boolean;
}

/** A relation in brackets, from its `[` to after its `]`. */
export interface RelationShape {
  from: number;
  to: number;
  types: string[];
  /** Where a type goes, when it has none. */
  bare: number | null;
  /** It takes a `{map}`: it has none, and is one step long. */
  plain: boolean;
}

/** One part of a query as it is written, from its first word to its last. */
export interface Part {
  is: string;
  from: number;
  to: number;
  /** Which of the queries that `UNION` joins it is in. */
  branch: number;
  /** Of a `MATCH`: where its patterns end, and what they hold. */
  patterns: number | null;
  nodes: NodeShape[];
  relations: RelationShape[];
  /** Its condition, `either` when an `OR` parts it; or where one can be written. */
  where: { from: number; to: number; either: boolean } | null;
  room: number | null;
  /** What a `RETURN` shows, one by one, and whether it counts or collects. */
  items: { from: number; to: number }[];
  counts: boolean;
  /** The names a condition there can use. */
  variables: Variable[];
}

/** A whole query, part by part; what cannot be read is left out, and `whole` is then false. */
export interface Shape {
  parts: Part[];
  whole: boolean;
}

const START = ["MATCH", "OPTIONAL MATCH", "CALL", "UNWIND", "WITH", "RETURN"];
const NEXT = ["RETURN", "WITH", "MATCH", "OPTIONAL MATCH", "UNWIND", "CALL"];
const END = ["UNION", "UNION ALL"];

/** The cursor is reached where something must come. */
const STOP = new Error("the cursor");
/** What is written cannot be read. */
const LOST = new Error("not Cypher");
/** Brackets in brackets past what anybody writes: no answer is better than no stack. */
const DEEP = new Error("too deep");
const DEEPEST = 200;

/** `Folder` and `File` are other names of two kinds (JS/AD-4). */
const ALIASES: Record<string, string> = { folder: "Collection", file: "Resource" };
const kindOf = (kind: string) => ALIASES[kind.toLowerCase()] ?? kind;

export function sameKind(written: string, known: string): boolean {
  return sameName(kindOf(written), kindOf(known));
}

/** The kinds a relation of `types` joins to `kinds`; every one with `kinds` or `types` empty. */
export function joined(
  joins: CypherVocabulary["joins"],
  kinds: readonly string[],
  types: readonly string[],
  way: Way,
): string[] {
  const found = new Set<string>();
  const add = (near: string, far: string) => {
    if (kinds.length === 0 || kinds.some((kind) => sameKind(kind, near))) found.add(far);
  };
  // A type of that very name is meant before one whose name only ends so.
  const exact = joins.some(({ relation }) => types.includes(relation));
  const fits = (relation: string) =>
    types.some((type) => (exact ? type === relation : sameName(type, relation)));
  for (const join of joins) {
    if (types.length > 0 && !fits(join.relation)) continue;
    if (way !== "in") add(join.from, join.to);
    if (way !== "out") add(join.to, join.from);
  }
  return [...found];
}

interface Operand {
  of: Variable | null;
  key: string | null;
  /** The variable alone, nothing done to it. */
  bare: boolean;
}

const NOTHING: Operand = { of: null, key: null, bare: false };
const COMPARISONS = ["=", "<>", "<=", ">=", "<", ">", "=~"];
/** Functions that change a text's letters only: what they are given is still that property. */
const LETTERS = new Set(["tolower", "toupper", "trim", "ltrim", "rtrim"]);
/** Functions that walk a list with a variable of their own. */
const WALKS = new Set(["all", "any", "none", "single"]);
/** Functions that make one value of many rows: beside one, only what is shown can be ordered by. */
const COUNTS = new Set(
  "count collect sum avg min max stdev stdevp percentilecont percentiledisc".split(" "),
);

/**
 * Read `list`, what is before the cursor without the word being written, and say what comes next.
 * `rest` is the text after that word. Written as functions, not a class: it is the panel's largest
 * part, and their names are the build's to shorten.
 */
function read(
  list: readonly Token[],
  rest: string,
  joins: CypherVocabulary["joins"],
): { wants: Want[]; variables: Variable[]; shape: Shape } {
  let pos = 0;
  let depth = 0;
  let whole = true;
  let branch = 0;
  /** Whether the expression last read has an `OR` at its top, and whether it counts. */
  let either = false;
  let counts = false;
  const parts: Part[] = [];
  const wants: Want[] = [];
  const later: Want[] = [];
  let scope = new Map<string, Variable>();

  // ── Tokens ──────────────────────────────────────────────────────────────

  function ended(): boolean {
    return pos >= list.length;
  }

  function ask(want: Want, seldom = false): void {
    if (ended()) (seldom ? later : wants).push(want);
  }

  function askWords(words: readonly string[], seldom = false): void {
    ask({ want: "words", words }, seldom);
  }

  function need(): never {
    throw ended() ? STOP : LOST;
  }

  function peek(ahead = 0): string | undefined {
    const token = list[pos + ahead];
    return token?.type === "string" ? undefined : token?.text;
  }

  function take(text: string): boolean {
    if (peek() !== text) return false;
    pos += 1;
    return true;
  }

  /** One of `word`, `two words`, …; with only some of its words there, the rest is wanted. */
  function keyword(...choices: string[]): string | null {
    const more: string[] = [];
    for (const choice of choices) {
      const words = choice.split(" ");
      const there = words.findIndex((word, i) => peek(i)?.toUpperCase() !== word);
      if (there === -1) {
        pos += words.length;
        return choice;
      }
      if (there > 0 && pos + there >= list.length) more.push(words.slice(there).join(" "));
    }
    if (more.length === 0) return null;
    pos = list.length;
    askWords(more);
    throw STOP;
  }

  function takeName(): string | null {
    const token = list[pos];
    if (token?.type !== "word" && token?.type !== "name") return null;
    pos += 1;
    return token.text;
  }

  /** Where what is read so far ends, and where what comes next begins. */
  const end = () => list[pos - 1]?.to ?? 0;
  const next = () => list[pos]?.from ?? end();

  function bind(name: string, of: Variable["of"], kinds: string[] = []): Variable {
    const known = scope.get(name);
    if (known !== undefined && known.of === of) return known;
    const variable = { name, of, kinds };
    scope.set(name, variable);
    return variable;
  }

  // ── Clauses ─────────────────────────────────────────────────────────────

  function clauses(): void {
    let follow: readonly string[] = START;
    while (true) {
      const start = pos;
      depth = 0;
      try {
        askWords(follow);
        if (ended()) break;
        follow = clause();
      } catch (error) {
        whole = false;
        if (error === STOP) break;
        if (error !== LOST) throw error;
        // The next part starts after what could not be read, were it only one word of it.
        if (pos === start) pos += 1;
        while (!ended() && !CLAUSE_WORDS.has(peek()?.toUpperCase() ?? "")) pos += 1;
        if (ended()) break;
        follow = [];
      }
    }
  }

  /** Note a part from its first word, `at`, once it is read; `more` is what else it has. */
  function part(is: string, at: number, more: Partial<Part>): Part {
    const made: Part = {
      is,
      from: list[at].from,
      to: end(),
      branch,
      patterns: null,
      nodes: [],
      relations: [],
      where: null,
      room: null,
      items: [],
      counts: false,
      variables: [...scope.values()],
      ...more,
    };
    parts.push(made);
    return made;
  }

  /** The `WHERE` of `of` and its condition, where there is one or could be. */
  function condition(of: Part): void {
    askWords(["WHERE"]);
    if (keyword("WHERE")) {
      const from = next();
      expression("where");
      of.where = { from, to: end(), either };
    } else of.room = end();
    of.to = end();
  }

  function clause(): readonly string[] {
    const at = pos;
    if (keyword("OPTIONAL MATCH", "MATCH")) {
      // Noted first: what can be read of it holds the nodes a name can go to.
      const made = part("MATCH", at, {});
      patterns(made.nodes, made.relations);
      made.patterns = end();
      made.variables = [...scope.values()];
      condition(made);
      return NEXT;
    }
    if (keyword("UNWIND")) {
      expression("value");
      askWords(["AS"]);
      if (!keyword("AS")) need();
      bind(takeName() ?? need(), "value");
      part("UNWIND", at, {});
      return NEXT;
    }
    if (keyword("CALL")) return call(at);
    if (keyword("RETURN")) {
      const { shown, items, only } = projection();
      part("RETURN", at, { items, counts });
      // The names it gives come first, for they are why it is ordered.
      const fresh = shown.filter((one) => !scope.has(one.name));
      const known = only ? shown : [...scope.values()];
      scope = new Map([...fresh, ...known].map((one) => [one.name, one]));
      order();
      return END;
    }
    if (keyword("WITH")) {
      const { shown, only } = projection();
      const taken = new Map(shown.map((one) => [one.name, one]));
      scope = only ? taken : new Map([...taken, ...scope]);
      order();
      scope = taken;
      condition(part("WITH", at, {}));
      return NEXT;
    }
    if (keyword("UNION ALL", "UNION")) {
      scope = new Map();
      branch += 1;
      askWords(["ALL"], true);
      return START;
    }
    if (take(";")) return [];
    whole = false;
    // A part out of its place: what it wants is still known.
    if (keyword("WHERE")) {
      expression("where");
      return NEXT;
    }
    const start = pos;
    order();
    if (pos === start) throw LOST;
    return END;
  }

  /** What `RETURN` and `WITH` show; `only` that is left when rows are counted or each shown once. */
  function projection(): { shown: Variable[]; items: Part["items"]; only: boolean } {
    const shown: Variable[] = [];
    const items: Part["items"] = [];
    askWords(["DISTINCT"], true);
    const once = keyword("DISTINCT") !== null;
    counts = false;
    do {
      const from = next();
      if (take("*")) {
        shown.push(...scope.values());
      } else {
        const one = expression("show");
        askWords(["AS"]);
        if (keyword("AS")) {
          const name = takeName() ?? need();
          const of = one.bare && one.of ? one.of : null;
          shown.push({ name, of: of?.of ?? "value", kinds: of?.kinds ?? [] });
        } else if (one.bare && one.of) {
          shown.push(one.of);
        }
      }
      items.push({ from, to: end() });
    } while (take(","));
    return { shown, items, only: once || counts };
  }

  function order(): void {
    askWords(["ORDER BY"]);
    if (keyword("ORDER BY")) {
      do {
        expression("order");
        askWords(["DESC", "ASC"]);
        keyword("DESCENDING", "DESC", "ASCENDING", "ASC");
      } while (take(","));
    }
    askWords(["LIMIT", "SKIP"]);
    let which = keyword("SKIP", "LIMIT");
    while (which !== null) {
      if (which === "LIMIT") ask({ want: "most" });
      if (ended()) throw STOP;
      pos += 1;
      if (which === "SKIP") askWords(["LIMIT"]);
      which = keyword("SKIP", "LIMIT");
    }
  }

  function call(at: number): readonly string[] {
    const from = list[pos]?.from;
    let name = "";
    while (true) {
      if (ended()) {
        ask({ want: "procedure", from: from ?? -1 });
        throw STOP;
      }
      name += takeName() ?? need();
      if (!take(".")) break;
      name += ".";
    }
    if (take("(")) args(")", "value", null);
    askWords(["YIELD"]);
    if (!keyword("YIELD")) {
      part("CALL", at, {});
      return NEXT;
    }
    do {
      ask({ want: "yield", procedure: name });
      const field = takeName() ?? need();
      askWords(["AS"], true);
      const as = keyword("AS") ? (takeName() ?? need()) : field;
      bind(as, field.toLowerCase() === "node" ? "node" : "value");
    } while (take(","));
    condition(part("CALL", at, {}));
    return NEXT;
  }

  // ── Patterns ────────────────────────────────────────────────────────────

  function patterns(nodes: NodeShape[], relations: RelationShape[]): void {
    do {
      if (peek(1) === "=") {
        bind(takeName() ?? need(), "path");
        pos += 1;
      }
      if (/^(all)?shortestpaths?$/i.test(peek() ?? "") && peek(1) === "(") {
        pos += 2;
        // It is one step between two nodes, and takes no more.
        const inside: NodeShape[] = [];
        chain(inside, relations);
        nodes.push(...inside.map((one) => ({ ...one, open: false })));
        if (!take(")")) need();
      } else {
        askWords(["shortestPath("], true);
        chain(nodes, relations);
      }
    } while (take(","));
  }

  function chain(nodes: NodeShape[] = [], relations: RelationShape[] = []): void {
    let left = node([], nodes);
    while (true) {
      ask({ want: "step", from: left.kinds, given: "" });
      if (peek() !== "-" && peek() !== "<") return;
      nodes[nodes.length - 1].open = false;
      const { types, way, far } = relation(left, relations);
      const reach = new Set(joined(joins, left.kinds, types, way));
      // Over several steps, what those lead to as well (a set goes on over what is added to it).
      if (far)
        for (const kind of reach) for (const k of joined(joins, [kind], types, way)) reach.add(k);
      const right = node([...reach], nodes);
      if (left.kinds.length === 0) {
        const back = way === "both" ? way : way === "in" ? "out" : "in";
        left.kinds = joined(joins, right.kinds, types, back);
      }
      left = right;
    }
  }

  function node(reach: string[], nodes: NodeShape[]): Variable {
    ask({ want: "node", reach });
    const from = next();
    if (!take("(")) need();
    ask({ want: "inside", reach });
    const name = takeName();
    const node: Variable = name === null ? { name: "", of: "node", kinds: [] } : bind(name, "node");
    if (name !== null) ask({ want: "kind", reach, colon: true });
    const bare = peek() === ":" ? null : end();
    const kinds: string[] = [];
    while (take(":") || (kinds.length > 0 && (take("|") || take("&")))) {
      ask({ want: "kind", reach, colon: false });
      const kind = takeName();
      // `(n:)`: the cursor was put back, or a kind is still to come.
      if (kind !== null) kinds.push(kind);
      else if (peek() !== ")") need();
      else whole = false;
    }
    if (kinds.length > 0) node.kinds = kinds;
    else if (node.kinds.length === 0) node.kinds = reach;
    if (take("{")) map(node);
    if (keyword("WHERE")) expression("where");
    if (!take(")")) need();
    nodes.push({ from, to: end(), variable: node, bare, open: true });
    return node;
  }

  /** From the first `-` or `<` to what is before the next node. */
  function relation(
    left: Variable,
    relations: RelationShape[],
  ): { types: string[]; way: Way; far: boolean } {
    let far = false;
    const back = take("<");
    ask({ want: "step", from: left.kinds, given: back ? "<" : "-" });
    if (!take("-")) need();
    ask({ want: "step", from: left.kinds, given: back ? "<-" : "-" });
    const types: string[] = [];
    const from = next();
    if (take("[")) {
      const right =
        /^\s*\]\s*-\s*(>?)\s*\(\s*[\p{L}\p{N}_]*\s*(?::\s*([\p{L}\p{N}_]+|`[^`]+`))?/u.exec(rest);
      const asked = {
        want: "relation" as const,
        from: left.kinds,
        to: right?.[2] ? [right[2]] : [],
        way: (back ? "in" : right?.[1] ? "out" : "both") as Way,
      };
      ask({ ...asked, colon: true });
      const name = takeName();
      const relation = name === null ? null : bind(name, "relation");
      const bare = peek() === ":" ? null : end();
      while (take(":") || (types.length > 0 && take("|"))) {
        ask({ ...asked, colon: false });
        types.push(takeName() ?? need());
      }
      if (relation && types.length > 0) relation.kinds = types;
      far = take("*");
      while (far && (peek() === ".." || list[pos]?.type === "number")) pos += 1;
      const mapped = take("{");
      if (mapped) map(relation ?? { name: "", of: "relation", kinds: types });
      if (!take("]")) need();
      relations.push({ from, to: end(), types, bare, plain: !far && !mapped });
      const reach = {
        in: joined(joins, left.kinds, types, "in"),
        out: joined(joins, left.kinds, types, "out"),
      };
      ask({ want: "tail", reach, given: "]", back });
      if (!take("-")) need();
      ask({ want: "tail", reach, given: "]-", back });
    } else if (!take("-")) need();
    const out = take(">");
    return { types, way: back === out ? "both" : back ? "in" : "out", far };
  }

  /** From after `{` to its `}`, of a node, a relation or nothing known. */
  function map(of: Variable | null): void {
    const used: string[] = [];
    if (take("}")) return;
    do {
      if (of) ask({ want: "key", of, map: true, used });
      const key = takeName() ?? need();
      used.push(key);
      if (!take(":")) need();
      expression("value", of && { of, key, bare: false });
    } while (take(","));
    if (!take("}")) need();
  }

  // ── Expressions ─────────────────────────────────────────────────────────

  /** `against` is what this is compared with: its values are what fits first. */
  function expression(use: Use, against: Operand | null = null): Operand {
    depth += 1;
    if (depth > DEEPEST) throw DEEP;
    let or = false;
    let compared = against;
    let result: Operand | null = null;
    while (true) {
      while (keyword("NOT") || take("-") || take("+")) result = NOTHING;
      const left = operand(use, compared);
      result = result === null ? left : NOTHING;
      if (compared === null) {
        ask({ want: "operator", key: left.key, of: left.of }, use !== "where");
        if (keyword("IS NOT NULL", "IS NULL")) {
          compared = left;
        } else if (
          COMPARISONS.some((sign) => take(sign)) ||
          keyword("IN", "CONTAINS", "STARTS WITH", "ENDS WITH")
        ) {
          compared = left;
          continue;
        }
      }
      askWords(["AND", "OR"], use !== "where" || compared === null);
      const and = keyword("AND", "OR", "XOR");
      if (and !== null) {
        or ||= and !== "AND";
        compared = against;
        continue;
      }
      if (["+", "-", "*", "/", "%", "^"].some((sign) => take(sign))) continue;
      either = or;
      depth -= 1;
      return result;
    }
  }

  function operand(use: Use, against: Operand | null): Operand {
    if (ended()) {
      if (against?.key) ask({ want: "value", of: against.of, key: against.key, member: false });
      else {
        // `'work' IN file.tags`: what the string is, is said after it.
        const list = /^\s*IN\s+([\p{L}\p{N}_]+)\s*\.\s*([\p{L}\p{N}_]+)/iu.exec(rest);
        const of = list && scope.get(list[1]);
        if (of) ask({ want: "value", of, key: list[2], member: true });
      }
      ask({ want: "operand", use });
      if (against === null) askWords(use === "where" ? ["NOT", "EXISTS {"] : ["CASE"], true);
      throw STOP;
    }
    const token = list[pos];
    if (token.type === "string" || token.type === "number" || token.type === "param") {
      pos += 1;
      return NOTHING;
    }
    if (isPattern()) {
      chain();
      return NOTHING;
    }
    if (take("(")) {
      const inner = expression(use);
      if (!take(")")) need();
      return { ...after(inner), bare: false };
    }
    if (take("[")) {
      if (peek(1)?.toUpperCase() === "IN") walk("]");
      else if (isPattern()) {
        const outer = scope;
        scope = new Map(outer);
        chain();
        if (keyword("WHERE")) expression("where");
        if (take("|")) expression("value");
        if (!take("]")) need();
        scope = outer;
      } else args("]", use, against);
      return { ...after(NOTHING), bare: false };
    }
    if (take("{")) {
      map(null);
      return NOTHING;
    }
    if (keyword("CASE")) return choice();
    if (token.text.toUpperCase() === "EXISTS" && peek(1) !== "(") {
      pos += 1;
      askWords(["{"]);
      if (peek() !== "{") need();
      pos -= 1;
    }
    if (/^(exists|count|collect)$/i.test(token.text) && peek(1) === "{") {
      pos += 2;
      const outer = scope;
      scope = new Map(outer);
      askWords(["MATCH"], true);
      keyword("MATCH");
      patterns([], []);
      askWords(["WHERE"]);
      if (keyword("WHERE")) expression("where");
      if (!take("}")) need();
      scope = outer;
      return NOTHING;
    }
    // The next part has begun, and what was to come here has not.
    if (CLAUSE_WORDS.has(token.text.toUpperCase()) && !scope.has(token.text)) throw LOST;
    const name = takeName();
    if (name === null) throw LOST;
    if (take("(")) {
      const called = name.toLowerCase();
      if (called === "reduce") {
        const outer = scope;
        scope = new Map(outer);
        bind(takeName() ?? need(), "value");
        if (!take("=")) need();
        expression("value");
        if (!take(",")) need();
        walk(")");
        scope = outer;
        return NOTHING;
      }
      if (COUNTS.has(called)) counts = true;
      if (WALKS.has(called)) {
        walk(")");
        return NOTHING;
      }
      if (called === "count") askWords(["DISTINCT"], true);
      keyword("DISTINCT");
      const first = args(")", use, LETTERS.has(called) ? against : null);
      return LETTERS.has(called) ? { ...first, bare: false } : after(NOTHING);
    }
    if (!scope.has(name) && !/^(true|false|null)$/i.test(name)) whole = false;
    return after({ of: scope.get(name) ?? null, key: null, bare: true });
  }

  /** What may follow an operand at once: `.key`, `:Kind`, `[index]`, `{map}`. */
  function after(operand: Operand): Operand {
    let result = operand;
    while (true) {
      if (take(".")) {
        const of = result.key === null ? result.of : null;
        ask({
          want: "key",
          of: of ?? { name: "", of: "value", kinds: [] },
          map: false,
          used: [],
        });
        result = { of, key: takeName() ?? need(), bare: false };
      } else if (result.bare && take(":")) {
        ask({ want: "kind", reach: [], colon: false });
        if (takeName() === null) need();
        result = NOTHING;
      } else if (result.bare && take("{")) {
        // `file {.name, .*, pages: 1}`: some of what it has.
        do {
          if (take(".")) {
            if (result.of) ask({ want: "key", of: result.of, map: false, used: [] });
            if (!take("*") && takeName() === null) need();
          } else {
            if (takeName() === null) need();
            if (take(":")) expression("value");
          }
        } while (take(","));
        if (!take("}")) need();
        result = NOTHING;
      } else if (take("[")) {
        expression("value");
        if (take("..") && peek() !== "]") expression("value");
        if (!take("]")) need();
        result = NOTHING;
      } else {
        return result;
      }
    }
  }

  /** Expressions up to `close`; the first one, for a function that hands it on. */
  function args(close: string, use: Use, against: Operand | null): Operand {
    let first: Operand | null = null;
    if (take(close)) return NOTHING;
    do {
      if (take("*")) continue;
      const one = expression(use, against);
      first ??= one;
    } while (take(","));
    if (!take(close)) need();
    return first ?? NOTHING;
  }

  /** `x IN list WHERE … | …` up to `close`. */
  function walk(close: string): void {
    const outer = scope;
    const name = takeName() ?? need();
    askWords(["IN"]);
    if (!keyword("IN")) need();
    expression("value");
    scope = new Map(outer);
    bind(name, "value");
    askWords(["WHERE"]);
    if (keyword("WHERE")) expression("where");
    if (take("|")) expression("value");
    if (!take(close)) need();
    scope = outer;
  }

  function choice(): Operand {
    askWords(["WHEN"]);
    if (peek()?.toUpperCase() !== "WHEN") expression("value");
    while (true) {
      askWords(["WHEN"]);
      if (!keyword("WHEN")) break;
      expression("where");
      askWords(["THEN"]);
      if (!keyword("THEN")) need();
      expression("value");
    }
    askWords(["ELSE", "END"]);
    if (keyword("ELSE")) expression("value");
    askWords(["END"]);
    if (!keyword("END")) need();
    return NOTHING;
  }

  /** Whether a `(` here opens a node of a pattern and not a group. */
  function isPattern(): boolean {
    if (peek() !== "(") return false;
    const named = list[pos + 1]?.type === "word" ? 2 : 1;
    if (peek(named) === ":" || peek(named) === "{") return true;
    return peek(named) === ")" && ["-", "<"].includes(peek(named + 1) ?? "");
  }

  try {
    clauses();
  } catch (error) {
    if (error !== DEEP) throw error;
    return { wants: [], variables: [], shape: { parts: [], whole: false } };
  }
  return {
    wants: [...wants, ...later],
    variables: [...scope.values()],
    shape: { parts, whole },
  };
}

/** `query` part by part, read to its end. */
export function shapeOf(query: string, joins: CypherVocabulary["joins"]): Shape {
  const all = tokens(query).filter(({ type }) => type !== "comment");
  const { shape } = read(all, "", joins);
  const answers = /^(RETURN|CALL)$/.test(shape.parts[shape.parts.length - 1]?.is ?? "");
  return { ...shape, whole: shape.whole && answers && all.every(({ closed }) => closed) };
}

export function placeAt(query: string, cursor: number, joins: CypherVocabulary["joins"]): Place {
  const all = tokens(query);
  const writing = all.find(
    (token) =>
      token.from < cursor &&
      (cursor < token.to ||
        (cursor === token.to &&
          (!token.closed ||
            token.type === "word" ||
            token.type === "param" ||
            token.type === "number"))),
  );
  const inside = writing?.type === "symbol" ? undefined : writing;
  const from = inside?.from ?? cursor;
  // A string that goes on over a line may have found its end in the next one's: that is not its.
  const past = inside?.closed && !query.slice(cursor, inside.to).includes("\n");
  const to = inside && past ? inside.to : cursor;
  const text = query.slice(from, cursor);
  const string = inside?.type === "string";
  const place: Place = {
    from,
    to,
    typed: string || inside?.type === "name" ? text.slice(1) : text,
    quote: string ? text[0] : "",
    wants: [],
    variables: [],
  };
  if (inside?.type === "comment" || inside?.type === "param") return place;
  const before = all.filter((token) => token.to <= from && token.type !== "comment");
  const { wants, variables } = read(before, query.slice(to), joins);
  return { ...place, wants, variables };
}

/**
 * The word of the language that ends at `at`, to be written in capitals: only where such a word can
 * stand, so a name that is spelled like one, and any word in a person's own text, stays theirs.
 */
export function capitalAt(query: string, at: number): Edit | null {
  const { from, to, typed, wants } = placeAt(query, at, []);
  const insert = typed.toUpperCase();
  if (typed === insert || to !== at || query.slice(from, at) !== typed) return null;
  // `exists(…)` and `all(…)` are functions.
  if (query[at] === "(" && /^(EXISTS|ALL)$/.test(insert)) return null;
  const same = { XOR: "OR", ASCENDING: "ASC", DESCENDING: "DESC" }[insert] ?? insert;
  const stands = wants.some((want) =>
    want.want === "operator"
      ? /^(IN|IS|CONTAINS|STARTS|ENDS)$/.test(same)
      : want.want === "words" && want.words.some((words) => words.split(" ")[0] === same),
  );
  return stands ? { from, to, insert } : null;
}
