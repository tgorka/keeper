import { describe, expect, it } from "vitest";
import {
  capitals,
  edited,
  inks,
  plainName,
  quote,
  sameName,
  tokens,
  unquote,
  variableFor,
} from "./language";

const tidy = (query: string, typing?: number) => edited(query, capitals(query, typing));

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

  it("ends an open string with its line, so the next clause is still read", () => {
    expect(tokens("WHERE n.a = 'x\nRETURN n").map(({ text }) => text)).toContain("RETURN");
  });

  it("reads a range apart from a decimal", () => {
    expect(tokens("[*1..3]").map(({ text }) => text)).toEqual(["[", "*", "1", "..", "3", "]"]);
  });
});

describe("words of the language become capitals", () => {
  it.each([
    ["match (n) return n order by n.name desc", "MATCH (n) RETURN n ORDER BY n.name DESC"],
    ["match (n)-[:contains|contains]->(in:order)", "MATCH (n)-[:contains|contains]->(in:order)"],
    [
      "match (n {contains: 1}) where n.limit = 'where'",
      "MATCH (n {contains: 1}) WHERE n.limit = 'where'",
    ],
    ["return all(x in n.tags where x = 'a')", "RETURN all(x IN n.tags WHERE x = 'a')"],
    ["// match\nreturn 1", "// match\nRETURN 1"],
  ])("%s", (typed, written) => expect(tidy(typed)).toBe(written));

  it("leaves a word the query uses as a name, wherever it is used", () => {
    const query = "MATCH (start:Resource)-[:links_to]->(end:Resource) RETURN start, end, end.name";
    expect(tidy(query)).toBe(query);
    expect(tidy("match (n) return count(n) as all order by all desc")).toBe(
      "MATCH (n) RETURN count(n) AS all ORDER BY all DESC",
    );
  });

  it("leaves the word still being typed, which may be the start of a name", () => {
    expect(tidy("match (n) where in", 18)).toBe("MATCH (n) WHERE in");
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
