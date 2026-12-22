/** The builder's sentence and the query it is (E05-REQ-14). */
import { describe, expect, it } from "vitest";
import { readVocabulary, runCypher } from "../../../../dev/river-cypher-fixture";
import { RIVER_DOMAIN } from "../../../../dev/river-fixture";
import {
  type Comparison,
  type Condition,
  comparisonsFor,
  fieldsOf,
  find,
  fitted,
  fromQuery,
  inWords,
  ordersFor,
  type Sentence,
  SHOWS,
  type Show,
  showing,
  stepsFrom,
  toQuery,
  verb,
} from "./sentence";

const NAMES = readVocabulary({ target: RIVER_DOMAIN });
const CONTAIN = { relation: "contains", way: "out", kind: "Resource" } as const;
const named = (value: string, is: Comparison = "has", of = 0): Condition => ({
  of,
  key: "name",
  is,
  value,
});

/** Folders that contain files where name contains `Harbor`, how many of each. */
const HARBOR: Sentence = {
  find: "Collection",
  steps: [CONTAIN],
  where: [named("Harbor")],
  ...showing("each"),
};

describe("toQuery", () => {
  it("writes the contract's sentence", () => {
    expect(toQuery(HARBOR, NAMES)).toBe(`MATCH (folder:Collection)-[:contains]->(file:Resource)
WHERE toLower(folder.name) CONTAINS toLower('Harbor')
RETURN folder, count(file) AS files
ORDER BY files DESC
LIMIT 25`);
    expect(inWords(HARBOR, NAMES)).toBe(
      "Folders that contain files where folder name contains “Harbor”, how many of each",
    );
  });

  it("quotes and escapes, and leaves out a condition with no value yet", () => {
    const query = toQuery({ ...HARBOR, where: [named("O'Brien", "is"), named(" ")] }, NAMES);
    expect(query).toContain("WHERE folder.name = 'O\\'Brien'\nRETURN");
  });

  it("writes each comparison for the kind of value it is about", () => {
    const written = (key: string, is: Comparison, value: string) =>
      toQuery({ ...find("Resource"), where: [{ of: 0, key, is, value }] }, NAMES).split("\n")[1];
    expect(written("pages", "more", "12")).toBe("WHERE file.pages > 12");
    expect(written("pages", "is", "many")).toBe("WHERE file.pages = 'many'");
    expect(written("started", "less", "2026-05-01")).toBe("WHERE file.started < '2026-05-01'");
    expect(written("reviewed", "is", "true")).toBe("WHERE file.reviewed = true");
    expect(written("tags", "holds", "work")).toBe("WHERE 'work' IN file.tags");
    expect(written("tags", "lacks", "work")).toBe("WHERE NOT 'work' IN file.tags");
    expect(written("status", "unset", "")).toBe("WHERE file.status IS NULL");
    expect(written("`okf:source`", "is", "scan")).toBe("WHERE file.`okf:source` = 'scan'");
  });

  it("leaves what has no date out of newest first, and shows each thing's folder", () => {
    const query = toQuery(
      { ...find("Resource"), show: "folder", order: "newest", most: 10 },
      NAMES,
    );
    expect(query).toBe(`MATCH (file:Resource)
WHERE file.date IS NOT NULL
OPTIONAL MATCH (folder:Collection)-[:contains]->(file)
RETURN file, folder
ORDER BY file.date DESC
LIMIT 10`);
  });
});

const DATED = `MATCH (file:Resource)
WHERE file.date <> '2026-01-01'
RETURN file
ORDER BY file.name`;

