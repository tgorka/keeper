/**
 * Questions in plain sentences (E05-REQ-14): each a sentence with blanks and the query it writes.
 * `‹a note›` is a blank, in the sentence and in the query. Kinds and relations are written by their
 * short names here and by the drives' own in the query; a question whose names a drive has not is
 * not offered.
 *
 * The query's text is all there is to remember: {@link readTemplate} finds the blanks again by the
 * question's shape, so they survive undo, a hand's correction and coming back to the tab.
 */
import { propertiesNamed } from "./complete";
import type { CypherVocabulary } from "./contract";
import { type Edit, sameName, type Token, tokens, unquote } from "./language";
import { sameKind } from "./place";

/** What goes into a blank. */
export type Takes =
  | "a file"
  | "a folder"
  | "a thing"
  | "a tag"
  | "words"
  | "a property"
  | "a value";

export interface Template {
  id: string;
  sentence: string;
  query: string;
  /** What completes each blank, in the query's order. */
  takes: Takes[];
}

export const TEMPLATES: readonly Template[] = [
  {
    id: "linked-from",
    sentence: "Files linked from ‹a note›",
    query: `MATCH (file:Resource)<-[:links_to]-(other:Resource)
WHERE other.name = '‹a note›'
RETURN DISTINCT file
ORDER BY file.name`,
    takes: ["a file"],
  },
  {
    id: "links-to",
    sentence: "What links to ‹a note›",
    query: `MATCH (thing)-[:links_to]->(file:Resource)
WHERE file.name = '‹a note›'
RETURN DISTINCT thing
ORDER BY thing.name`,
    takes: ["a file"],
  },
  {
    id: "everything-in",
    sentence: "Everything in ‹a folder›, at any depth",
    query: `MATCH (folder:Collection {name: '‹a folder›'})-[:contains*]->(thing)
RETURN DISTINCT thing
ORDER BY thing.name`,
    takes: ["a folder"],
  },
  {
    id: "fullest-folders",
    sentence: "Folders holding the most files",
    query: `MATCH (folder:Collection)-[:contains]->(file:Resource)
RETURN folder, count(file) AS files
ORDER BY files DESC
LIMIT 25`,
    takes: [],
  },
  {
    id: "tagged",
    sentence: "Everything tagged ‹#tag› and what it links to",
    query: `MATCH (thing)-[:HAS_TAG]->(:Tag {text: '‹#tag›'})
OPTIONAL MATCH (thing)-[:links_to]->(other)
RETURN thing, collect(other) AS links
ORDER BY thing.name`,
    takes: ["a tag"],
  },
  {
    id: "no-links",
    sentence: "Notes with no links at all",
    query: `MATCH (note:Resource)
WHERE note.extension = 'md'
  AND NOT EXISTS { MATCH (note)-[:links_to]-() }
RETURN note
ORDER BY note.name`,
    takes: [],
  },
  {
    id: "connected",
    sentence: "How ‹this› and ‹that› are connected",
    query: `MATCH (one {name: '‹this›'}), (two {name: '‹that›'}),
  path = shortestPath((one)-[*..8]-(two))
RETURN path`,
    takes: ["a thing", "a thing"],
  },
  {
    id: "same-meaning",
    sentence: "What means the same as ‹words›, and its folder",
    query: `CALL search.meaning('‹words›', 25) YIELD node, score
OPTIONAL MATCH (folder:Collection)-[:contains]->(node)
RETURN node, folder, score
ORDER BY score DESC`,
    takes: ["words"],
  },
  {
    id: "property-is",
    sentence: "Files whose ‹property› is ‹value›",
    query: `MATCH (file:Resource)
WHERE file.‹property› = '‹value›'
RETURN file
ORDER BY file.name`,
    takes: ["a property", "a value"],
  },
  {
    id: "changed",
    sentence: "What changed most recently in ‹a folder›",
    query: `MATCH (folder:Collection {name: '‹a folder›'})-[:contains*]->(file:Resource)
WHERE file.date IS NOT NULL
RETURN DISTINCT file, file.date AS changed
ORDER BY changed DESC
LIMIT 25`,
    takes: ["a folder"],
  },
  {
    id: "tags-together",
    sentence: "Tags used together with ‹#tag›",
    query: `MATCH (:Tag {text: '‹#tag›'})<-[:HAS_TAG]-(thing)-[:HAS_TAG]->(other:Tag)
RETURN other.text AS tag, count(DISTINCT thing) AS together
ORDER BY together DESC
LIMIT 25`,
    takes: ["a tag"],
  },
  {
    id: "most-linked",
    sentence: "The most linked files",
    query: `MATCH (file:Resource)<-[:links_to]-(other:Resource)
RETURN file, count(other) AS files
ORDER BY files DESC
LIMIT 25`,
    takes: [],
  },
];

const BLANK = /‹([^›]*)›/g;

/** The sentence cut at its blanks: what is said, and what a blank asks for. */
export function sentenceParts({ sentence }: Template): { text: string; blank: boolean }[] {
  return sentence
    .split(BLANK)
    .map((text, at) => ({ text, blank: at % 2 === 1 }))
    .filter(({ text }) => text !== "");
}

