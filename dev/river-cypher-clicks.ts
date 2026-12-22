/**
 * Queries that run, and the names of the drive they are about: what a click on a name is tried on,
 * at every place of every query (`cypher/write-name.test.ts`).
 *
 * The drive is the one `keeper-cypher`'s own tests ask (`crates/keeper-cypher/tests/common`), so the
 * engine can be asked about every result: on 22 December 2026 it took all of them.
 */
import type { CypherVocabulary } from "@/components/graph-journey/cypher/contract";
import type { Named } from "@/components/graph-journey/cypher/write-name";

const name = (name: string, label: string) => ({ name, label, count: 1 });
const property = (
  key: string,
  value: string,
  kinds: string[],
  samples: string[] = [],
  relations: string[] = [],
) => ({ key, label: key.replace(/_/g, " "), value, kinds, relations, samples, count: 1 });
const join = (relation: string, from: string, to: string) => ({ relation, from, to, count: 1 });

export const CLICK_NAMES: CypherVocabulary = {
  kinds: [
    name("Collection", "folder"),
    name("Resource", "file"),
    name("Tag", "tag"),
    name("Concept", "Concept"),
  ],
  relations: [
    name("contains", "contains"),
    name("links_to", "links to"),
    name("HAS_TAG", "has tag"),
    name("about", "about"),
  ],
  joins: [
    join("contains", "Collection", "Resource"),
    join("contains", "Collection", "Collection"),
    join("links_to", "Resource", "Resource"),
    join("HAS_TAG", "Resource", "Tag"),
    join("about", "Resource", "Concept"),
  ],
  properties: [
    property("name", "text", ["Collection", "Resource", "Tag", "Concept"]),
    property("status", "text", ["Resource"], ["'draft'", "'done'"]),
    property("importance", "number", ["Resource", "Concept"], ["80"]),
    property("date", "date", ["Resource"]),
    property("tags", "list", ["Resource"]),
    property("extra", "map", ["Resource"]),
    property("extension", "text", ["Resource"], ["'md'"]),
    property("text", "text", ["Tag"]),
    property("order_key", "text", [], ["'a'"], ["contains"]),
  ],
  tags: [
    { text: "work", count: 2 },
    { text: "plan", count: 1 },
  ],
  functions: [
    { name: "count", signature: "count(value)", summary: "How many", class: "aggregate" },
    { name: "toLower", signature: "toLower(text)", summary: "Small letters", class: "scalar" },
    {
      name: "search.words",
      signature: "search.words(words, most) YIELD node, score",
      summary: "By words",
      class: "procedure",
    },
  ],
};

/** One of every sort there is, and of every kind of value. */
export const CLICKS: readonly Named[] = [
  ...CLICK_NAMES.kinds.map(({ name }): Named => ({ is: "kind", name })),
  ...CLICK_NAMES.relations.map(({ name }): Named => ({ is: "relation", name })),
  ...CLICK_NAMES.properties.map(({ key }): Named => ({ is: "property", name: key })),
  { is: "tag", name: "work" },
];

