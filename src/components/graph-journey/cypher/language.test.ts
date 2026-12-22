import { describe, expect, it } from "vitest";
import { edited, inks, plainName, quote, sameName, tokens, unquote, variableFor } from "./language";
import { capitalAt } from "./place";

describe("the lexer", () => {
  it("keeps every character's place, whatever is unfinished", () => {
    const query = "MATCH (n:`okf:x` {a: 'Ż\\'b'}) // end\nRETURN n.x >= 1.5 AND 'open";
    const all = tokens(query);
    for (const { from, to, text } of all) expect(query.slice(from, to)).toBe(text);
    expect(all.filter(({ closed }) => !closed).map(({ text }) => text)).toEqual([
      "// end",
      "'open",
    ]);
    expect(all.find(({ type }) => type === "string")?.text).toBe("'Ż\\'b'");
  });

  it("reads a text over several lines as one, as the engine does", () => {
    const all = tokens("WHERE n.a = 'x\nRETURN n' RETURN n");
    expect(all.filter(({ type }) => type === "string").map(({ text }) => text)).toEqual([
      "'x\nRETURN n'",
    ]);
    expect(all.filter(({ text }) => text === "RETURN")).toHaveLength(1);
  });

  it("reads a range apart from a decimal", () => {
    expect(tokens("[*1..3]").map(({ text }) => text)).toEqual(["[", "*", "1", "..", "3", "]"]);
  });
});

/** `words` typed letter by letter, each word put in capitals as the letter after it is. */
function typed(words: string): string {
  let query = "";
  for (const letter of words) {
    query += letter;
    const edit = /[\p{L}\p{N}_`]/u.test(letter) ? null : capitalAt(query, query.length - 1);
    if (edit) query = edited(query, [edit]);
  }
  return query;
}

describe("words of the language become capitals as they are finished", () => {
  it.each([
    [
      "match (n) where n.x is not null and n.y starts with 'a' return n order by n.name desc ",
      "MATCH (n) WHERE n.x IS NOT NULL AND n.y STARTS WITH 'a' RETURN n ORDER BY n.name DESC ",
    ],
    [
      "optional match (n) with distinct n skip 1 limit 2 ",
      "OPTIONAL MATCH (n) WITH DISTINCT n SKIP 1 LIMIT 2 ",
    ],
    [
      "match (n) return case when n.a then 1 else 2 end as x ",
      "MATCH (n) RETURN CASE WHEN n.a THEN 1 ELSE 2 END AS x ",
    ],
    ["match (n)-[:contains|contains]->(in:order) ", "MATCH (n)-[:contains|contains]->(in:order) "],
    ["return all(x in n.tags where x = 'a') ", "RETURN all(x IN n.tags WHERE x = 'a') "],
    ["return exists(n.a) ", "RETURN exists(n.a) "],
    ["// match\nreturn 1", "// match\nRETURN 1"],
  ])("%s", (words, written) => expect(typed(words)).toBe(written));

  it.each([
    ["a name the query gives", "MATCH (start)-->(end) RETURN start, end, end.name "],
    ["a variable of a list's own", "MATCH (n) RETURN [end IN n.tags | end] "],
    ["a key", "MATCH (n {limit: 1}) RETURN n.where "],
    ["a person's text", "MATCH (n) WHERE n.name = 'one\nand where return\nor' RETURN n "],
    ["text with a quote too many", "MATCH (n) WHERE n.name = 'O'Brien and sons in a match' "],
    ["what follows a mistake", "MATCH (n)) and where or "],
  ])("but not %s", (_, query) => expect(typed(query)).toBe(query));

  it("leaves the word still being typed, which may be the start of a name", () => {
    expect(typed("match (n) where in")).toBe("MATCH (n) WHERE in");
  });
});

describe("names and values", () => {
  it("quotes what a person's words hold, and reads it back", () => {
    expect(quote("O'Brien")).toBe("'O\\'Brien'");
    for (const text of ["O'Brien", "a\\b", "two\nlines", "\\u0041", 'say "x"', "Łódź"]) {
      expect(unquote(quote(text))).toBe(text);
    }
    expect(unquote("'half")).toBe("half");
    expect(unquote("'\\u0141'")).toBe("Ł");
  });

  it("matches a short name to the whole one, in any case", () => {
    expect(plainName("`okf:status`")).toBe("okf:status");
    expect(sameName("Links_To", "`okf:links_to`")).toBe(true);
    expect(sameName("to", "`okf:links_to`")).toBe(false);
  });

  it("names a variable for what it is", () => {
    expect(variableFor("folder", new Set())).toBe("folder");
    expect(variableFor("folder", new Set(["folder"]))).toBe("folder2");
    expect(variableFor("Réunion d'équipe", new Set())).toBe("reunion_d_equipe");
    // Not a word a query cannot use as a name.
    expect(variableFor("order", new Set())).toBe("thing");
    expect(variableFor("2026", new Set())).toBe("thing");
  });
});

it("draws kinds, relations, words, strings and functions each in its own ink", () => {
  const query = "MATCH (n:Resource:X)-[r:links_to|y]->({a: b}) RETURN count(n), ['s']";
  expect(inks(query).map(({ from, to, ink }) => [query.slice(from, to), ink])).toEqual([
    ["MATCH", "keyword"],
    ["Resource", "kind"],
    ["X", "kind"],
    ["links_to", "relation"],
    ["y", "relation"],
    ["RETURN", "keyword"],
    ["count", "function"],
    ["'s'", "string"],
  ]);
});
