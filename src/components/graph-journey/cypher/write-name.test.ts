/** A name clicked in the list, written into the query (EXPERIENCE.md › Look it up). */
import { describe, expect, it } from "vitest";
import { CLICK_NAMES, CLICK_QUERIES, CLICKS } from "../../../../dev/river-cypher-clicks";
import { edited } from "./language";
import { shapeOf } from "./place";
import { fromQuery } from "./sentence";
import { type Named, writeName } from "./write-name";

const FOLDER: Named = { is: "kind", name: "Collection" };
const CONTAINS: Named = { is: "relation", name: "contains" };
const LINKS: Named = { is: "relation", name: "links_to" };
const STATUS: Named = { is: "property", name: "status" };
const WORK: Named = { is: "tag", name: "work" };
const property = (name: string): Named => ({ is: "property", name });

/** The query after the click, `|` where the cursor is, or on both sides of what is selected. */
function clicked(marked: string, named: Named, names = CLICK_NAMES): string {
  const at = marked.indexOf("|");
  const query = marked.replace("|", "");
  const { edits, from, to } = writeName(query, at, named, names);
  const written = edited(query, edits);
  const selected = to > from ? `${written.slice(from, to)}|` : "";
  return `${written.slice(0, from)}|${selected}${written.slice(to)}`;
}

describe("in an empty field a name is a whole question", () => {
  it.each<[Named, string]>([
    [FOLDER, "MATCH (folder:Collection)\nRETURN folder\nORDER BY folder.name|"],
    [CONTAINS, "MATCH (folder:Collection)-[:contains]->(file:Resource)\nRETURN folder, file|"],
    [LINKS, "MATCH (file:Resource)-[:links_to]->(other:Resource)\nRETURN file, other|"],
    [STATUS, "MATCH (file:Resource)\nWHERE file.status = '|'\nRETURN file\nORDER BY file.name"],
    [
      property("importance"),
      "MATCH (file:Resource)\nWHERE file.importance = |0|\nRETURN file\nORDER BY file.name",
    ],
    [
      property("tags"),
      "MATCH (file:Resource)\nWHERE '|' IN file.tags\nRETURN file\nORDER BY file.name",
    ],
    [
      property("order_key"),
      "MATCH (folder:Collection)-[link:contains]->(file:Resource)\nWHERE link.order_key = '|'\nRETURN *",
    ],
    [WORK, "MATCH (thing)-[:HAS_TAG]->(:Tag {text: 'work'})\nRETURN thing|"],
  ])("$0.name", (named, written) => expect(clicked("|", named)).toBe(written));

  it("that the builder goes on from", () => {
    const query = clicked("|", FOLDER).replace("|", "");
    expect(fromQuery(query, CLICK_NAMES)).toMatchObject({ find: "Collection" });
  });
});

const FILES = "MATCH (file:Resource)";

describe("in a gap it takes the form that fits", () => {
  it.each<[string, Named, string]>([
    ["MATCH (n:|)", FOLDER, "MATCH (n:Collection|)"],
    ["MATCH (n:col|)", FOLDER, "MATCH (n:Collection|)"],
    ["MATCH (n:fol|)", FOLDER, "MATCH (n:Collection|)"],
    ["MATCH (|)", FOLDER, "MATCH (folder:Collection|)"],
    ["MATCH |", FOLDER, "MATCH (folder:Collection)|"],
    ["MATCH (|), (folder)", FOLDER, "MATCH (folder2:Collection|), (folder)"],
    ["MATCH (:Tag {text: '|'})", { is: "tag", name: "a|b" }, "MATCH (:Tag {text: 'a|b|'})"],
    ["MATCH (:Tag {text: 'wo|'})", WORK, "MATCH (:Tag {text: 'work|'})"],
    ["MATCH (d:Collection)-[:|]", CONTAINS, "MATCH (d:Collection)-[:contains|]"],
    ["MATCH (d:Collection)-[|]", CONTAINS, "MATCH (d:Collection)-[:contains|]"],
    ["MATCH (|)", CONTAINS, "MATCH (folder:Collection)-[:contains]->(file:Resource|)"],
    [`${FILES} WHERE file.|`, STATUS, `${FILES} WHERE file.status|`],
    [`${FILES} WHERE |`, STATUS, `${FILES} WHERE file.status = '|'`],
    [`${FILES} WHERE sta|`, STATUS, `${FILES} WHERE file.status = '|'`],
    [`${FILES} WHERE file|`, STATUS, `${FILES} WHERE file.status = '|'`],
    ["MATCH (file:Resource {|})", STATUS, "MATCH (file:Resource {status: '|'})"],
    [`${FILES} WHERE |`, WORK, `${FILES} WHERE 'work' IN file.tags|`],
    [`${FILES} WHERE |`, property("extra"), `${FILES} WHERE file.extra IS NOT NULL|`],
    [`${FILES}\nRETURN file|`, STATUS, `${FILES}\nRETURN file, file.status|`],
  ])("%s + $1.name", (marked, named, written) => expect(clicked(marked, named)).toBe(written));
});