export const CLICK_QUERIES: readonly string[] = [
  "MATCH (file:Resource) WHERE file.status = 'draft' RETURN file",
  "MATCH (file:Resource)\nWHERE file.status = 'draft'\nRETURN file\nORDER BY file.name",
  "MATCH (file:Resource) RETURN file",
  "MATCH (n) RETURN n",
  "MATCH (folder:Collection)-[:contains]->(file:Resource)\nRETURN folder, count(file) AS files\nORDER BY files DESC\nLIMIT 25",
  "MATCH (folder:Collection {name: 'Notes'})-[:contains*]->(thing)\nRETURN DISTINCT thing\nORDER BY thing.name",
  "MATCH (a:Resource)-[r:links_to]->(b) WHERE a.importance > 5 OR b.name = 'x' RETURN a, r, b",
  "MATCH (a:Resource)<-[:links_to]-(b:Resource), (c:Tag) RETURN a.name AS one, c.text",
  "MATCH (thing)-[:HAS_TAG]->(:Tag {text: 'work'})\nOPTIONAL MATCH (thing)-[:links_to]->(other)\nRETURN thing, collect(other) AS links\nORDER BY thing.name",
  "MATCH (note:Resource)\nWHERE note.extension = 'md'\n  AND NOT EXISTS { MATCH (note)-[:links_to]-() }\nRETURN note\nORDER BY note.name",
  "MATCH (one {name: 'Plan'}), (two {name: 'Report'}),\n  path = shortestPath((one)-[*..8]-(two))\nRETURN path",
  "MATCH (:Tag {text: 'work'})<-[:HAS_TAG]-(thing)-[:HAS_TAG]->(other:Tag)\nRETURN other.text AS tag, count(DISTINCT thing) AS together",
  "MATCH (d:Collection)-[]->(x) RETURN d, x",
  "MATCH (d:Collection)-->(x) RETURN *",
  "MATCH () RETURN count(*)",
  "MATCH (n:Resource) WITH n, count(*) AS c WHERE c > 0 RETURN n, c",
  "MATCH (n:Resource) WITH n ORDER BY n.name LIMIT 5 MATCH (d:Collection)-[:contains]->(n) RETURN d, n",
  "MATCH (n:Resource) WITH n AS file RETURN file SKIP 1 LIMIT 2",
  "MATCH (n:Resource) RETURN n.name UNION MATCH (t:Tag) RETURN t.text AS `n.name`",
  "MATCH (n:Resource) RETURN n UNION ALL MATCH (n:Collection) WHERE n.name = 'Notes' RETURN n",
  "CALL db.labels()",
  "CALL db.labels() YIELD label RETURN label",
  "CALL db.labels() YIELD label WHERE label STARTS WITH 'C' RETURN label",
  "UNWIND [1, 2, 3] AS x RETURN x + 1 AS y",
  "RETURN 1 AS one",
  "MATCH (n:Resource) WHERE any(t IN n.tags WHERE t = 'work') RETURN n",
  "MATCH (n:Resource) RETURN [t IN n.tags WHERE t <> 'x' | toUpper(t)] AS tags",
  "MATCH (n:Resource) WHERE 'work' IN n.tags AND n.date > '2026-01-01' RETURN n.date",
  "MATCH (n:Resource) RETURN CASE WHEN n.importance > 50 THEN 'high' ELSE 'low' END AS band, n",
  "MATCH (n:Resource) WHERE n.status IS NOT NULL AND NOT n.name CONTAINS 'x' RETURN n.name, n.status",
  "MATCH (n:Resource)-[:about|links_to]->(m) RETURN m",
  "MATCH (n:Resource) WHERE (n)-[:links_to]->() RETURN n",
  "MATCH (n:Resource) // the files\nRETURN n /* all */",
  "MATCH (n:Resource)RETURN n",
  "MATCH (n:Resource) WHERE n.name = 'O\\'Brien' OR (n.importance = 1 AND n.name <> 'a') RETURN DISTINCT n",
  "match (n:File) where n.name starts with 'P' return n order by n.name desc",
  "MATCH (`my file`:Resource) RETURN `my file`",
  "MATCH (x:Collection|Resource) RETURN x.name AS name, x.kind AS kind",
  "MATCH (a)-[:contains]->(b)-[:links_to]->(c) WHERE c.name = 'two\nlines' RETURN a, b, c",
  "MATCH (n:Resource) WITH n, n.name AS name WHERE name = 'a' OR name = 'b' RETURN name, n ORDER BY name",
  "MATCH (n:Resource) WITH *, 1 AS one RETURN n, one",
  "MATCH (n:Resource) WHERE EXISTS { (n)-[:links_to]->(m) WHERE m.name = 'x' } RETURN n",
  "MATCH (n:Resource) WHERE NOT (n)-[:links_to]->(:Resource) XOR n.name = 'q' RETURN n.name AS name ORDER BY name LIMIT 3",
  "MATCH (d:Collection) OPTIONAL MATCH (d)-[c:contains]->(f:Resource) WHERE f.status = 'draft' RETURN d.name, count(f), collect(f.name)[0..3]",
  "MATCH p = (a:Resource)-[:links_to*1..3]->(b:Resource) WHERE length(p) > 1 RETURN nodes(p), p",
  "UNWIND ['a', 'b'] AS name MATCH (n {name: name}) RETURN n",
  "MATCH (n:Resource) RETURN DISTINCT n.status AS status ORDER BY status DESC SKIP 1",
  "MATCH (n:Resource {status: 'draft', importance: 80}) RETURN n;",
  "MATCH (n:Resource) RETURN n{.name}",
  "MATCH (end:Resource)-[:links_to]->(start) RETURN end, start",
  "MATCH (t:Tag) WHERE t.text = 'work' MATCH (n)-[:HAS_TAG]->(t) RETURN n",
  "MATCH (n) RETURN * UNION MATCH (n) RETURN *",
  "MATCH (n:Resource) RETURN reduce(total = 0, t IN n.tags | total + 1) AS many",
];
