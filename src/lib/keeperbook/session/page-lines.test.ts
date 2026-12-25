import { describe, expect, it } from "vitest";
import { applySplices, band, page, stroke, words } from "./page-fixture";
import {
  elementAt,
  mergePages,
  offsetOfElement,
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
    expect(splicesOf(pageChangeSet(prev, next)).map((splice) => splice.insert)).toEqual([" more"]);
  });

  it("holds for random pages", () => {
    let seed = 7;
    const random = (below: number) => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed % below;
    };
    const some = () =>
      page(
        Array.from({ length: 1 + random(6) }, () =>
          band(
            `b${random(8)}`,
            ...Array.from({ length: random(4) }, () =>
              random(3) === 0
                ? words(`t${random(5)}`, "abc".repeat(random(4)))
                : stroke(`s${random(9)}`, 1 + random(3)),
            ),
          ),
        ),
      );
    for (let round = 0; round < 500; round += 1) {
      const [prev, next] = [some(), some()];
      expect(applySplices(prev, splicesOf(pageChangeSet(prev, next)))).toBe(next);
    }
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
      ["b1", "s1", "t1", "mine", "roommine", "roomtheirs", "inroom", "b2", "theirs"].sort(),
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
    expect(merged).not.toContain('id="t1"');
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

it("names the element at an offset and finds it again", () => {
  const text = page([band("b1", stroke("s1"), words("t1", "red"))]);
  const at = offsetOfElement(text, "t1");
  expect(at).toBe(text.indexOf(words("t1", "red")));
  expect(elementAt(text, (at ?? 0) + 5)).toBe("t1");
  expect(elementAt(text, text.indexOf("<section") + 3)).toBeNull();
  expect(offsetOfElement(text, "gone")).toBeNull();
});