/** The drives' own name of what `token` names, `null` when they have none. */
function ownName(all: readonly Token[], at: number, vocabulary: CypherVocabulary): string | null {
  const { text } = all[at];
  if (all[at - 1]?.text !== ":" || all[at].type !== "word") {
    if (text !== "search" || all[at + 1]?.text !== ".") return text;
    const procedure = `search.${all[at + 2]?.text}`;
    return vocabulary.functions.some(({ name }) => name === procedure) ? text : null;
  }
  // `[:` or `[r:` is a relation's, anything else a node's.
  if (all[at - 2]?.text === "[" || all[at - 3]?.text === "[") {
    return vocabulary.relations.find(({ name }) => sameName(text, name))?.name ?? null;
  }
  if (sameKind(text, "Tag") && vocabulary.tags.length === 0) return null;
  return vocabulary.kinds.find(({ name }) => sameKind(text, name))?.name ?? null;
}

/** The query a question starts as, its blanks still saying what goes there; `null` without a name. */
export function writeTemplate(template: Template, vocabulary: CypherVocabulary): string | null {
  const text = template.query.replace(BLANK, "$1");
  const all = tokens(text);
  let written = "";
  let end = 0;
  for (const [at, token] of all.entries()) {
    const own = ownName(all, at, vocabulary);
    if (own === null) return null;
    written += text.slice(end, token.from) + own;
    end = token.to;
  }
  return written;
}

export function offeredTemplates(vocabulary: CypherVocabulary | null): Template[] {
  if (vocabulary === null) return [];
  return TEMPLATES.filter((template) => writeTemplate(template, vocabulary) !== null);
}

/** A blank as it stands in a query. */
export interface Blank {
  /** The whole word or value, with its quotes. */
  from: number;
  to: number;
  /** What it asks for: `a note`. */
  asks: string;
  takes: Takes;
  /** What it says now. */
  value: string;
  filled: boolean;
}

export interface ReadTemplate {
  template: Template;
  blanks: Blank[];
}

/** The query of these tokens as this question with its blanks filled, or not; `null` when it says anything else. */
export function readTemplate(
  template: Template,
  have: readonly Token[],
  vocabulary: CypherVocabulary,
): ReadTemplate | null {
  const written = writeTemplate(template, vocabulary);
  if (written === null) return null;
  const asked = tokens(written);
  if (asked.length !== have.length) return null;
  const names = [...template.query.matchAll(BLANK)].map((match) => match[1]);
  const blanks: Blank[] = [];
  for (const [at, token] of asked.entries()) {
    const now = have[at];
    const asks = names[blanks.length];
    if (asks !== undefined && unquote(token.text) === asks) {
      const name = token.type === "word";
      if (name ? now.type !== "word" && now.type !== "name" : !isValue(now)) return null;
      const value = unquote(now.text);
      blanks.push({
        from: now.from,
        to: now.to,
        asks,
        takes: template.takes[blanks.length],
        value,
        filled: value !== asks && value !== "",
      });
    } else if (now.text !== token.text && now.text.toUpperCase() !== token.text) {
      return null;
    }
  }
  return { template, blanks };
}

const isValue = ({ type, text }: Token) =>
  type === "string" || type === "number" || /^(true|false)$/i.test(text);

export function findTemplate(
  query: string,
  vocabulary: CypherVocabulary | null,
): ReadTemplate | null {
  if (vocabulary === null || query.trim() === "") return null;
  const have = tokens(query);
  for (const template of TEMPLATES) {
    const read = readTemplate(template, have, vocabulary);
    if (read !== null) return read;
  }
  return null;
}

/** Where the cursor writes in a blank: between its quotes, when it has them. */
export function insideBlank(query: string, { from, to }: Blank): { from: number; to: number } {
  const quoted = /^(['"]).*\1$/s.test(query.slice(from, to)) ? 1 : 0;
  return { from: from + quoted, to: to - quoted };
}

/** A number or a yes for a property that is one, typed between a value's quotes: without them. */
export function plainValues({ blanks }: ReadTemplate, vocabulary: CypherVocabulary): Edit[] {
  return blanks.flatMap(({ from, to, takes, value }, at) => {
    const key = blanks[at - 1]?.value ?? "";
    const [property] = propertiesNamed(vocabulary.properties, key);
    const plain =
      (property?.value === "number" && /^-?\d+(\.\d+)?$/.test(value)) ||
      (property?.value === "boolean" && /^(true|false)$/i.test(value));
    return takes === "a value" && plain ? [{ from, to, insert: value }] : [];
  });
}

/** The question with its blanks filled: `Files linked from Harbor walk`. */
export function templateInWords({ template, blanks }: ReadTemplate): string {
  let at = 0;
  return template.sentence.replace(BLANK, (_, asks: string) => {
    const blank = blanks[at++];
    if (blank === undefined || !blank.filled) return asks;
    return blank.takes === "a tag" ? `#${blank.value.replace(/^#/, "")}` : blank.value;
  });
}
