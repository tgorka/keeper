/** Every question, picked and filled (E05-REQ-14). */
import { describe, expect, it } from "vitest";
import { readVocabulary, runCypher } from "../../../../dev/river-cypher-fixture";
import { RIVER_DOMAIN } from "../../../../dev/river-fixture";
import { completeAt } from "./complete";
import type { CypherVocabulary } from "./contract";
import { edited, quote, tokens } from "./language";
import { fromQuery } from "./sentence";
import {
  findTemplate,
  insideBlank,
  offeredTemplates,
  plainValues,
  readTemplate,
  sentenceParts,
  TEMPLATES,
  type Template,
  templateInWords,
  writeTemplate,
} from "./templates";

const NAMES = readVocabulary({ target: RIVER_DOMAIN });
const byId = (id: string) => TEMPLATES.find((template) => template.id === id) as Template;

/** The question's query with its blanks filled, in order, each by an edit of the text. */
function filled(template: Template, values: string[]) {
  let query = writeTemplate(template, NAMES) ?? "";
  for (const [at, value] of values.entries()) {
    const blank = readTemplate(template, tokens(query), NAMES)?.blanks[at];
    if (blank === undefined) throw new Error(`no blank ${at} in ${query}`);
    const insert = blank.takes === "a property" ? value : quote(value);
    query = edited(query, [{ from: blank.from, to: blank.to, insert }]);
  }
  return query;
}

/** What fills each question's blanks, the line it ends in, and what it then says. */
const FILLED: Record<string, { values: string[]; has: string; says: string }> = {
  "linked-from": {
    values: ["O'Brien"],
    has: "WHERE other.name = 'O\\'Brien'",
    says: "Files linked from O'Brien",
  },
  "links-to": {
    values: ["Harbor walk"],
    has: "WHERE file.name = 'Harbor walk'",
    says: "What links to Harbor walk",
  },
  "everything-in": {
    values: ["Notes"],
    has: "MATCH (folder:Collection {name: 'Notes'})-[:contains*]->(thing)",
    says: "Everything in Notes, at any depth",
  },
  "fullest-folders": {
    values: [],
    has: "RETURN folder, count(file) AS files",
    says: "Folders holding the most files",
  },
  tagged: {
    values: ["work"],
    has: "MATCH (thing)-[:HAS_TAG]->(:Tag {text: 'work'})",
    says: "Everything tagged #work and what it links to",
  },
  "no-links": {
    values: [],
    has: "AND NOT EXISTS { MATCH (note)-[:links_to]-() }",
    says: "Notes with no links at all",
  },
  connected: {
    values: ["Harbor walk", "Notes"],
    has: "MATCH (one {name: 'Harbor walk'}), (two {name: 'Notes'}),",
    says: "How Harbor walk and Notes are connected",
  },
  "same-meaning": {
    values: ["fog at dawn"],
    has: "CALL search.meaning('fog at dawn', 25) YIELD node, score",
    says: "What means the same as fog at dawn, and its folder",
  },
  "property-is": {
    values: ["status", "draft"],
    has: "WHERE file.status = 'draft'",
    says: "Files whose status is draft",
  },
  changed: {
    values: ["Journal"],
    has: "MATCH (folder:Collection {name: 'Journal'})-[:contains*]->(file:Resource)",
    says: "What changed most recently in Journal",
  },
  "tags-together": {
    values: ["work"],
    has: "MATCH (:Tag {text: 'work'})<-[:HAS_TAG]-(thing)-[:HAS_TAG]->(other:Tag)",
    says: "Tags used together with #work",
  },
  "most-linked": { values: [], has: "ORDER BY files DESC", says: "The most linked files" },
};

it("has the twelve questions of the contract, each with as many blanks as it says", () => {
  expect(TEMPLATES.map(({ id }) => id).sort()).toEqual(Object.keys(FILLED).sort());
  for (const template of TEMPLATES) {
    const said = sentenceParts(template).filter(({ blank }) => blank);
    expect(said).toHaveLength(template.takes.length);
    const read = readTemplate(template, tokens(writeTemplate(template, NAMES) ?? ""), NAMES);
    expect(read?.blanks.map(({ asks }) => asks)).toEqual(said.map(({ text }) => text));
    expect(read?.blanks.every(({ filled }) => !filled)).toBe(true);
  }
});

