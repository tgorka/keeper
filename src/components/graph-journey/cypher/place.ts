/**
 * What may stand at a place in a query, half-written or whole: a reader of openCypher's reading
 * clauses that stops at the cursor and says what it would have read next. Completion and the names
 * a person clicks both ask it, so neither offers what cannot follow.
 *
 * It is not a check: a mistake before the cursor loses only the rest of its own clause.
 */
import type { CypherVocabulary } from "./contract";
import { CLAUSE_WORDS, sameName, type Token, tokens } from "./language";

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

const START = ["MATCH", "OPTIONAL MATCH", "CALL", "UNWIND", "WITH", "RETURN"];
const NEXT = ["RETURN", "WITH", "MATCH", "OPTIONAL MATCH", "UNWIND", "CALL"];
const END = ["UNION", "UNION ALL"];

/** The cursor is reached where something must come. */
const STOP = new Error("the cursor");
/** What is written cannot be read. */
const LOST = new Error("not Cypher");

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
  for (const join of joins) {
    if (types.length > 0 && !types.some((type) => sameName(type, join.relation))) continue;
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

/**
 * Read `list`, what is before the cursor without the word being written, and say what comes next.
 * `rest` is the text after that word. Written as functions, not a class: it is the panel's largest
 * part, and their names are the build's to shorten.
 */
function read(
  list: readonly Token[],
  rest: string,
  joins: CypherVocabulary["joins"],
): { wants: Want[]; variables: Variable[] } {
  let pos = 0;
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

  function bind(name: string, of: Variable["of"], kinds: string[] = []): Variable {
    const known = scope.get(name);
    if (known !== undefined && known.of === of) return known;
    const variable = { name, of, kinds };
    scope.set(name, variable);
    return variable;
  }

  // ── Clauses ─────────────────────────────────────────────────────────────

  function clauses(): void {
    let next: readonly string[] = START;
    while (true) {
      const start = pos;
      try {
        askWords(next);
        if (ended()) break;
        next = clause();
      } catch (error) {
        if (error === STOP) break;
        if (error !== LOST) throw error;
        // The next part starts after what could not be read, were it only one word of it.
        if (pos === start) pos += 1;
        while (!ended() && !CLAUSE_WORDS.has(peek()?.toUpperCase() ?? "")) pos += 1;
        if (ended()) break;
        next = [];
      }
    }
  }

  function clause(): readonly string[] {
    if (keyword("OPTIONAL MATCH", "MATCH")) {
      patterns();
      askWords(["WHERE"]);
      if (keyword("WHERE")) expression("where");
      return NEXT;
    }
    if (keyword("UNWIND")) {
      expression("value");
      askWords(["AS"]);
      if (!keyword("AS")) need();
      bind(takeName() ?? need(), "value");
      return NEXT;
    }
    if (keyword("CALL")) return call();
    if (keyword("RETURN")) {
      for (const shown of items()) scope.set(shown.name, shown);
      order();
      return END;
    }
    if (keyword("WITH")) {
      const before = scope;
      const taken = new Map(items().map((item) => [item.name, item]));
      scope = new Map([...before, ...taken]);
      order();
      scope = taken;
      askWords(["WHERE"]);
      if (keyword("WHERE")) expression("where");
      return NEXT;
    }
    if (keyword("UNION ALL", "UNION")) {
      scope = new Map();
      askWords(["ALL"], true);
      return START;
    }
    if (take(";")) return [];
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

  /** What `RETURN` and `WITH` show, and the names it has from there on. */
  function items(): Variable[] {
    const found: Variable[] = [];
    askWords(["DISTINCT"], true);
    keyword("DISTINCT");
    do {
      if (take("*")) {
        found.push(...scope.values());
        continue;
      }
      const shown = expression("show");
      askWords(["AS"]);
      if (keyword("AS")) {
        const name = takeName() ?? need();
        const of = shown.bare && shown.of ? shown.of : null;
        found.push({ name, of: of?.of ?? "value", kinds: of?.kinds ?? [] });
      } else if (shown.bare && shown.of) {
        found.push(shown.of);
      }
    } while (take(","));
    return found;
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

  function call(): readonly string[] {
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
    if (!keyword("YIELD")) return NEXT;
    do {
      ask({ want: "yield", procedure: name });
      const field = takeName() ?? need();
      askWords(["AS"], true);
      const as = keyword("AS") ? (takeName() ?? need()) : field;
      bind(as, field.toLowerCase() === "node" ? "node" : "value");
    } while (take(","));
    askWords(["WHERE"]);
    if (keyword("WHERE")) expression("where");
    return NEXT;
  }

  // ── Patterns ────────────────────────────────────────────────────────────

  function patterns(): void {
    do {
      if (peek(1) === "=") {
        bind(takeName() ?? need(), "path");
        pos += 1;
      }
      if (/^(all)?shortestpaths?$/i.test(peek() ?? "") && peek(1) === "(") {
        pos += 2;
        chain();
        if (!take(")")) need();
      } else {
        askWords(["shortestPath("], true);
        chain();
      }
    } while (take(","));
  }

  function chain(): void {
    let left = node([]);
    while (true) {
      ask({ want: "step", from: left.kinds, given: "" });
      if (peek() !== "-" && peek() !== "<") return;
      const { types, way, far } = relation(left);
      const reach = new Set(joined(joins, left.kinds, types, way));
      // Over several steps, what those lead to as well (a set goes on over what is added to it).
      if (far)
        for (const kind of reach) for (const k of joined(joins, [kind], types, way)) reach.add(k);
      const right = node([...reach]);
      if (left.kinds.length === 0) {
        const back = way === "both" ? way : way === "in" ? "out" : "in";
        left.kinds = joined(joins, right.kinds, types, back);
      }
      left = right;
    }
  }

  function node(reach: string[]): Variable {
    ask({ want: "node", reach });
    if (!take("(")) need();
    ask({ want: "inside", reach });
    const name = takeName();
    const node: Variable = name === null ? { name: "", of: "node", kinds: [] } : bind(name, "node");
    if (name !== null) ask({ want: "kind", reach, colon: true });
    const kinds: string[] = [];
    while (take(":") || (kinds.length > 0 && (take("|") || take("&")))) {
      ask({ want: "kind", reach, colon: false });
      const kind = takeName();
      // `(n:)`: the cursor was put back, or a kind is still to come.
      if (kind !== null) kinds.push(kind);
      else if (peek() !== ")") need();
    }
    if (kinds.length > 0) node.kinds = kinds;
    else if (node.kinds.length === 0) node.kinds = reach;
    if (take("{")) map(node);
    if (keyword("WHERE")) expression("where");
    if (!take(")")) need();
    return node;
  }

  /** From the first `-` or `<` to what is before the next node. */
  function relation(left: Variable): { types: string[]; way: Way; far: boolean } {
    let far = false;
    const back = take("<");
    ask({ want: "step", from: left.kinds, given: back ? "<" : "-" });
    if (!take("-")) need();
    ask({ want: "step", from: left.kinds, given: back ? "<-" : "-" });
    const types: string[] = [];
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
      while (take(":") || (types.length > 0 && take("|"))) {
        ask({ ...asked, colon: false });
        types.push(takeName() ?? need());
      }
      if (relation && types.length > 0) relation.kinds = types;
      far = take("*");
      while (far && (peek() === ".." || list[pos]?.type === "number")) pos += 1;
      if (take("{")) {
        map(relation ?? { name: "", of: "relation", kinds: types });
      }
      if (!take("]")) need();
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
      if (keyword("AND", "OR", "XOR")) {
        compared = against;
        continue;
      }
      if (["+", "-", "*", "/", "%", "^"].some((sign) => take(sign))) continue;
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
      else args("]", use, against);
      return { ...after(NOTHING), bare: false };
    }
    if (take("{")) {
      map(null);
      return NOTHING;
    }
    if (keyword("CASE")) return choice();
    if (/^(exists|count|collect)$/i.test(token.text) && peek(1) === "{") {
      pos += 2;
      const outer = scope;
      scope = new Map(outer);
      askWords(["MATCH"], true);
      keyword("MATCH");
      patterns();
      askWords(["WHERE"]);
      if (keyword("WHERE")) expression("where");
      if (!take("}")) need();
      scope = outer;
      return NOTHING;
    }
    const name = takeName();
    if (name === null) throw LOST;
    if (take("(")) {
      const called = name.toLowerCase();
      if (WALKS.has(called)) {
        walk(")");
        return NOTHING;
      }
      if (called === "count") askWords(["DISTINCT"], true);
      keyword("DISTINCT");
      const first = args(")", use, LETTERS.has(called) ? against : null);
      return LETTERS.has(called) ? { ...first, bare: false } : after(NOTHING);
    }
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

  clauses();
  return { wants: [...wants, ...later], variables: [...scope.values()] };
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
  const to = inside === undefined || !inside.closed ? cursor : inside.to;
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
  return { ...place, ...read(before, query.slice(to), joins) };
}
