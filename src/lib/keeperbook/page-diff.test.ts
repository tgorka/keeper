/** The comparison both sides of a merge use, against vectors the Rust core reads as well. */
import { ChangeSet } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import { parsePage } from "./format";
import { pageSplices } from "./page-diff";
import { createPageModel } from "./page-model";
import { growth, randomFrom } from "./page-model-harness";
import vectors from "./testdata/page-diff.vectors.json";
import type { TextSplice } from "./types";

function apply(text: string, splices: readonly TextSplice[]): string {
  let out = "";
  let at = 0;
  for (const { from, to, insert } of splices) {
    expect(from).toBeGreaterThanOrEqual(at);
    out += text.slice(at, from) + insert;
    at = to;
  }
  return out + text.slice(at);
}

const change = (before: string, after: string) =>
  ChangeSet.of([...pageSplices(before, after)], before.length);

describe("pageSplices", () => {
  it.each(vectors.diffs)("$name", ({ before, after, splices }) => {
    expect(pageSplices(before.join(""), after.join(""))).toEqual(splices);
    expect(apply(before.join(""), splices)).toBe(after.join(""));
  });
});

describe("two late sides brought together", () => {
  /** One set of attributes for two that are the same, one behind the other. */
  const oneLook = (line: string) =>
    line.replace(/( class="[^"]*"(?: [a-z-]+="[^"]*")*)\1(?=>)/, "$1");

  it.each(vectors.merges)("$name", ({ base, mine, theirs, merged, twins, looks }) => {
    const text = base.join("");
    const late = change(text, mine.join("")).map(change(text, theirs.join("")), true);
    let out = "";
    let at = 0;
    const current = theirs.join("");
    late.iterChanges((from, to, _fromB, _toB, inserted) => {
      out += current.slice(at, from) + inserted.toString();
      at = to;
    });
    const joined = out + current.slice(at);
    const all = joined.split(/(?<=\n)/);
    // Told only where it happens: anywhere else a doubled look would be a mistake.
    const lines = looks === true ? all.map(oneLook) : all;
    expect(lines.join("") !== joined).toBe(looks === true);
    const once = lines.filter((line, i) => !line.includes(" id=") || lines.indexOf(line) === i);
    expect(twins === true ? once : lines).toEqual(merged);
    // However it stands in the file, the page is the one that was meant.
    expect(parsePage(joined)).toEqual(parsePage(merged.join("")));
  });
});

describe("a page as large as a live one can be", () => {
  const text = (line: string, changed: string, bytes: number) => {
    let out = "";
    for (let i = 0; out.length < bytes; i += 1) {
      out += (i % 2 === 0 ? changed : line).replace("{i}", `${i}`);
    }
    return out;
  };

  it.each(vectors.large)("$name", ({ line, changed, bytes, most }) => {
    const [before, after] = [text(line, line, bytes), text(line, changed, bytes)];
    const splices = pageSplices(before, after);
    expect(splices.length).toBeLessThanOrEqual(most);
    expect(apply(before, splices)).toBe(after);
    // Four times as many lines take about four times as long; smaller pages tell that as well as the largest.
    const change = (part: number) => {
      const [old, next] = [text(line, line, bytes / part), text(line, changed, bytes / part)];
      return () => pageSplices(old, next);
    };
    expect(growth(change(32), change(8))).toBeLessThan(8);
  });
});

it("finds what two long texts have in common, however far apart they are", () => {
  const random = randomFrom(4);
  const word = () =>
    Array.from(
      { length: 2 + Math.floor(random() * 6) },
      () => "abcdefghijklmnop"[Math.floor(random() * 16)],
    ).join("");
  const words = (count: number) => Array.from({ length: count }, word).join(" ");
  const box = (html: string) => `<div id="k" class="t">${html}</div>\n`;
  const [first, second] = [words(700), words(700)];
  // One takes out a sentence in the middle, the other writes a great deal before, between and behind.
  const base = box(`${first} THE SENTENCE ${second}`);
  const mine = box(`${first}${second}`);
  const theirs = box(`${words(900)} ${first} THE SENTENCE ${words(900)} ${second} ${words(900)}`);
  const late = change(base, mine).map(change(base, theirs), true);
  let out = theirs;
  const edits: TextSplice[] = [];
  late.iterChanges((from, to, _a, _b, insert) =>
    edits.push({ from, to, insert: insert.toString() }),
  );
  out = apply(theirs, edits);
  expect(out).not.toContain("SENTENCE");
  expect(out.length).toBe(theirs.length - " THE SENTENCE ".length);
});

it("compares attributes that lost their tag as whole ones", () => {
  const end = "</section>\n";
  const [one, two] = [' class="t" style="left:8px"', ' class="t teal" data-r="2" style="left:9px"'];
  const splices = pageSplices(one + end, two + one + end);
  expect(apply(one + end, splices)).toBe(two + one + end);
  for (const { insert } of splices) expect(insert).toMatch(/^(?: [a-z-]+="[^"]*")*$/);
});

it("does not break on one very long box, nor on very many loose letters", () => {
  const long = "ab ".repeat(170_000);
  const [first, end] = ['<div id="k" class="t">', "</div>\n"];
  for (const [before, after] of [
    [`${first}${long}${end}`, `${first}x${long.replace("ab ", "a ")}y${end}`],
    [`${long}\n`, `${long} class="t"${long}\n`],
  ]) {
    expect(apply(before, pageSplices(before, after))).toBe(after);
    const model = createPageModel(before);
    model.acceptRemote(after);
    model.apply({ kind: "text", id: "k", html: "short" });
    expect(model.doc).toEqual(parsePage(model.text));
  }
});
