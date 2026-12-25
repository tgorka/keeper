import { describe, expect, it } from "vitest";
import { applySplices, band, page, pid, stroke, words } from "./page-fixture";
import {
  elementAt,
  lineOfElement,
  mergePages,
  pageChangeSet,
  readPageLine,
  splicesOf,
} from "./page-lines";

const idsIn = (text: string) =>
  text
    .split("\n")
    .map(readPageLine)
    .flatMap((line) => (line.id === null ? [] : [line.id]));

describe("the difference of two states of a page", () => {
  it("makes the next text of the one before", () => {
    const prev = page([band("b1", stroke("s1")), band("b2", words("t1", "one"))]);
    const next = page([
      band("b1", stroke("s1", 2), stroke("s2")),
      band("b3"),
      band("b2", words("t1", "one two")),
    ]);
    expect(applySplices(prev, splicesOf(pageChangeSet(prev, next)))).toBe(next);
  });

  it("puts a changed stroke in as one whole line, never as letters (KB/AD-14)", () => {
    const prev = page([band("b1", stroke("s1"), stroke("s2"))]);
    const next = page([band("b1", stroke("s1", 2), stroke("s2"))]);
    const splices = splicesOf(pageChangeSet(prev, next));
    expect(splices).toEqual([
      {
        from: prev.indexOf(stroke("s1")),
        to: prev.indexOf(stroke("s2")),
        insert: `${stroke("s1", 2)}\n`,
      },
    ]);
  });

  it("changes only the letters typed in a text box", () => {
    const prev = page([band("b1", words("t1", "one"))]);
    const next = page([band("b1", words("t1", "one more"))]);
    const splices = splicesOf(pageChangeSet(prev, next));
    expect(applySplices(prev, splices)).toBe(next);
    expect(splices).toHaveLength(1);
    expect(splices[0].insert).toHaveLength(" more".length);
  });
});

describe("the merge of two people's work", () => {
  const base = page([band("b1", stroke("s1"), words("t1", "red")), band("b2")]);

  it("holds what both added, room too", () => {
    const local = page([
      band("b1", stroke("s1"), words("t1", "red"), stroke("mine")),
      band("roommine"),
      band("b2"),
    ]);
    const remote = page([
      band("b1", stroke("s1"), words("t1", "red")),
      band("roomtheirs", stroke("inroom")),
      band("b2", stroke("theirs")),
    ]);
    const merged = mergePages(base, local, remote);
    expect(idsIn(merged).sort()).toEqual(
      ["b1", "s1", "t1", "mine", "roommine", "roomtheirs", "inroom", "b2", "theirs"]
        .map(pid)
        .sort(),
    );
  });

  it("changes nothing when it is merged once more", () => {
    const local = page([band("b1", stroke("s1"), stroke("mine")), band("room", stroke("in"))]);
    const remote = page([band("b1", stroke("s1", 2), words("t1", "red")), band("b2")]);
    const once = mergePages(base, local, remote);
    expect(mergePages(base, local, once)).toBe(once);
    expect(mergePages(base, once, once)).toBe(once);
  });

  it("merges the words of one box", () => {
    const local = page([band("b1", stroke("s1"), words("t1", "dark red", 2)), band("b2")]);
    const remote = page([band("b1", stroke("s1"), words("t1", "red wine", 3)), band("b2")]);
    expect(mergePages(base, local, remote)).toContain(words("t1", "dark red wine", 3));
  });

  it("takes the higher revision of a stroke both changed", () => {
    const local = page([band("b1", stroke("s1", 2)), band("b2")]);
    const remote = page([band("b1", stroke("s1", 3), words("t1", "red")), band("b2")]);
    const merged = mergePages(base, local, remote);
    expect(merged).toContain(stroke("s1", 3));
    expect(merged).not.toContain(stroke("s1", 2));
  });

  it("removes what one took away and nobody changed, and keeps what the other changed", () => {
    const local = page([band("b1"), band("b2")]);
    const remote = page([band("b1", stroke("s1", 2), words("t1", "red")), band("b2")]);
    const merged = mergePages(base, local, remote);
    expect(merged).toContain(stroke("s1", 2));
    expect(merged).not.toContain(pid("t1"));
  });

  it("keeps a band one person closed while the other wrote in it", () => {
    const local = page([band("b1", stroke("s1"), words("t1", "red"))]);
    const remote = page([band("b1", stroke("s1"), words("t1", "red")), band("b2", stroke("new"))]);
    expect(mergePages(base, local, remote)).toBe(remote);
    expect(mergePages(base, remote, local)).toBe(remote);
  });

  it("keeps a line it cannot read, of either side", () => {
    const local = page([band("b1", stroke("s1"), "<<torn mine"), band("b2")]);
    const remote = page([band("b1", stroke("s1"), "<<torn theirs"), band("b2")]);
    const merged = mergePages(base, local, remote);
    expect(merged).toContain("<<torn mine");
    expect(merged).toContain("<<torn theirs");
  });

  it("takes a new title over an old one", () => {
    const local = base.replace("<title>Page", "<title>Tuesday");
    const remote = page([band("b1", stroke("s1", 2), words("t1", "red")), band("b2")]);
    const merged = mergePages(base, local, remote);
    expect(merged).toContain("<title>Tuesday");
    expect(merged).toContain(stroke("s1", 2));
  });
});

it("names the element a person is at and finds its line again", () => {
  const text = page([band("b1", stroke("s1"), words("t1", "red"))]);
  const at = lineOfElement(text, pid("t1"));
  const from = text.indexOf(words("t1", "red"));
  expect(at).toEqual({ from, to: from + words("t1", "red").length });
  for (const offset of [from, from + 5, from + words("t1", "red").length]) {
    expect(elementAt(text, offset), `${offset}`).toBe(pid("t1"));
  }
  expect(elementAt(text, text.indexOf("<section") + 3)).toBeNull();
  expect(lineOfElement(text, pid("gone"))).toBeNull();
  // Told of a text that lacked the first stroke, or by somebody whose element is gone since.
  const early = from - stroke("s1").length - 1;
  expect(elementAt(text, early, early + words("t1", "red").length)).toBe(pid("t1"));
  expect(elementAt(text, 0, 3)).toBeNull();
});
