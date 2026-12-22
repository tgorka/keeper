/**
 * Cypher as text (JS/AD-4): the lexer the colours, the completion and the builder all read, and how
 * a name or a value is written into a query. Every function here takes half-written text.
 */

export type TokenType =
  | "word"
  | "name" // `in backticks`
  | "string"
  | "number"
  | "param"
  | "symbol"
  | "comment";

export interface Token {
  type: TokenType;
  from: number;
  to: number;
  text: string;
  /** Its end is written: only a string, a backticked name or a comment can lack one. */
  closed: boolean;
}

const LEXEMES =
  /(\/\/[^\n]*|\/\*[\s\S]*?(?:\*\/|$))|('(?:[^'\\\n]|\\[\s\S])*'?|"(?:[^"\\\n]|\\[\s\S])*"?)|(`(?:[^`\n]|``)*`?)|(\$[\p{L}\p{N}_]*)|(\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|([\p{L}_][\p{L}\p{N}_]*)|(<>|<=|>=|=~|\.\.|\S)/gu;

const TYPES: TokenType[] = ["comment", "string", "name", "param", "number", "word", "symbol"];

export function tokens(query: string): Token[] {
  const found: Token[] = [];
  for (const match of query.matchAll(LEXEMES)) {
    const type = TYPES[match.slice(1).findIndex((group) => group !== undefined)];
    const text = match[0];
    found.push({
      type,
      from: match.index,
      to: match.index + text.length,
      text,
      closed:
        type === "comment"
          ? /^\/\*[\s\S]*\*\/$/.test(text) && text.length > 3
          : (type !== "string" && type !== "name") || (text.length > 1 && text.endsWith(text[0])),
    });
  }
  return found;
}

/** Words of the language, written in capitals. */
const KEYWORDS = new Set(
  `ALL AND AS ASC ASCENDING BY CALL CASE CONTAINS CREATE DELETE DESC DESCENDING DETACH DISTINCT DROP
  ELSE END ENDS EXISTS FOREACH IN IS LIMIT LOAD MATCH MERGE NOT OPTIONAL OR ORDER REMOVE RETURN SET
  SKIP STARTS THEN UNION UNWIND WHEN WHERE WITH XOR YIELD`.split(/\s+/),
);

/** The words a query's part starts with. */
export const CLAUSE_WORDS = new Set(
  "MATCH OPTIONAL WHERE RETURN WITH UNWIND CALL YIELD ORDER SKIP LIMIT UNION".split(" "),
);

