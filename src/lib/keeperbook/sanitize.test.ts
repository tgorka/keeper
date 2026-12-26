import { describe, expect, it } from "vitest";
import { randomFrom } from "./page-model-harness";
import { htmlTokens, plainWords, safeImageSrc, sanitizeHtml } from "./sanitize";

const ALLOWED = new Set(["B", "I", "U", "S", "MARK", "CODE", "A", "BR", "UL", "OL", "LI"]);

/** What a browser makes of the results, each in a box of its own: nothing but the allowlist, whatever went in. */
function inspect(...results: string[]): string[] {
  const { body } = new DOMParser().parseFromString(
    `<body>${results.map((html) => `<div>${html}</div>`).join("")}`,
    "text/html",
  );
  const wrong: string[] = [];
  if (body.childNodes.length !== results.length) wrong.push("one broke out of its box");
  [...body.children].forEach((box, i) => {
    if (box.tagName !== "DIV") wrong.push(`${results[i]}: box is ${box.tagName}`);
    for (const element of box.querySelectorAll("*")) {
      const tag = element.tagName;
      if (!ALLOWED.has(tag)) wrong.push(`${results[i]}: ${tag}`);
      for (const { name, value } of element.attributes) {
        const fine =
          (tag === "A" && name === "href" && /^(https?:\/\/|mailto:|keeper:\/\/)/i.test(value)) ||
          (tag === "UL" && name === "class" && value === "todo") ||
          (tag === "LI" && name === "class" && value === "done");
        if (!fine) wrong.push(`${results[i]}: ${tag} ${name}=${value}`);
      }
    }
  });
  return wrong;
}

describe("sanitizeHtml", () => {
  it.each([
    ["plain words", "plain words"],
    [
      "<b>a</b><i>b</i><u>c</u><s>d</s><mark>e</mark><code>f</code><br>",
      "<b>a</b><i>b</i><u>c</u><s>d</s><mark>e</mark><code>f</code><br>",
    ],
    ["<strong onclick=x()>a</strong><em>b</em>", "<b>a</b><i>b</i>"],
    [
      '<a href="https://example.org/?a=1&amp;b=2" target=_blank>x</a>',
      '<a href="https://example.org/?a=1&amp;b=2">x</a>',
    ],
    ['<a href="java&#10;script:alert(1)">x</a>', "x"],
    ['<a href="data:text/html,x">x</a><a href="//example.org">y</a>', "xy"],
    ["a<script>alert(1)</script>b<style>*{}</style>c", "abc"],
    ['<img src=x onerror="alert(1)">x', "x"],
    ["<p>one</p><p>two</p>", "one<br>two"],
    ["one\ntwo\u2028three", "one two three"],
    ["a < b & c > d", "a &lt; b &amp; c &gt; d"],
    ["&lt;script&gt; &copy; &#65;", "&lt;script&gt; &copy; A"],
    ["<b>open <i>both", "<b>open <i>both</i></b>"],
    ["<b>x</i></b></div></section>", "<b>x</b>"],
    [
      '<ul class="todo"><li class="done">a<li>b</ul>',
      '<ul class="todo"><li class="done">a</li><li>b</li></ul>',
    ],
    ['<ul class="evil"><li class="x">a</li></ul>', "<ul><li>a</li></ul>"],
    ["<li>alone</li>", "alone"],
  ])("%s", (input, expected) => {
    expect(sanitizeHtml(input)).toBe(expected);
    expect(inspect(sanitizeHtml(input))).toEqual([]);
  });

  it("lets nothing else through and settles at once, for 4,000 random mixtures", () => {
    const parts =
      `<b> </b> <a <a\u0020href= "javascript:x" 'https://a' > < </ /> <svg> <svg/onload=x> <math> <script> </script> <style> </style> <!-- --> --!> <li> </li> <ul> </ul> <ul\u0020class="todo"> </div> </section> <div> <iframe\u0020src=x> <img\u0020src=x\u0020onerror=x> &lt; &#60; &#x3c; & &amp &copy; " ' = \u0000 \u00a0 \n <template> </template> <textarea> <title> </title> <noscript> <br> <br/> <B\u0020STYLE=x> words 😀 <form> <input>`.split(
        " ",
      );
    const random = randomFrom(5);
    const results: string[] = [];
    for (let n = 0; n < 4000; n += 1) {
      const count = 1 + Math.floor(random() * 14);
      const input = Array.from(
        { length: count },
        () => parts[Math.floor(random() * parts.length)],
      ).join("");
      const once = sanitizeHtml(input);
      results.push(once);
      expect(sanitizeHtml(once), JSON.stringify(input)).toBe(once);
      expect(once).not.toMatch(/[\r\n\u2028\u2029]/);
      expect(htmlTokens(once).join("")).toBe(once);
    }
    expect(inspect(...results)).toEqual([]);
  });
});

describe("words and pictures", () => {
  it("reads as plain text", () => {
    expect(
      plainWords('<b>To</b> do:<ul class="todo"><li>milk &amp; bread</li><li>tea</li></ul>end'),
    ).toBe("To do:\nmilk & bread\ntea\nend");
  });

  it("keeps blanks but for those at the end of a line, as one plain expression would say it", () => {
    const random = randomFrom(11);
    const pieces = [
      " ",
      "  ",
      "\t",
      "\u00a0",
      "\u2003",
      "\r",
      "\n",
      "\u2028",
      "x",
      "milk",
      "<br>",
      "&",
    ];
    for (let i = 0; i < 4_000; i += 1) {
      const words = Array.from(
        { length: 1 + Math.floor(random() * 12) },
        () => pieces[Math.floor(random() * pieces.length)],
      ).join("");
      // Slow for many blanks, and so only the measure here.
      const plain = words
        .replace(/<br>/g, "\n")
        .replace(/[ \t\u00a0]*\n\s*/g, "\n")
        .trim();
      expect(plainWords(words), JSON.stringify(words)).toBe(plain);
    }
  });

  it("takes a picture only from the folder beside the page", () => {
    expect(safeImageSrc("assets/4f1c0d2e.png")).toBe("assets/4f1c0d2e.png");
    for (const src of [
      "assets/../x.png",
      "assets/a/b.png",
      "/assets/x.png",
      "https://example.org/x.png",
      "assets/",
      "assets/.x",
      "data:image/png;base64,x",
      "assets/x%2f..png",
      "assets/x.png?y",
      "assets\\x.png",
      "file:///x",
    ]) {
      expect(safeImageSrc(src), src).toBeNull();
    }
  });
});
