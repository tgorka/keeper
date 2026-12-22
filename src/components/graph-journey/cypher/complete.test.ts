/** Completion at every kind of place in a query, half of them unfinished (E05-REQ-13). */
import { describe, expect, it } from "vitest";
import { completeAt } from "./complete";
import type { CypherVocabulary } from "./contract";
import { shapeOf } from "./place";

const name = (name: string, label: string, count: number) => ({ name, label, count });
const property = (
  key: string,
  value: string,
  kinds: string[],
  count: number,
  samples: string[] = [],
  relations: string[] = [],
) => ({ key, label: key.replace(/`|^.*:/g, ""), kinds, relations, value, count, samples });
const fn = (kind: string, signature: string) => ({
  name: signature.split("(")[0],
  signature,
  summary: signature,
  class: kind,
});

const VOCABULARY: CypherVocabulary = {
  kinds: [
    name("Resource", "file", 1397),
    name("Collection", "folder", 298),
    name("Tag", "tag", 40),
  ],
  relations: [
    name("contains", "contains", 1702),
    name("HAS_TAG", "has tag", 410),
    name("links_to", "links to", 322),
    name("`okf:about`", "about", 9),
  ],
  joins: [
    { relation: "contains", from: "Collection", to: "Resource", count: 1404 },
    { relation: "HAS_TAG", from: "Resource", to: "Tag", count: 410 },
    { relation: "links_to", from: "Resource", to: "Resource", count: 322 },
    { relation: "contains", from: "Collection", to: "Collection", count: 298 },
    { relation: "`okf:about`", from: "Resource", to: "Collection", count: 9 },
  ],
  properties: [
    property("name", "text", ["Resource", "Collection"], 1695),
    property("status", "text", ["Resource"], 153, ["'draft'", "'final'", "'sent'"]),
    property("started", "date", ["Resource"], 12, ["'2026-01-03'"]),
    property("pages", "number", ["Resource"], 80, ["1", "12"]),
    property("reviewed", "boolean", ["Resource"], 7),
    property("tags", "list", ["Resource"], 410),
    property("color", "text", ["Collection"], 5, ["'red'"]),
    property("text", "text", ["Tag"], 40),
    property("since", "date", [], 30, [], ["links_to"]),
  ],
  tags: [
    { text: "work", count: 30 },
    { text: "work/plan", count: 12 },
    { text: "harbor", count: 4 },
  ],
  functions: [
    fn("scalar", "toLower(text)"),
    fn("scalar", "date()"),
    fn("aggregate", "count(value)"),
    fn("aggregate", "collect(value)"),
    fn("procedure", "search.words(words, most) YIELD node, score"),
    fn("procedure", "search.meaning(words, most) YIELD node, score"),
    fn("procedure", "db.labels() YIELD label"),
  ],
};

/** `|` is the cursor. */
function at(marked: string, vocabulary: CypherVocabulary | null = VOCABULARY) {
  const cursor = marked.indexOf("|");
  const query = marked.replace("|", "");
  const found = completeAt(query, cursor, vocabulary);
  return { ...found, query, names: found.offers.map((offer) => offer.name) };
}

const NEXT = ["RETURN", "WITH", "MATCH", "OPTIONAL MATCH", "UNWIND", "CALL"];

interface Place {
  /** The first offers, in order. */
  first: string[];
  /** Nothing else is offered. */
  only?: true;
  /** What must not be there: it cannot follow. */
  never?: string[];
  /** Opens by itself. */
  opens: boolean;
}

/** Each place of EXPERIENCE.md's table and the ones between them. */
const PLACES: [string, Place][] = [
  // An empty field, and a clause word begun.
  ["|", { first: ["MATCH", "OPTIONAL MATCH", "CALL"], opens: false }],
  ["ma|", { first: ["MATCH"], never: ["CALL", "RETURN"], opens: true }],
  ["OPTIONAL |", { first: ["MATCH"], only: true, opens: true }],
  // A node.
  ["MATCH |", { first: ["(file:Resource)", "(folder:Collection)", "(tag:Tag)"], opens: true }],
  [
    "MATCH (|",
    { first: ["file:Resource", "folder:Collection", "tag:Tag"], only: true, opens: true },
  ],
  ["MATCH (fo|", { first: ["folder:Collection"], only: true, opens: true }],
  ["MATCH (n|", { first: [], opens: false }],
  ["MATCH (n:|", { first: ["Resource", "Collection", "Tag"], only: true, opens: true }],
  ["MATCH (n:|)", { first: ["Resource", "Collection", "Tag"], only: true, opens: true }],
  ["MATCH (n:col|", { first: ["Collection"], only: true, opens: true }],
  ["MATCH (n:fold|", { first: ["Collection"], only: true, opens: true }],
  [
    "MATCH (n:Resource {|",
    { first: ["name", "status", "started"], never: ["color", "text"], opens: true },
  ],
  ["MATCH (n:Resource {name: 'x', |", { first: ["status"], never: ["name"], opens: false }],
  ["MATCH (n:Resource {status: |", { first: ["draft", "final", "sent"], only: true, opens: true }],
  ["MATCH (n:Resource {status: 'f|'})", { first: ["final"], only: true, opens: true }],
  ["MATCH (:Tag {text: '|'})", { first: ["work", "work/plan", "harbor"], only: true, opens: true }],
  ["MATCH (:Tag {text: 'pl|", { first: ["work/plan"], only: true, opens: true }],
  // After a node, and a relation.
  [
    "MATCH (d:Collection) |",
    {
      first: ["-[:contains]->(file:Resource)"],
      never: ["-[:links_to]->(file:Resource)"],
      opens: false,
    },
  ],
  ["MATCH (d:Collection)-|", { first: ["-[:contains]->(file:Resource)"], opens: false }],
  ["MATCH (d:Collection)-[|", { first: ["contains"], opens: true }],
  ["MATCH (d:Collection)-[:|", { first: ["contains"], opens: true }],
  ["MATCH (f:Resource)-[:|", { first: ["HAS_TAG", "links_to", "okf:about"], opens: true }],
  ["MATCH (f:Resource)<-[:|", { first: ["contains", "links_to"], opens: true }],
  ["MATCH (f:Resource)-[:|]->(t:Tag)", { first: ["HAS_TAG"], opens: true }],
  ["MATCH (f:File)-[:li|", { first: ["links_to"], only: true, opens: true }],
  [
    "MATCH (d:Collection)-[:contains]|",
    { first: ["->(file:Resource)", "->(folder:Collection)"], only: true, opens: false },
  ],
  [
    "MATCH (f:Resource)<-[:contains]-|",
    { first: ["(folder:Collection)"], only: true, opens: false },
  ],
  [
    "MATCH (f:Resource)-[:HAS_TAG]->(|",
    { first: ["tag:Tag"], never: ["file:Resource"], opens: true },
  ],
  ["MATCH (f:Resource)-[:HAS_TAG]->(t:|", { first: ["Tag"], only: true, opens: true }],
  // Properties, by what the variable can be.
  [
    "MATCH (n:Resource) WHERE n.|",
    { first: ["name", "status"], never: ["color", "since", "text"], opens: true },
  ],
  ["MATCH (n:Resource) WHERE n.st|", { first: ["status", "started"], only: true, opens: true }],
  [
    "MATCH (d:Collection)-[:contains]->(x) WHERE d.|",
    { first: ["name", "color"], only: true, opens: true },
  ],
  ["MATCH (f)-[:HAS_TAG]->(t) RETURN t.|", { first: ["text"], only: true, opens: true }],
  ["MATCH (a:Resource)-[r:links_to]->(b) WHERE r.|", { first: ["since"], only: true, opens: true }],
  ["MATCH (n) RETURN n.|", { first: ["name", "status"], never: ["since"], opens: true }],
  // WHERE: variables, operators in words, functions.
  [
    "MATCH (n:Resource) WHERE |",
    { first: ["n", "n.name", "n.status"], never: ["count()", "search.words"], opens: true },
  ],
  ["MATCH (n:Resource) WHERE stat|", { first: ["n.status"], only: true, opens: true }],
  [
    "MATCH (n:Resource) WHERE n.status |",
    { first: ["=", "CONTAINS", "STARTS WITH", "IN"], opens: false },
  ],
  ["MATCH (n:Resource) WHERE n.status con|", { first: ["CONTAINS"], only: true, opens: true }],
  [
    "MATCH (n:Resource) WHERE n.pages |",
    { first: ["=", ">", "<"], never: ["CONTAINS"], opens: false },
  ],
  ["MATCH (n:Resource) WHERE n.started |", { first: [">", "<"], opens: false }],
  [
    "MATCH (n:Resource) WHERE n.status IS |",
    { first: ["NOT NULL", "NULL"], only: true, opens: true },
  ],
  ["MATCH (n:Resource) WHERE n.status STARTS |", { first: ["WITH"], only: true, opens: true }],
  [
    "MATCH (n:Resource) WHERE n.status = |",
    { first: ["draft", "final", "sent"], only: true, opens: true },
  ],
  [
    "MATCH (n:Resource) WHERE n.status = '|",
    { first: ["draft", "final", "sent"], only: true, opens: true },
  ],
  [
    "MATCH (n:Resource) WHERE n.status = '|'\nRETURN n",
    { first: ["draft", "final", "sent"], only: true, opens: true },
  ],
  [
    "MATCH (n:Resource) WHERE n.status IN ['draft', '|'",
    { first: ["draft", "final", "sent"], only: true, opens: true },
  ],
  ["MATCH (n:Resource) WHERE n.status <> 'f|", { first: ["final"], only: true, opens: true }],
  [
    "MATCH (n:Resource) WHERE toLower(n.status) = toLower('|')",
    { first: ["draft", "final", "sent"], only: true, opens: true },
  ],
  [
    "MATCH (n:Resource) WHERE n.reviewed = |",
    { first: ["true", "false"], only: true, opens: true },
  ],
  [
    "MATCH (n:Resource) WHERE '|' IN n.tags",
    { first: ["work", "work/plan", "harbor"], only: true, opens: true },
  ],
  [
    "MATCH (n:Resource) WHERE n.status = 'draft' |",
    { first: ["AND", "OR", "RETURN"], never: ["=", "CONTAINS"], opens: false },
  ],
  ["MATCH (n:Resource) WHERE n.status = 'draft' AND |", { first: ["n", "n.name"], opens: true }],
  ["MATCH (n:Resource) WHERE NOT (n)-[:|", { first: ["HAS_TAG", "links_to"], opens: true }],
  ["MATCH (n:Resource) WHERE EXISTS { (n)-[:|", { first: ["HAS_TAG", "links_to"], opens: true }],
  ["MATCH (n:Resource) WHERE any(t IN n.tags WHERE |", { first: ["n", "t"], opens: true }],
  // A part out of its place, or one left out: what it wants is known, and nothing hangs.
  ["MATCH (n) LIMIT |", { first: ["10", "25", "100"], only: true, opens: true }],
  ["MATCH (n) WHERE n.x = 1 ORDER BY |", { first: ["n"], opens: true }],
  ["CALL db.labels() YIELD label LIMIT |", { first: ["10"], opens: true }],
  ["MATCH (n) RETURN n LIMIT 5 ORDER BY |", { first: ["n"], opens: true }],
  ["OPTIONAL (|", { first: [], opens: false }],
  ["YIELD YIELD SKIP |", { first: [], opens: false }],
  // RETURN, WITH, ORDER BY: variables, names given, aggregates.
  [
    "MATCH (n:Resource) RETURN |",
    { first: ["n", "count()", "collect()"], never: ["search.words"], opens: true },
  ],
  ["MATCH (n:Resource) RETURN n, cou|", { first: ["count()"], only: true, opens: true }],
  [
    "MATCH (n:Resource) RETURN n |",
    { first: ["AS", "ORDER BY", "LIMIT"], never: ["WHERE", "MATCH"], opens: false },
  ],
  [
    "MATCH (n:Resource) RETURN n.status AS s, count(n) AS many ORDER BY |",
    { first: ["s", "many"], never: ["n", "search.words"], opens: true },
  ],
  [
    "MATCH (n:Resource) RETURN n.status AS state ORDER BY sta|",
    { first: ["state", "n.status"], opens: true },
  ],
  [
    "MATCH (n:Resource) RETURN n ORDER BY n.name |",
    { first: ["DESC", "ASC", "LIMIT"], opens: false },
  ],
  ["MATCH (n:Resource) RETURN n LIMIT |", { first: ["10", "25", "100"], only: true, opens: true }],
  [
    "MATCH (n:Resource) WITH n AS doc WHERE |",
    { first: ["doc", "doc.name"], never: ["n"], opens: true },
  ],
  [
    "MATCH (n:Resource) WITH count(n) AS many |",
    { first: ["ORDER BY", "LIMIT", "SKIP", "WHERE"], opens: false },
  ],
  ["MATCH (n) RETURN n UNION |", { first: ["MATCH"], never: ["WHERE"], opens: true }],
  // Beside a count, only what is shown is left to order by: its new names first.
  [
    "MATCH (d:Collection)-[:contains]->(f:Resource) RETURN d, count(f) AS files ORDER BY |",
    { first: ["files", "d", "d.name", "d.color"], never: ["f", "f.name", "f.status"], opens: true },
  ],
  [
    "MATCH (d:Collection)-[:contains]->(f:Resource) RETURN DISTINCT d ORDER BY |",
    { first: ["d"], never: ["f"], opens: true },
  ],
  [
    "MATCH (d:Collection)-[:contains]->(f:Resource) WITH d, count(f) AS files ORDER BY |",
    { first: ["d", "files"], never: ["f"], opens: true },
  ],
  // After EXISTS only its bracket.
  ["MATCH (n) WHERE EXISTS |", { first: ["{ … }"], only: true, opens: true }],
  ["MATCH (n) WHERE NOT EXISTS |", { first: ["{ … }"], only: true, opens: true }],
  ["MATCH (n:Resource) RETURN n {.|", { first: ["name", "status"], opens: true }],
  // CALL.
  ["CALL |", { first: ["search.words", "search.meaning", "db.labels"], only: true, opens: true }],
  ["CALL search.m|", { first: ["search.meaning"], only: true, opens: true }],
  ["CALL search.words('x', 5) |", { first: ["YIELD"], opens: false }],
  ["CALL search.words('x', 5) YIELD |", { first: ["node", "score"], only: true, opens: true }],
  ["CALL search.words('x', 5) YIELD node, score |", { first: ["WHERE", "RETURN"], opens: false }],
  ["CALL search.words('x', 5) YIELD node RETURN node.|", { first: ["name"], opens: true }],
  // Nowhere to help.
  ["MATCH (n) RETURN 'any wo|", { first: [], only: true, opens: false }],
  ["// a wor|", { first: [], only: true, opens: false }],
  ["MATCH (n)) RETURN |", { first: ["n"], opens: true }],
];

describe("completeAt", () => {
  it("is asked at 60 places or more, half of them unfinished", () => {
    expect(PLACES.length).toBeGreaterThanOrEqual(60);
    const unfinished = PLACES.filter(([marked]) => marked.endsWith("|"));
    expect(unfinished.length).toBeGreaterThanOrEqual(PLACES.length / 2);
  });

  it.each(PLACES)("%s", (marked, { first, only, never = [], opens }) => {
    const { names, opens: does } = at(marked);
    expect(names.slice(0, only ? undefined : first.length)).toEqual(first);
    for (const name of never) expect(names).not.toContain(name);
    expect(does).toBe(opens);
  });

  it("offers no clause that writes, anywhere", () => {
    for (const [marked] of PLACES) {
      for (const name of at(marked).names) {
        expect(name).not.toMatch(/^(CREATE|MERGE|SET|DELETE|DETACH|REMOVE|DROP|LOAD|FOREACH)\b/);
      }
    }
  });

  it("reads any words in any order and comes back", () => {
    const words =
      "MATCH OPTIONAL WHERE RETURN WITH ORDER BY SKIP LIMIT UNION CALL YIELD AS CASE END ( ) [ ] { } : . , - < > = 'a' n 1 | * EXISTS NOT IN".split(
        " ",
      );
    let seed = 7;
    const next = () => {
      seed = (seed * 48271) % 2147483647;
      return words[seed % words.length];
    };
    for (let i = 0; i < 3000; i += 1) {
      const query = Array.from({ length: 1 + (i % 9) }, next).join(" ");
      expect(() => completeAt(query, query.length, VOCABULARY)).not.toThrow();
      expect(() => completeAt(`${query} `, query.length + 1, VOCABULARY)).not.toThrow();
    }
  });

  it("compares no list as if it were one value", () => {
    expect(at("MATCH (n:Resource) WHERE n.|").names).toContain("tags");
    expect(at("MATCH (n:Resource) WHERE n.| = 'x'").names).not.toContain("tags");
    expect(at("MATCH (n:Resource) WHERE n.tags |").names).not.toContain("=");
    expect(at("MATCH (n:Resource) WHERE n.tags = '|'").names).toEqual([]);
  });

  it("offers every clause that may follow WHERE, and no other", () => {
    const clauses = at("MATCH (n) WHERE n.x = 1 |").offers.filter(({ is }) => is === "clause");
    expect(clauses.map(({ name }) => name)).toEqual(NEXT);
  });

  it("says what each is, in words, and how many there are", () => {
    const [collection] = at("MATCH (n:col|").offers;
    expect(collection).toMatchObject({ is: "kind", words: "folder", count: 298 });
    const [contains] = at("MATCH (d:Collection)-[:|").offers;
    expect(contains.words).toBe("folder → file, folder → folder");
    const [status] = at("MATCH (n:Resource) WHERE n.st|").offers;
    expect(status).toMatchObject({ words: "text on files · draft, final, sent", count: 153 });
  });
});

describe("beside what is written already", () => {
  const NONE: string[] = [];
  it.each<[string, string[]]>([
    // The second word, the colon, the kind, the brackets: none is written twice.
    ["MATCH (n:Resource {sta|: 'draft'})", ["status", "started"]],
    ["MATCH (fi|:Resource) RETURN 1", ["file"]],
    ["MATCH (|:Resource) RETURN 1", ["file"]],
    ["CALL search.w|('x', 5) YIELD node RETURN node", ["search.words"]],
    ["MATCH (n) RETURN toLo|(n.name)", ["toLower"]],
    ["MATCH (n) WHERE EXIS| { (n)-->() } RETURN n", ["EXISTS"]],
    // Nothing goes where something stands.
    ["MATCH (d:Collection)-[:|contains]->(f) RETURN d", NONE],
    ["MATCH (d:Collection)-[|:contains]->(f) RETURN d", NONE],
    ["MATCH (n:|Resource) RETURN n", NONE],
    ["MATCH (d)-| [:contains]->(f) RETURN d", NONE],
    ["MATCH (n) WHERE n.status | = 'draft' RETURN n", NONE],
    ["MATCH (n) WHERE n.status = | 'draft' RETURN n", NONE],
    ["MATCH (n) RETURN |n", NONE],
  ])("%s", (marked, written) => {
    const { offers } = at(marked);
    const what = offers.filter(({ is }) => is !== "clause").map(({ insert }) => insert.trim());
    expect(what).toEqual(written);
  });

  it("writes the first word where the second is written", () => {
    expect(at("MATCH (n:Resource) RETURN n ORD| BY n.name").offers[0].insert).toBe("ORDER");
    expect(at("OPT| MATCH (n)").offers[0].insert).toBe("OPTIONAL");
  });

  it("leaves the lines after a text that has no end where they are", () => {
    const { query, from, to } = at("MATCH (n:Resource) WHERE n.status = 'fi|\nRETURN n.name = 'x'");
    expect(query.slice(from, to)).toBe("'fi");
  });
});

it("tells two properties whose names end the same apart", () => {
  const two = [
    property("description", "text", ["Resource"], 5, ["'own'"]),
    property("`okf:description`", "text", ["Resource"], 9, ["'theirs'"]),
  ];
  const names = { ...VOCABULARY, properties: two };
  const [own, theirs] = ["description", "`okf:description`"].map(
    (key) => at(`MATCH (n:Resource) WHERE n.${key} = |`, names).names,
  );
  expect([own, theirs]).toEqual([["own"], ["theirs"]]);
});

it("asks a map only whether it is there", () => {
  const extra = property("extra", "map", ["Resource"], 9);
  const names = { ...VOCABULARY, properties: [...VOCABULARY.properties, extra] };
  const { names: words } = at("MATCH (n:Resource) WHERE n.extra |", names);
  expect(words.slice(0, 2)).toEqual(["IS NOT NULL", "IS NULL"]);
  for (const word of ["=", "CONTAINS", "STARTS WITH"]) expect(words).not.toContain(word);
});

it("answers nothing, and at once, however deep the brackets go", () => {
  for (const [open, close] of ["()", "[]"]) {
    const deep = `MATCH (n) RETURN ${open.repeat(3000)}n`;
    expect(at(`${deep}|${close.repeat(3000)}`).offers).toEqual([]);
    expect(shapeOf(deep, VOCABULARY.joins).whole).toBe(false);
  }
  expect(at("MATCH (n) RETURN ((((((((((|").names).toContain("n");
});

describe("what is written", () => {
  const write = (marked: string, pick = 0) => {
    const { query, from, to, offers } = at(marked);
    const { insert, cursor = insert.length } = offers[pick];
    return `${query.slice(0, from)}${insert.slice(0, cursor)}|${insert.slice(cursor)}${query.slice(to)}`;
  };

  it.each([
    ["ma|", "MATCH |"],
    ["MATCH (n:fold|)", "MATCH (n:Collection|)"],
    ["MATCH (|)", "MATCH (file:Resource|)"],
    [
      "MATCH (file:Resource)-[:links_to]->(|)",
      "MATCH (file:Resource)-[:links_to]->(file2:Resource|)",
    ],
    ["MATCH (f:Resource)-[|]", "MATCH (f:Resource)-[:HAS_TAG|]"],
    ["MATCH (f:Resource)-[:abo|]", "MATCH (f:Resource)-[:`okf:about`|]"],
    ["MATCH (d:Collection)-|", "MATCH (d:Collection)-[:contains]->(file:Resource)|"],
    ["MATCH (n:Resource {na|})", "MATCH (n:Resource {name: |})"],
    ["MATCH (n:Resource) WHERE n.status = |", "MATCH (n:Resource) WHERE n.status = 'draft'|"],
    ["MATCH (n:Resource) WHERE n.status = 'se|'", "MATCH (n:Resource) WHERE n.status = 'sent'|"],
    ["MATCH (n:Resource) WHERE stat|", "MATCH (n:Resource) WHERE n.status|"],
    ["MATCH (n) RETURN cou|", "MATCH (n) RETURN count(|)"],
    ["CALL mean|", "CALL search.meaning('|') YIELD node, score"],
    ["CALL search.wo|", "CALL search.words('|') YIELD node, score"],
  ])("%s", (marked, written) => expect(write(marked)).toBe(written));
});

describe("names of things", () => {
  it("asks the drives for a title where a query names a thing, of the right sort", () => {
    expect(at("MATCH (d:Collection {name: 'har|'})").titles).toEqual({
      text: "har",
      collection: true,
    });
    expect(at("MATCH (f:File) WHERE f.title = '|").titles).toEqual({ text: "", collection: false });
    expect(at("MATCH (x {name: 'O\\'B|'})").titles).toEqual({ text: "O'B", collection: null });
    expect(at("MATCH (n:Resource) WHERE toLower(n.name) CONTAINS toLower('h|')").titles?.text).toBe(
      "h",
    );
    expect(at("MATCH (f:Resource) WHERE f.status = '|").titles).toBeNull();
    expect(at("MATCH (t:Tag) WHERE t.name = '|").titles).toBeNull();
  });
});

it("has the language and the query's own names while the drives' are being read", () => {
  expect(at("MATCH (n) W|", null).names).toEqual(["WHERE", "WITH"]);
  expect(at("MATCH (n)-[r]->(m) RETURN |", null).names.slice(0, 3)).toEqual(["n", "r", "m"]);
  expect(at("MATCH (n:|", null).names).toEqual([]);
});