/** Names a query gives, `(end:Resource)`, `AS end`: read once a lexing, letter for letter. */
const names = new WeakMap<readonly Token[], Set<string>>();
function ownNames(all: readonly Token[]): Set<string> {
  let own = names.get(all);
  if (own === undefined) {
    own = new Set();
    for (const [at, { type, text }] of all.entries()) {
      const before = all[at - 1]?.text.toUpperCase() ?? "";
      const after = all[at + 1]?.text ?? "";
      const bound = /^[([]$/.test(before) && /^[:)\]{*]$/.test(after);
      if (type === "word" && (bound || before === "AS")) own.add(text);
    }
    names.set(all, own);
  }
  return own;
}

/** The words that may follow `|` in a comprehension; after `|` in `[:a|contains]` stands a name. */
const OPERAND_WORDS = new Set("ALL CASE EXISTS NOT".split(" "));

/**
 * Whether token `at` is a word of the language and not somebody's name: not after `.` or `:`, not a
 * key before `:`, not a function before `(` (`all(…)`, `exists(…)`).
 */
export function isKeyword(all: readonly Token[], at: number): boolean {
  const token = all[at];
  if (token.type !== "word" || ownNames(all).has(token.text)) return false;
  const word = token.text.toUpperCase();
  if (!KEYWORDS.has(word)) return false;
  const before = all[at - 1]?.text;
  const after = all[at + 1]?.text;
  if (after === ":") return false;
  // `n.` and a new line: the name is still to come, the next part has begun.
  const apart = at > 0 && all[at - 1].to < token.from && CLAUSE_WORDS.has(word);
  if ((before === "." || before === ":") && !apart) return false;
  if (before === "|" && !OPERAND_WORDS.has(word)) return false;
  return !((word === "ALL" || word === "EXISTS") && after === "(");
}

export interface Edit {
  from: number;
  to: number;
  insert: string;
}

/** The words of the language in `query` that are not in capitals, the one still typed left out. */
export function capitals(query: string, typing = -1): Edit[] {
  const all = tokens(query);
  return all.flatMap((token, at) => {
    const upper = token.text.toUpperCase();
    return token.text !== upper && token.to !== typing && isKeyword(all, at)
      ? [{ from: token.from, to: token.to, insert: upper }]
      : [];
  });
}

export function edited(query: string, edits: readonly Edit[]): string {
  return [...edits]
    .sort((a, b) => b.from - a.from)
    .reduce((text, { from, to, insert }) => text.slice(0, from) + insert + text.slice(to), query);
}

/** `text` as a query writes a string: `'O\'Brien'`. */
export function quote(text: string): string {
  const escaped = text
    .replace(/[\\']/g, "\\$&")
    .replace(/\n/g, "\\n")
    .replace(/\r/g, "\\r")
    .replace(/\t/g, "\\t");
  return `'${escaped}'`;
}

const ESCAPES: Record<string, string> = { n: "\n", r: "\r", t: "\t", b: "\b", f: "\f" };

/** What a string in a query says; a half-written one says what it has so far. */
export function unquote(literal: string): string {
  const quoted = literal[0];
  if (quoted !== "'" && quoted !== '"') return literal;
  const end = literal.length > 1 && literal.endsWith(quoted) ? -1 : undefined;
  return literal
    .slice(1, end)
    .replace(/\\(?:u([0-9a-fA-F]{4})|([\s\S]))/g, (_, code, c) =>
      code ? String.fromCharCode(Number.parseInt(code, 16)) : (ESCAPES[c] ?? c),
    );
}

/** A name without its backticks. */
export function plainName(name: string): string {
  return name.startsWith("`") ? name.replace(/^`|`$/g, "").replace(/``/g, "`") : name;
}

/** Whether a query's name means the vocabulary's: any case, a namespace left out (JS/AD-4). */
export function sameName(written: string, known: string): boolean {
  const a = plainName(written).toLowerCase();
  const b = plainName(known).toLowerCase();
  return a === b || b.endsWith(`:${a}`);
}

/** A variable for something called `label`, not one of `taken`: `folder`, `folder2`. */
export function variableFor(label: string, taken: ReadonlySet<string>): string {
  const word = label
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .replace(/[^\p{L}\p{N}]+/gu, "_")
    .replace(/^_|_$/g, "")
    .toLowerCase();
  const base = /^\p{L}/u.test(word) && !KEYWORDS.has(word.toUpperCase()) ? word : "thing";
  let name = base;
  for (let n = 2; taken.has(name); n += 1) name = `${base}${n}`;
  return name;
}

export type Ink = "keyword" | "kind" | "relation" | "string" | "function" | "quiet";

/** What each part of `query` is drawn in; names and numbers keep the text's own ink. */
export function inks(query: string): { from: number; to: number; ink: Ink }[] {
  const all = tokens(query);
  const open: string[] = [];
  const inkOf = ({ type, text }: Token, at: number): Ink | null => {
    if (type === "string") return "string";
    if (type === "comment") return "quiet";
    if (type === "symbol") {
      // A bracket after `-` holds a relation; any other holds a list.
      if (/^[([{]$/.test(text)) open.push(text === "[" && all[at - 1]?.text === "-" ? "-[" : text);
      else if (/^[)\]}]$/.test(text)) open.pop();
      return null;
    }
    const inside = open[open.length - 1];
    const label = [":", "|", "&"].includes(all[at - 1]?.text ?? "") && inside !== "{";
    if ((type === "word" || type === "name") && label && (inside === "-[" || inside === "(")) {
      return inside === "-[" ? "relation" : "kind";
    }
    if (isKeyword(all, at)) return "keyword";
    const called = all[at + 1]?.text === "(" || (text === "search" && all[at + 1]?.text === ".");
    return type === "word" && called ? "function" : null;
  };
  return all.flatMap((token, at) => {
    const ink = inkOf(token, at);
    return ink === null ? [] : [{ from: token.from, to: token.to, ink }];
  });
}