describe("elsewhere it goes to the nearest part that takes it", () => {
  const RUNS = `${FILES} WHERE file.status = 'draft' RETURN file`;
  const AND = `${FILES} WHERE file.status = 'draft'\n  AND`;
  it.each<[string, Named, string]>([
    // The reviewer's: a word the cursor is in is somebody's.
    [RUNS.replace("WHERE", "WH|ERE"), FOLDER, RUNS.replace(") W", "), (folder:Collection)| W")],
    [
      RUNS.replace("RETURN", "RET|URN"),
      property("extension"),
      `${AND} file.extension = '|' RETURN file`,
    ],
    [RUNS.replace("draft", "dr|aft"), WORK, `${AND} 'work' IN file.tags| RETURN file`],
    [
      RUNS.replace("(file", "(fi|le"),
      property("extension"),
      `${AND} file.extension = '|' RETURN file`,
    ],
    [
      `${FILES}|\nWHERE file.importance = 1\nRETURN file`,
      STATUS,
      `${FILES}\nWHERE file.importance = 1\n  AND file.status = '|'\nRETURN file`,
    ],
    ["MATCH (n:Resource)|RETURN n", WORK, "MATCH (n:Resource)\nWHERE 'work' IN n.tags|\nRETURN n"],
    [
      `${FILES}\nRETURN file\nORDER BY file.name|`,
      STATUS,
      `${FILES}\nWHERE file.status = '|'\nRETURN file\nORDER BY file.name`,
    ],
    // A node with no kind gets it; one with a kind stands beside another.
    ["MATCH (n|) RETURN n", FOLDER, "MATCH (n:Collection|) RETURN n"],
    ["MATCH (fo|lder) RETURN folder", FOLDER, "MATCH (folder:Collection|) RETURN folder"],
    [`${FILES}\nRETURN fi|le`, FOLDER, `${FILES}, (folder:Collection)|\nRETURN file`],
    // A relation goes on from the end of a path, never out of a shortest one.
    [`${FILES}\nRETURN file|`, CONTAINS, `${FILES}<-[:contains]-(folder:Collection)|\nRETURN file`],
    [
      "MATCH p = shortestPath((a)-[*]-(|b)) RETURN p",
      CONTAINS,
      "MATCH p = shortestPath((a)-[*]-(b)), (folder:Collection)-[:contains]->(file:Resource)| RETURN p",
    ],
    // An `OR` stays one thing beside the new condition.
    [
      `${FILES} WHERE file.name = 'a' OR file.name = 'b' RETURN file|`.replace(
        "RETURN file|",
        "RET|URN file",
      ),
      STATUS,
      `${FILES} WHERE (file.name = 'a' OR file.name = 'b')\n  AND file.status = '|' RETURN file`,
    ],
    // What nothing there has is asked for beside it.
    ["MATCH (t:Tag) RETURN t|", STATUS, "MATCH (t:Tag), (file:Resource {status: '|'}) RETURN t"],
    ["UNWIND [1] AS x RETURN x|", FOLDER, "UNWIND [1] AS x MATCH (folder:Collection)|\nRETURN x"],
    // A column would make the rows of a `UNION`, or a count, others than they are.
    [
      "MATCH (n:Resource) RETURN count(n)|",
      STATUS,
      "MATCH (n:Resource)\nWHERE n.status = '|' RETURN count(n)",
    ],
  ])("%s + $1.name", (marked, named, written) => expect(clicked(marked, named)).toBe(written));
});

it("clicks at every place of enough queries to mean something", () => {
  const clicks = CLICK_QUERIES.reduce((sum, query) => sum + (query.length + 1) * CLICKS.length, 0);
  expect(clicks).toBeGreaterThan(60_000);
});

// A test a query: all of them in one take longer than a test may on a busy machine.
it.each(
  CLICK_QUERIES,
)("leaves a query that runs one that runs, wherever a name is clicked: %s", (query) => {
  expect(shapeOf(query, CLICK_NAMES.joins).whole, query).toBe(true);
  const seen = new Set<string>();
  for (let at = 0; at <= query.length; at += 1) {
    for (const named of CLICKS) {
      const { edits, from, to } = writeName(query, at, named, CLICK_NAMES);
      const gone = edits.map((edit) => query.slice(edit.from, edit.to)).join("");
      const written = edited(query, edits);
      const said = `${query.slice(0, at)}|${query.slice(at)} + ${named.name}`;
      // No gap in a whole query holds half a word, so nothing goes at all.
      if (gone !== "") expect(gone, said).toBe("");
      if (from > to || to > written.length) expect([from, to], said).toEqual([]);
      if (seen.has(written)) continue;
      seen.add(written);
      if (!shapeOf(written, CLICK_NAMES.joins).whole) expect(written, said).toBe("a whole query");
    }
  }
});

it("takes only the half of a word it completes from a query that is not one yet", () => {
  for (const query of CLICK_QUERIES) {
    for (let end = 1; end < query.length; end += 3) {
      const half = query.slice(0, end);
      for (const named of CLICKS) {
        const { edits } = writeName(half, end, named, CLICK_NAMES);
        for (const edit of edits) {
          const gone = half.slice(edit.from, edit.to);
          if (gone === "") continue;
          const label =
            named.name === "Collection" ? "folder" : named.name === "Resource" ? "file" : "";
          const completes = [named.name, label].some((name) =>
            name.toLowerCase().startsWith(gone.toLowerCase()),
          );
          expect([edit.to, completes], `${half} + ${named.name}`).toEqual([end, true]);
        }
      }
    }
  }
});

it("answers at once where a name in backticks was never closed", () => {
  const query = "MATCH (`my note)-[:links_to]->(b:Resource)";
  for (let at = 0; at <= query.length; at += 1) {
    for (const named of CLICKS) {
      const written = edited(query, writeName(query, at, named, CLICK_NAMES).edits);
      for (const word of ["`my note)", "links_to", "Resource"]) expect(written).toContain(word);
    }
  }
});