describe.each(TEMPLATES)("$sentence", (template) => {
  const { values, has, says } = FILLED[template.id];

  it("fills, quotes, says its sentence and runs", () => {
    const query = filled(template, values);
    expect(query.split("\n").map((line) => line.trim())).toContain(has);
    const read = findTemplate(query, NAMES);
    expect(read?.template.id).toBe(template.id);
    expect(read?.blanks.map(({ value }) => value)).toEqual(values);
    expect(read && templateInWords(read)).toBe(says);
    expect(runCypher({ target: RIVER_DOMAIN, query }).problem).toBeNull();
  });

  it("has something to offer in every blank, but for a person's own words", () => {
    const query = writeTemplate(template, NAMES) ?? "";
    for (const blank of readTemplate(template, tokens(query), NAMES)?.blanks ?? []) {
      const { takes } = blank;
      const { from, to } = insideBlank(query, blank);
      const { offers, titles } = completeAt(query, from, NAMES, to);
      const fits = {
        "a file": titles?.collection === false,
        "a folder": titles?.collection === true,
        "a thing": titles !== null && titles.collection === null,
        "a tag": offers[0]?.is === "tag",
        words: offers.length === 0,
        "a property": offers[0]?.is === "property",
        // Which values there are is known once there is a property.
        "a value": titles === null,
      };
      expect(fits[takes], takes).toBe(true);
    }
  });
});

it("reads a question through spaces and case, and no more once it says something else", () => {
  const query = filled(byId("linked-from"), ["Harbor walk"]);
  expect(findTemplate(query.toLowerCase().replace(/resource/g, "Resource"), NAMES)).not.toBeNull();
  expect(findTemplate(query.replace(/\n/g, "  "), NAMES)?.blanks[0].value).toBe("Harbor walk");
  expect(findTemplate(`${query} LIMIT 3`, NAMES)).toBeNull();
  expect(findTemplate(query.replace("'Harbor walk'", "other.path"), NAMES)).toBeNull();
});

describe("a drive without the names", () => {
  const without = (change: Partial<CypherVocabulary>) =>
    offeredTemplates({ ...NAMES, ...change }).map(({ id }) => id);

  it("is not offered what would find nothing", () => {
    expect(offeredTemplates(NAMES)).toHaveLength(12);
    expect(without({ tags: [] })).not.toContain("tagged");
    expect(without({ tags: [] })).not.toContain("tags-together");
    expect(without({ tags: [] })).toHaveLength(10);
    expect(without({ functions: [] })).not.toContain("same-meaning");
    expect(
      without({ relations: NAMES.relations.filter(({ name }) => name !== "links_to") }),
    ).toEqual([
      "everything-in",
      "fullest-folders",
      "connected",
      "same-meaning",
      "property-is",
      "changed",
      "tags-together",
    ]);
    expect(offeredTemplates(null)).toEqual([]);
  });

  it("is asked by its own whole names where the short ones mean two things", () => {
    const relations = NAMES.relations.map((relation) =>
      relation.name === "links_to" ? { ...relation, name: "`okf:links_to`" } : relation,
    );
    const query = writeTemplate(byId("links-to"), { ...NAMES, relations });
    expect(query).toContain("-[:`okf:links_to`]->");
    expect(findTemplate(query ?? "", { ...NAMES, relations })?.template.id).toBe("links-to");
  });
});

it("takes the quotes off a number typed for a property that is one", () => {
  const plain = (values: string[]) => {
    const query = filled(byId("property-is"), values);
    const read = findTemplate(query, NAMES);
    return edited(query, read ? plainValues(read, NAMES) : []).split("\n")[1];
  };
  expect(plain(["pages", "57"])).toBe("WHERE file.pages = 57");
  expect(plain(["reviewed", "true"])).toBe("WHERE file.reviewed = true");
  expect(plain(["pages", "many"])).toBe("WHERE file.pages = 'many'");
  expect(plain(["status", "57"])).toBe("WHERE file.status = '57'");
});

it("writes the questions the builder can say as the builder writes them", () => {
  const said = TEMPLATES.filter((t) => fromQuery(writeTemplate(t, NAMES) ?? "", NAMES) !== null);
  expect(said.map(({ id }) => id)).toEqual([
    "linked-from",
    "links-to",
    "fullest-folders",
    "most-linked",
  ]);
  // Its property is still to be said; with one, the builder says it too.
  expect(fromQuery(filled(byId("property-is"), ["status", "draft"]), NAMES)).not.toBeNull();
});
