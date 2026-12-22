/** A name clicked in the list, written where the cursor is (EXPERIENCE.md › Look it up). */
import { describe, expect, it } from "vitest";
import { readVocabulary } from "../../../../dev/river-cypher-fixture";
import { RIVER_DOMAIN } from "../../../../dev/river-fixture";
import { fromQuery } from "./sentence";
import { type Named, writeName } from "./write-name";

const NAMES = readVocabulary({ target: RIVER_DOMAIN });
const FOLDER: Named = { is: "kind", name: "Collection" };
const CONTAINS: Named = { is: "relation", name: "contains" };
const STATUS: Named = { is: "property", name: "status" };
const WORK: Named = { is: "tag", name: "work" };

/** The query after the click, `|` where the cursor is. */
function clicked(marked: string, named: Named): string {
  const at = marked.indexOf("|");
  const query = marked.replace("|", "");
  const { from, to, insert, cursor } = writeName(query, at, named, NAMES);
  const written = query.slice(0, from) + insert + query.slice(to);
  return `${written.slice(0, cursor)}|${written.slice(cursor)}`;
}

describe("in an empty field a name is a whole question", () => {
  it.each([
    [FOLDER, "MATCH (folder:Collection)\nRETURN folder\nORDER BY folder.name|"],
    [CONTAINS, "MATCH (folder:Collection)-[:contains]->(file:Resource)\nRETURN folder, file|"],
    [STATUS, "MATCH (file:Resource)\nWHERE file.status = '|'\nRETURN file\nORDER BY file.name"],
    [WORK, "MATCH (thing)-[:HAS_TAG]->(:Tag {text: 'work'})\nRETURN thing|"],
  ])("$0.name", (named, written) => expect(clicked("|", named)).toBe(written));

  it("that the builder goes on from", () => {
    expect(fromQuery(clicked("|", FOLDER).replace("|", ""), NAMES)).toMatchObject({
      find: "Collection",
    });
  });
});

const FILES = "MATCH (file:Resource)";

it("asks whether a list holds a value, and writes a relation's property on the relation", () => {
  const tags: Named = { is: "property", name: "tags" };
  expect(clicked("|", tags)).toContain("WHERE '|' IN file.tags");
  expect(clicked(`${FILES} WHERE |`, tags)).toBe(`${FILES} WHERE '|' IN file.tags`);
  const since = { ...NAMES.properties[0], key: "since", kinds: [], relations: ["links_to"] };
  const names = { ...NAMES, properties: [...NAMES.properties, since] };
  expect(writeName("", 0, { is: "property", name: "since" }, names).insert).toBe(
    "MATCH (file:Resource)-[link:links_to]->(other:Resource)\nWHERE link.since = ''\nRETURN *",
  );
});

describe("in a query it takes the form that fits", () => {
  it.each<[string, Named, string]>([
    ["MATCH (n:|)", FOLDER, "MATCH (n:Collection|)"],
    ["MATCH (|)", FOLDER, "MATCH (folder:Collection|)"],
    ["MATCH |", FOLDER, "MATCH (folder:Collection)|"],
    ["MATCH (folder)|", FOLDER, "MATCH (folder), (folder2:Collection)|"],
    ["MATCH (|), (folder)", FOLDER, "MATCH (folder2:Collection|), (folder)"],
    ["MATCH (:Tag {text: '|'})", { is: "tag", name: "a|b" }, "MATCH (:Tag {text: 'a|b'|})"],
    ["MATCH (d:Collection)-[:|]", CONTAINS, "MATCH (d:Collection)-[:contains|]"],
    ["MATCH (d:Collection)-[|]", CONTAINS, "MATCH (d:Collection)-[:contains|]"],
    [`${FILES}|`, CONTAINS, `${FILES}<-[:contains]-(folder:Collection)|`],
    ["MATCH (|)", CONTAINS, "MATCH (folder:Collection)-[:contains]->(file:Resource|)"],
    [`${FILES} WHERE file.|`, STATUS, `${FILES} WHERE file.status|`],
    [`${FILES} WHERE |`, STATUS, `${FILES} WHERE file.status = '|'`],
    [`${FILES} WHERE file|`, STATUS, `${FILES} WHERE file.status|`],
    [`MATCH (file:Resource {|})`, STATUS, "MATCH (file:Resource {status: |})"],
    [`${FILES} WHERE |`, WORK, `${FILES} WHERE 'work' IN file.tags|`],
    ["MATCH (:Tag {text: '|'})", WORK, "MATCH (:Tag {text: 'work'|})"],
    [`${FILES}\nRETURN file|`, STATUS, `${FILES}\nRETURN file, file.status|`],
  ])("%s + $1.name", (marked, named, written) => expect(clicked(marked, named)).toBe(written));
});

describe("where it cannot stand it joins the part it belongs to", () => {
  it.each<[string, Named, string]>([
    [`${FILES}\nRETURN file|`, FOLDER, `${FILES}, (folder:Collection)|\nRETURN file`],
    [`${FILES}\nRETURN file|`, CONTAINS, `${FILES}<-[:contains]-(folder:Collection)|\nRETURN file`],
    [`${FILES}\nRETURN file|`, WORK, `${FILES}\nWHERE 'work' IN file.tags|\nRETURN file`],
    [
      `${FILES}\nWHERE file.pages = 1\nRETURN file|`,
      WORK,
      `${FILES}\nWHERE file.pages = 1\n  AND 'work' IN file.tags|\nRETURN file`,
    ],
    [
      `${FILES}\nRETURN file LIMIT 5|`,
      STATUS,
      `${FILES}\nWHERE file.status = '|'\nRETURN file LIMIT 5`,
    ],
  ])("%s + $1.name", (marked, named, written) => expect(clicked(marked, named)).toBe(written));
});

it("puts one kind for another, and one property, where the cursor is on it", () => {
  expect(clicked("MATCH (file:Resource|)", FOLDER)).toBe("MATCH (file:Collection|)");
  expect(clicked(`${FILES} WHERE file.pages|`, STATUS)).toBe(`${FILES} WHERE file.status|`);
});

it("never takes any other word a person wrote away", () => {
  const words = (text: string) => text.match(/[\w']+/g) ?? [];
  for (const query of [
    FILES,
    `${FILES} RETURN file`,
    `${FILES} WHERE file.pages > 1 RETURN file`,
  ]) {
    for (let at = 0; at <= query.length; at += 1) {
      // Inside a word, that word is what is being written.
      if (/\w/.test(query[at - 1] ?? "") && /\w/.test(query[at] ?? "")) continue;
      for (const named of [FOLDER, CONTAINS, STATUS, WORK]) {
        const on = /([:.])\w+$/.exec(query.slice(0, at))?.[1];
        if ((on === ":" && named === FOLDER) || (on === "." && named === STATUS)) continue;
        const marked = `${query.slice(0, at)}|${query.slice(at)}`;
        const after = words(clicked(marked, named).replace("|", ""));
        for (const word of words(query)) {
          expect(after.join(" "), `${marked} + ${named.name}`).toContain(word);
        }
      }
    }
  }
});
