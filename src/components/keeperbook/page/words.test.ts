import { afterEach, describe, expect, it } from "vitest";
import {
  flatText,
  insertPlain,
  joinWords,
  mergeTokens,
  mergeWords,
  moveOffset,
  placeCaret,
  readCaret,
  readWords,
  showWords,
  splitWords,
} from "./words";

function box(inner: string): HTMLElement {
  const root = document.createElement("div");
  root.contentEditable = "true";
  document.body.append(root);
  showWords(root, inner, true);
  return root;
}
afterEach(() => document.body.replaceChildren());

describe("words of a box", () => {
  it("holds bold and italic of the whole box apart, in either order", () => {
    expect(splitWords("<b><i>a</i></b>")).toEqual({ bold: true, italic: true, inner: "a" });
    expect(splitWords("<i><b>a</b></i>")).toEqual({ bold: true, italic: true, inner: "a" });
    expect(splitWords("<b>a</b> and <b>c</b>").bold).toBe(false);
    expect(joinWords({ bold: true, italic: false, inner: "a <b>c</b>" })).toBe("<b>a c</b>");
    expect(joinWords({ bold: true, italic: true, inner: "" })).toBe("");
  });

  it.each([
    "one",
    "one<br>two",
    "one<br>",
    "one<br><br>",
    "<br>one",
    "a &lt;b&gt; &amp; c",
    'see <a href="https://example.org/a?b=1&amp;c=2">this</a> now',
    '<ul class="todo"><li>a</li><li class="done">c</li></ul>',
    "half <i>italic</i> <mark>marked</mark>",
  ])("reads back what it shows: %s", (html) => {
    expect(readWords(box(html))).toBe(html);
  });

  it("shows and reads nothing that could run", () => {
    const root = box(
      '<img src=x onerror="alert(1)">a<script>x()</script><a href="javascript:x()">l</a>',
    );
    expect(root.querySelector("img, script, a")).toBeNull();
    expect(readWords(root)).toBe("al");
  });

  it("reads the lines of a keyboard that makes blocks", () => {
    const root = document.createElement("div");
    root.innerHTML = "one<div>two</div><div><br></div><div>four</div>";
    expect(readWords(root)).toBe("one<br>two<br><br>four");
    root.innerHTML = "one<div><br></div>";
    expect(readWords(root)).toBe("one<br>");
  });

  it("puts the caret back where it was, at every place", () => {
    const root = box("ab<br><b>cd</b><br><br>e");
    const length = flatText(root).length;
    expect(length).toBe(8);
    for (let at = 0; at <= length; at += 1) {
      placeCaret(root, { start: at, end: at });
      expect(readCaret(root)).toEqual({ start: at, end: at });
    }
  });

  it("pastes plain lines at the caret", () => {
    const root = box("ac");
    placeCaret(root, { start: 1, end: 1 });
    insertPlain(root, "1\r\n<b>2</b>");
    expect(readWords(root)).toBe("a1<br>&lt;b&gt;2&lt;/b&gt;c");
    expect(readCaret(root)?.start).toBe(1 + "1\n<b>2</b>".length);
  });

  it("gives Enter at the end a line to stand on, and writes one break", () => {
    const root = box("ab");
    placeCaret(root, { start: 2, end: 2 });
    insertPlain(root, "\n");
    expect(root.querySelectorAll("br")).toHaveLength(2);
    expect(readWords(root)).toBe("ab<br>");
    expect(readCaret(root)?.start).toBe(3);
  });
});

describe("two people in one box", () => {
  it.each([
    ["ac", "abc", "acd", "abcd"],
    ["one two three", "one three", "zero one two three four", "zero one three four"],
    ["", "mine", "theirs", "minetheirs"],
    ["a<br>c", "a<br>bc", "a!<br>c", "a!<br>bc"],
    ["caf&amp;", "caf&amp;e", "1caf&amp;", "1caf&amp;e"],
    ["same", "same", "other", "other"],
  ])("%s: %s and %s give %s", (base, mine, theirs, merged) => {
    expect(mergeTokens(base, mine, theirs)).toBe(merged);
  });

  it("loses no letter anybody added, whatever they typed at once", () => {
    let seed = 7;
    const next = (n: number) => {
      seed = (seed * 48271) % 2147483647;
      return seed % n;
    };
    for (let round = 0; round < 300; round += 1) {
      const base = Array.from({ length: next(30) }, () => "abc "[next(4)]).join("");
      const edit = (signs: string) => {
        let text = base;
        for (let k = 0; k < 1 + next(3); k += 1) {
          const at = next(text.length + 1);
          text = text.slice(0, at) + signs[next(signs.length)] + text.slice(at + next(2));
        }
        return text;
      };
      const mine = edit("XYZ");
      const theirs = edit("123");
      const merged = mergeTokens(base, mine, theirs);
      const only = (text: string, signs: RegExp) => (text.match(signs) ?? []).join("");
      expect(only(merged, /[XYZ]/g)).toBe(only(mine, /[XYZ]/g));
      expect(only(merged, /[123]/g)).toBe(only(theirs, /[123]/g));
    }
  });

  it("keeps one person's bold and the other's letters", () => {
    const base = { bold: false, italic: false, inner: "ab" };
    expect(mergeWords(base, { ...base, inner: "abc" }, { ...base, bold: true })).toEqual({
      bold: true,
      italic: false,
      inner: "abc",
    });
  });

  it("moves a caret with the words around it", () => {
    expect(moveOffset("abc", "xxabc", 1)).toBe(3);
    expect(moveOffset("abc", "abcxx", 3)).toBe(3);
    expect(moveOffset("abc", "c", 2)).toBe(0);
    expect(moveOffset("abc", "abxc", 2)).toBe(2);
  });
});
