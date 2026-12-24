/** The address of a place in a program as a person types and pastes it (graph-modules E07 S5, D-93). */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { keptAddress, oneAddress, programScheme, REFUSED_SCHEMES } from "./program";
import { openingOf } from "./resolvers";

/** The contract's own words, which Rust is held to as well. */
const CONTRACT = JSON.parse(
  readFileSync(join(process.cwd(), "syncular/knowledge-graph.vectors.json"), "utf8"),
) as {
  program_refused_schemes: string[];
  locators: { id: string; json: string; refusal?: string }[];
};

describe("the schemes no program's address may have (E07-REQ-14)", () => {
  it("are those of the contract, each once", () => {
    expect([...REFUSED_SCHEMES].sort()).toEqual([...CONTRACT.program_refused_schemes].sort());
  });

  it("name no program, however they are written", () => {
    for (const scheme of REFUSED_SCHEMES) {
      for (const text of [`${scheme}:a`, `${scheme.toUpperCase()}://a`, ` ${scheme}:a`]) {
        expect(programScheme(text), text).toBeNull();
        expect(openingOf("program", text), text).toEqual({ how: "copy" });
      }
    }
    // keeper's own second one, which the contract does not know: a sign-in comes back by it.
    expect(programScheme("dev.tgorka.keeper:/oauth/callback?code=a")).toBeNull();
    expect(programScheme("obsidian://open")).toBe("obsidian");
    expect(programScheme("Obsidian://open")).toBe("Obsidian");
    for (const text of ["", "harbor notes", "a:b", "1password://open", "/srv/a:b"]) {
      expect(programScheme(text), text).toBeNull();
    }
  });
});

describe("what is offered for a program's address", () => {
  it("is nothing the contract refuses for a scheme or a sign, and everything it takes", () => {
    let taken = 0;
    for (const { id, json, refusal } of CONTRACT.locators) {
      const { kind, locator } = JSON.parse(json) as { kind: string; locator: string };
      if (kind !== "program" || json.includes("{FILL}")) continue;
      // Rust has the last word on what a text says; here a press is offered by its scheme and signs.
      if (refusal === undefined) {
        expect(openingOf(kind, locator), id).toEqual({ how: "program" });
        taken += 1;
      } else if (
        /^program-(refused|scheme|space|quote|apostrophe|backslash|control|non)/.test(id)
      ) {
        expect(openingOf(kind, locator), id).toEqual({ how: "copy" });
      }
    }
    expect(taken).toBeGreaterThan(10);
  });
});

describe("one address", () => {
  it("is taken from what was pasted when there is nothing else", () => {
    expect(oneAddress(" https://example.org/a?b=c#d\n")).toBe("https://example.org/a?b=c#d");
    expect(oneAddress(" obsidian://open?vault=My notes&file=a@b\n")).toBe(
      "obsidian://open?vault=My notes&file=a@b",
    );
    expect(oneAddress("things:///show?id=today")).toBe("things:///show?id=today");
    for (const text of [
      "",
      "std::env",
      "note: low water at six",
      "see obsidian://open",
      "obsidian://open\nobsidian://close",
      "obsidian://",
      "javascript://alert(1)",
      "keeper://d/tgdrive/node/a",
      "file:///srv/a",
      "s3://tides/2026",
      "Obsidian://open",
    ]) {
      expect(oneAddress(text), text).toBeNull();
    }
  });
});

describe("an address as keeper will keep it", () => {
  it("has the signs the contract does not take written encoded, in a program's address", () => {
    expect(keptAddress(` obsidian://open?vault=My "notes"&file=it's\\a@b `)).toBe(
      "obsidian://open?vault=My%20%22notes%22&file=it%27s%5Ca%40b",
    );
    expect(keptAddress("obsidian://open?file=zażółć")).toBe(
      "obsidian://open?file=za%C5%BC%C3%B3%C5%82%C4%87",
    );
  });

  it("is not decoded, and nothing else of it is touched", () => {
    for (const text of [
      "obsidian://open?vault=a%20b&file=%27c%27;d",
      "ab://c/d%?e=%",
      "ab://c/[d]{e}|f?g=<h>^`#i",
      "Obsidian://Open/",
      "https://example.org/a?b=%5B%5D",
      // A web address is told what to encode, as before.
      "https://host.example/a b",
      "https://me@host.example/",
    ]) {
      expect(keptAddress(text)).toBe(text);
    }
  });

  it("is one the contract takes for every sign that had to be written", () => {
    for (const sign of [" ", '"', "'", "\\", "@", "ł"]) {
      const kept = keptAddress(`obsidian://open?vault=a${sign}b`);
      expect(openingOf("program", kept), sign).toEqual({ how: "program" });
    }
  });
});
