/**
 * What a page costs grows with its length and never with the square of it, whatever is in it. Counted and not timed
 * (`counted-work.ts`), in a file of its own: the counting makes everything beside it slow.
 */
import { describe, expect, it, vi } from "vitest";
import { growsWithLength, growth, MOST_GROWTH } from "./counted-work";
import { looseTokens, parsePage } from "./format";
import { pageSplices } from "./page-diff";
import { plainWords, sanitizeHtml } from "./sanitize";
import vectors from "./testdata/page-diff.vectors.json";

// Only so that something that hangs ends: no answer in here depends on the time.
vi.setConfig({ testTimeout: 120_000 });

describe("the counter", () => {
  const text = (length: number) => "ab ".repeat(length / 3);
  const grows = (run: (text: string) => unknown) =>
    growth(
      () => run(text(600)),
      () => run(text(2_400)),
    );

  it("gives four for work that grows with the text", () => {
    const steady = grows((all) => {
      let words = 0;
      for (const word of all.split(" ")) words += word.length;
      return [words, all.replace(/a(b)/g, "$1"), all.indexOf("c")];
    });
    expect(steady).toBeGreaterThan(3.5);
    expect(steady).toBeLessThan(4.5);
  });

  it.each<[string, (text: string) => unknown]>([
    [
      "a loop in a loop",
      (all) => {
        let same = 0;
        for (let i = 0; i < all.length; i += 1) {
          for (let k = 0; k < i; k += 1) if (all[i] === all[k]) same += 1;
        }
        return same;
      },
    ],
    // The whole rest is looked through from each beginning, and from each end back again.
    ["an expression that searches back", (all) => /(?:[ab ]*)c/.test(all)],
    ["an expression begun anew in the rest", (all) => all.replace(/a(?=[^c]*$)/g, "")],
    [
      "a search from each place",
      (all) => {
        for (let i = 0; i < all.length; i += 30) all.indexOf("c", i);
      },
    ],
    [
      "a list copied for each entry",
      (all) => {
        let out: string[] = [];
        for (let i = 0; i < all.length; i += 1) out = [...out, all[i]];
        return out;
      },
    ],
  ])("gives far more for %s", (_, run) => {
    expect(grows(run)).toBeGreaterThan(2 * MOST_GROWTH);
  });

  it("gives the same each time", () => {
    const run = () => parsePage('<div id="a" class="t">x</div>\n'.repeat(50));
    run();
    expect(growth(run, run)).toBe(1);
  });
});

describe("a hostile file", () => {
  const parts = [
    'a" class="s ',
    '<svg id="a" class="s"',
    "<svg id=",
    '<div id="a" class="t">',
    '<section id="a">\n',
    "<section ",
    " a",
    "a",
    '<div id="a" class="t">x</div>\n',
    '" class="t',
    "</section>",
  ];
  const leads = ["", "<svg id=x", '<div id="a" class="t">'];
  const files = parts.flatMap((part) => leads.map((lead) => [part, lead] as const));

  const more: [part: string, lead: string][] = [
    // Blanks between letters: each was the beginning of an attribute that did not come.
    [" ", "x"],
    ["\t \u00a0", "x"],
    // Each letter was the beginning of a name without a value.
    ["a", '<svg id="a" class="s" '],
    // Tags as other programs write them, whole ones and such as never end.
    ['<svg class=s id=a><path d="m0 0 5 5"/></svg>', ""],
    ["<svg class=s id=a>", ""],
    ["<svg class=s id=a></svg>", ""],
    ["<div class=t id=a>", ""],
    ["<div class=u id=a>x</div>", ""],
  ];

  it.each([
    ...files,
    ...more,
  ])("is read in no more work than its length: many %j behind %j", (part, lead) => {
    growsWithLength(parsePage, part, lead);
  });
});

describe("a hostile text", () => {
  it.each([
    "<",
    "<a",
    "<a ",
    '<a "',
    "<b>",
    "<li>",
    "&",
    "&#",
    "<!-- -->",
    "</",
    "<a href='",
    // Once, `sanitizeHtml` looked through the whole text for each of these: 16 times the work for four times the length.
    "<!--",
    "&copy;",
    "&amp;copy;",
    " ",
  ])("is made safe in no more work than its length: many %j", (part) => {
    growsWithLength(sanitizeHtml, part);
  });

  it("is made safe in no more work than its length: a tag whose name does not end", () => {
    growsWithLength(sanitizeHtml, "a", "<");
  });

  // Many were open, and each of the others looked through all of them for one that was not there.
  it.each([
    ["<b>", "</i>"],
    ["<b>", "<li>"],
  ])("is made safe in no more work than its length: many %j, then many %j", (open, then) => {
    const run = (times: number) => () => void sanitizeHtml(open.repeat(times) + then.repeat(times));
    expect(growth(run(500), run(2_000))).toBeLessThan(MOST_GROWTH);
  });

  it.each([" ", "\u00a0", " \n", "\n"])("is read as plain words in no more: many %j", (part) => {
    growsWithLength(plainWords, part, "x");
  });

  it.each([
    " ",
    " a",
    'class="t" ',
    "id=",
    "a",
  ])("is cut into tokens in no more: many %j", (part) => {
    growsWithLength(looseTokens, part, "x");
  });
});

describe("two pages compared", () => {
  const page = (line: string, changed: string, bytes: number) => {
    let out = "";
    for (let i = 0; out.length < bytes; i += 1) {
      out += (i % 2 === 0 ? changed : line).replace("{i}", `${i}`);
    }
    return out;
  };

  // The pages themselves are compared in `page-diff.test.ts`; smaller ones tell the growth as well as the largest.
  it.each(vectors.large)("take no more work than their length: $name", ({
    line,
    changed,
    bytes,
  }) => {
    const change = (part: number) => {
      const [old, next] = [page(line, line, bytes / part), page(line, changed, bytes / part)];
      return () => pageSplices(old, next);
    };
    expect(growth(change(64), change(16))).toBeLessThan(MOST_GROWTH);
  });
});
