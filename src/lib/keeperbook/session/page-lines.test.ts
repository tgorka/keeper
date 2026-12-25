import { describe, expect, it } from "vitest";
import { applySplices, band, page, pid, stroke, words } from "./page-fixture";
import { elementAt, lineOfElement, pageChangeSet, splicesOf } from "./page-lines";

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
  // Known by the id the page itself reads, whatever else somebody wrote into the tag (finding 14).
  const odd = page([
    band(
      "b1",
      stroke("s2").replace("<svg id=", `<svg data-id="${pid("t1")}" id=`),
      words("t1", "red"),
    ),
  ]);
  expect(elementAt(odd, odd.indexOf("<svg") + 9)).toBe(pid("s2"));
  expect(lineOfElement(odd, pid("t1"))?.from).toBe(odd.indexOf(words("t1", "red")));
  // Told of a text that lacked the first stroke, or by somebody whose element is gone since.
  const early = from - stroke("s1").length - 1;
  expect(elementAt(text, early, early + words("t1", "red").length)).toBe(pid("t1"));
  expect(elementAt(text, 0, 3)).toBeNull();
});
