/** The comparison both sides of a merge use, against vectors the Rust core reads as well. */
import { ChangeSet } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import { pageSplices } from "./page-diff";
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
  it.each(vectors.merges)("$name", ({ base, mine, theirs, merged }) => {
    const text = base.join("");
    const late = change(text, mine.join("")).map(change(text, theirs.join("")), true);
    let out = "";
    let at = 0;
    const current = theirs.join("");
    late.iterChanges((from, to, _fromB, _toB, inserted) => {
      out += current.slice(at, from) + inserted.toString();
      at = to;
    });
    expect((out + current.slice(at)).split(/(?<=\n)/)).toEqual(merged);
  });
});

it("compares attributes that lost their tag as whole ones", () => {
  const end = "</section>\n";
  const [one, two] = [' class="t" style="left:8px"', ' class="t teal" data-r="2" style="left:9px"'];
  const splices = pageSplices(one + end, two + one + end);
  expect(apply(one + end, splices)).toBe(two + one + end);
  for (const { insert } of splices) expect(insert).toMatch(/^(?: [a-z-]+="[^"]*")*$/);
});