describe("fromQuery", () => {
  /** Every sentence of a few paths, conditions, shows and orders that the builder's choices make. */
  const sentences = (): Sentence[] => {
    const LINK = { relation: "links_to", way: "out", kind: "Resource" } as const;
    const paths: Pick<Sentence, "find" | "steps">[] = [
      { find: null, steps: [] },
      { find: "Resource", steps: [] },
      { find: "Tag", steps: [] },
      { find: "Collection", steps: [CONTAIN] },
      { find: "Resource", steps: [{ relation: "contains", way: "in", kind: "Collection" }] },
      { find: "Collection", steps: [CONTAIN, LINK] },
      { find: null, steps: [LINK] },
      {
        find: "Collection",
        steps: [
          CONTAIN,
          { relation: "links_to", way: "in", kind: null },
          { relation: "HAS_TAG", way: "out", kind: "Tag" },
        ],
      },
    ];
    const on = (key: string, is: Comparison, value = ""): Condition => ({ of: 0, key, is, value });
    const wheres: Condition[][] = [
      [],
      [named("Harbor")],
      [named("O'Brien \\ (AND) IN 'x'", "is"), on("date", "set")],
      [on("status", "not", "draft"), on("pages", "less", "3"), on("tags", "lacks", "work/plan")],
      [on("reviewed", "is", "true"), on("`okf:source`", "unset"), named("walk", "ends")],
      [on("text", "has", "work")],
    ];
    const all = paths.flatMap((path) =>
      wheres.flatMap((where) =>
        (Object.keys(SHOWS) as Show[]).flatMap((show) =>
          ordersFor({ ...path, show }, NAMES).flatMap((order) =>
            [0, 1, 2].map((of) => ({
              ...path,
              where: where.map((one) => ({ ...one, of })),
              show,
              order: show === "many" ? ("name" as const) : order,
              most: show === "many" || order === "name" ? null : 25,
            })),
          ),
        ),
      ),
    );
    return all.filter((one) => JSON.stringify(fitted(one, NAMES)) === JSON.stringify(one));
  };

  it("reads back everything toQuery writes", () => {
    const all = sentences();
    expect(all.length).toBeGreaterThan(150);
    for (const sentence of all) {
      const query = toQuery(sentence, NAMES);
      const read = fromQuery(query, NAMES);
      expect(read, query).not.toBeNull();
      expect(toQuery(read as Sentence, NAMES)).toBe(query);
      // `date is set` and newest first are the same line; the sentence says it once.
      const said = sentence.where.some(({ of, key }) => of === 0 && key === "date");
      if (!said) expect(read).toEqual(sentence);
      expect(runCypher({ target: RIVER_DOMAIN, query }).problem, query).toBeNull();
    }
  });

  const query = toQuery(HARBOR, NAMES);

  it.each([
    ["another variable", query.replace(/folder/g, "f")],
    ["a comment", query.replace("\n", " // mine\n")],
    ["another column", query.replace("folder, count", "folder, file.name, count")],
    ["another clause", `${query}\nUNION MATCH (n) RETURN n`],
    ["OR", query.replace("RETURN", "OR folder.name = 'x'\nRETURN")],
    ["a name nobody has", query.replace("'Harbor'", "folder.path")],
    ["a half of it", query.slice(0, 60)],
    ["a kind by another name", query.replace(":Collection", ":Folder")],
    ["a relation in capitals", query.replace(":contains", ":CONTAINS")],
    ["a step nothing takes", query.replace(":contains", ":links_to")],
    ["a field the builder has not", query.replace(/folder\.name/g, "folder.title")],
    ["dates it would say otherwise", DATED],
    ["nothing", ""],
    ["words", "harbor walk"],
  ])("leaves a hand's query with %s alone", (_, text) => {
    expect(fromQuery(text, NAMES)).toBeNull();
  });

  it("reads through spaces and small letters, which change nothing", () => {
    const loose = query.replace(/\n/g, "   ").replace("MATCH", "match").replace("LIMIT", "limit");
    expect(fromQuery(loose, NAMES)).toEqual(HARBOR);
  });
});

describe("choices", () => {
  it("has the steps a kind can take, both ways, in words", () => {
    const said = (kind: string | null) => stepsFrom(NAMES, kind).map((step) => verb(NAMES, step));
    expect(said("Collection")).toEqual(["contain", "are in"]);
    expect(said("Resource")).toEqual(["have the tag", "link to", "are in", "are linked from"]);
    expect(said("Tag")).toEqual(["are the tag of"]);
  });

  it("says a relation of the drive's own as well as its words allow", () => {
    const relation = (label: string) => ({
      ...NAMES,
      relations: [{ name: "x", label, count: 1 }],
    });
    expect(verb(relation("mentions"), { relation: "x", way: "out" })).toBe("mention");
    expect(verb(relation("is about"), { relation: "x", way: "out" })).toBe("are about");
    expect(verb(relation("author"), { relation: "x", way: "out" })).toBe("have “author” to");
    expect(verb(relation("mentions"), { relation: "x", way: "in" })).toBe("have “mentions” from");
  });

  it("compares a field only as its values can be", () => {
    const said = (value: string) => comparisonsFor(value).map(([, words]) => words);
    expect(said("text")[0]).toBe("contains");
    expect(said("number")).toContain("is more than");
    expect(said("number")).not.toContain("contains");
    expect(said("list").slice(0, 2)).toEqual(["include", "do not include"]);
    const keys = (kind: string) => fieldsOf(NAMES, kind).map(({ key }) => key);
    expect(keys("Resource").slice(0, 2)).toEqual(["name", "path"]);
    expect(keys("Collection")).not.toContain("status");
    expect(keys("Tag")).toEqual(["text"]);
  });

  it("asks the field that was picked, and says which of two alike it is", () => {
    const own = { ...NAMES.properties[0], key: "description", label: "description", samples: [] };
    const theirs = { ...own, key: "`okf:description`" };
    const names = { ...NAMES, properties: [theirs, own] };
    const fields = fieldsOf(names, "Resource");
    expect(fields.map(({ label }) => label)).toEqual(["name", "okf:description", "description"]);
    for (const { key } of fields.slice(1)) {
      const where = [{ of: 0, key, is: "is" as const, value: "x" }];
      const query = toQuery({ ...find("Resource"), where }, names);
      expect(query).toContain(`WHERE file.${key} = 'x'`);
      expect(fromQuery(query, names)?.where).toEqual(where);
    }
  });

  it("asks a map only whether it is there", () => {
    expect(comparisonsFor("map").map(([is]) => is)).toEqual(["set", "unset"]);
  });

  it("puts right what a new choice leaves without sense", () => {
    // Tags contain nothing: the step becomes one they have, and what hung on folders goes.
    const tags = fitted({ ...HARBOR, find: "Tag" }, NAMES);
    expect(tags.steps).toEqual([{ relation: "HAS_TAG", way: "in", kind: "Resource" }]);
    expect(tags.where).toEqual([]);
    // Nothing to count each of.
    expect(fitted({ ...HARBOR, steps: [] }, NAMES)).toMatchObject({ show: "them", order: "name" });
  });
});
