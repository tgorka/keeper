import { describe, expect, it } from "vitest";
import {
  isPageText,
  looseTokens,
  newElementId,
  newPageText,
  pageWords,
  parsePage,
  splitLines,
  unreadLines,
  writeElement,
} from "./format";
import { createPageModel } from "./page-model";
import { randomFrom } from "./page-model-harness";
import { TEMPLATE_IDS } from "./templates";
import type { ImageElement, StrokeElement, TextElement } from "./types";

const stroke: StrokeElement = {
  type: "stroke",
  id: "e8f3a1c0dz",
  rev: 1,
  band: "b1",
  x: 120.4,
  y: 3.2,
  kind: "pen",
  ink: "blue",
  width: 2.4,
  points: [0, 0, 12, 8, 21, 5],
  pressure: [0, 0, 1],
};
const text: TextElement = {
  type: "text",
  id: "k0c7r5m2ab",
  rev: 3,
  band: "b1",
  x: 80,
  y: 10,
  w: 420,
  ink: "ink",
  size: "body",
  html: "Words with <b>weight</b>.<br>Second &amp; last.",
};
const image: ImageElement = {
  type: "image",
  id: "p1q8w3e6ty",
  rev: 1,
  band: "b1",
  x: 600,
  y: 0,
  w: 320,
  h: 200,
  src: "assets/4f1c0d2e.png",
  alt: 'a "lake" & a hill',
};
const page = (...lines: string[]) =>
  `<main class="page ruled" data-template="ruled" style="width:1200px">\n<section id="b1">\n${lines.join("")}</section>\n<section id="b2">\n</section>\n</main>\n`;
const ids = (body: string) => [...parsePage(body).elements.keys()];

describe("a page's file", () => {
  it("is whole HTML with one line for each thing", () => {
    const file = newPageText({ title: "A <new> page", bands: 3 });
    expect(isPageText(file)).toBe(true);
    expect(isPageText("<!doctype html><html><body>x</body></html>")).toBe(false);
    expect(file.startsWith("<!doctype html>\n")).toBe(true);
    expect(file.match(/^<style>.*<\/style>$/gm)).toHaveLength(1);
    expect(file).not.toMatch(/<script|<link|@import|https?:\/\/(?!www\.w3\.org\/2000\/svg)/);
    const doc = parsePage(file);
    expect(doc.meta).toEqual({ title: "A <new> page", template: "dots", width: 1200 });
    expect(doc.bands).toHaveLength(3);
    expect(parsePage(newPageText({ title: "x" })).bands).toHaveLength(40);
    expect(parsePage(newPageText({ title: "x", template: "board" })).meta.width).toBe(2400);
    const { body } = new DOMParser().parseFromString(file, "text/html");
    expect(body.querySelectorAll("main > section")).toHaveLength(3);
  });

  it.each(TEMPLATE_IDS)("keeps the template %s apart from the width", (template) => {
    expect(parsePage(newPageText({ title: "", template, width: 2400 })).meta).toEqual({
      title: "",
      template,
      width: 2400,
    });
  });

  it("writes each element on exactly one line and reads it back the same", () => {
    for (const element of [
      stroke,
      text,
      image,
      { ...stroke, points: [0, 0], pressure: null, width: 4.1, ink: "ink" },
      { ...stroke, kind: "marker", ink: "mark", width: 32, x: -3.7, y: 0 },
      { ...text, size: "large", ink: "teal", html: "" },
    ] as const) {
      const line = writeElement(element);
      expect(splitLines(line)).toHaveLength(1);
      const back = parsePage(page(line)).elements.get(element.id);
      expect(back).toEqual(element);
      if (back !== undefined) expect(writeElement(back)).toBe(line);
    }
  });

  it("keeps the documented form", () => {
    expect(writeElement(stroke)).toBe(
      '<svg id="e8f3a1c0dz" class="s blue" style="left:120px;top:3px" data-p="00Z"><path d="m4 2 12 8 9-3"/></svg>\n',
    );
  });

  it("makes ids of ten letters and digits", () => {
    for (let i = 0; i < 100; i += 1) expect(newElementId()).toMatch(/^[a-z][a-z0-9]{9}$/);
  });
});

describe("reading what a merge left", () => {
  const line = writeElement(stroke);
  const second = writeElement({ ...stroke, id: "zz00000002" });

  it("takes the higher revision, then the later line", () => {
    const high = writeElement({ ...stroke, rev: 5, x: 500 });
    const later = writeElement({ ...stroke, rev: 5, x: 700 });
    expect(parsePage(page(high, line)).elements.get(stroke.id)?.x).toBe(500);
    expect(parsePage(page(high, later, line)).elements.get(stroke.id)?.x).toBe(700);
  });

  it.each([
    ["loose letters around it", [`13${line.trimEnd()}5"\n`]],
    ["a lost first sign", [line.slice(1)]],
    ["a lost beginning", [line.slice('<svg id="'.length)]],
    ["a beginning too many", [`<svg id="${line}`]],
    ["a lost end", [line.replace('"/></svg>', "")]],
    ["the beginning of a band around it", [`<section id="${line}`]],
  ])("finds a stroke with %s", (_, lines) => {
    const found = parsePage(page(...lines, second)).elements;
    expect([...found.keys()]).toEqual([stroke.id, "zz00000002"]);
    expect(found.get(stroke.id)).toMatchObject({ points: stroke.points, x: 120.4 });
  });

  it("takes the end of a style for no id", () => {
    const loose =
      ' class="t" style="left:10px;top:5px;width:400px" class="t" style="width:400px"ab';
    const elements = parsePage(page(loose + writeElement(text), second)).elements;
    expect([...elements.keys()]).toEqual([text.id, "zz00000002"]);
    expect(elements.get(text.id)).toMatchObject({ html: text.html });
  });

  it("finds every element of one line", () => {
    const both = line.trimEnd() + writeElement(text).trimEnd() + second;
    expect(ids(page(both)).sort()).toEqual([stroke.id, text.id, "zz00000002"].sort());
  });

  it("puts what stands outside every band into the band before it, or the first", () => {
    const body = page(line).replace("</section>\n", `</section>\n${second}`);
    expect(parsePage(body).elements.get("zz00000002")?.band).toBe("b1");
    const early = page().replace('<section id="b1">', `${line}<section id="b1">`);
    expect(parsePage(early).elements.get(stroke.id)?.band).toBe("b1");
    expect(ids(line)).toEqual([stroke.id]);
  });

  it("counts a band twice when it stands twice, and one whose end is lost", () => {
    const body = page().replace(
      '<section id="b2">\n</section>',
      `<section id="b1">\n${line}<section id="b2">\n</section>`,
    );
    const doc = parsePage(body);
    expect(doc.bands.map((band) => band.id)).toEqual(["b1", "b1~2", "b2"]);
    expect(doc.elements.get(stroke.id)?.band).toBe("b1~2");
  });

  it("keeps a stroke on the paper when two moves ran into one number", () => {
    const x = parsePage(page(line.replace("left:120px", "left:13055px"))).elements.get(
      stroke.id,
    )?.x;
    expect(x).toBeGreaterThanOrEqual(0);
    expect(x).toBeLessThanOrEqual(1200);
  });

  it("joins the words of a box that stands twice or was typed into where it stood before", () => {
    const old = `<div id="${text.id}" class="u"> typed there</div>\n`;
    const now = writeElement({ ...text, html: "one two" }).replace(text.id, `${text.id}.a1b2c3`);
    expect(parsePage(page(old, now)).elements.get(text.id)).toMatchObject({
      html: "one two typed there",
    });
    const copy = `<div id="${text.id}" class="v">one big two</div>\n`;
    expect(parsePage(page(copy, now)).elements.get(text.id)).toMatchObject({ html: "one big two" });
  });

  it.each([
    [
      "attributes that lost their tag",
      ' class="t" data-r="3" style="left:80px;top:10px;width:420px"',
      false,
    ],
    ["two sets of them", ' class="t green" style="left:8.5px" class="u"', false],
    ["the signs of a torn tag", '">', false],
    ["empty formatting", "<b></b><br>", false],
    ["a typed word", "milk", true],
    ["one typed letter", "x", true],
    ["a typed number", "42", true],
    ["a word between attributes", ' class="t" style="left:80px"milk class="u"', true],
    ["a formatted word", "<b>milk</b>", true],
    ["an attribute keeper does not write itself", ' title="call Ada"', true],
    ["the beginning of a stroke", '<svg id="a1" class="s" style="left:1px', true],
    ["a stroke without its beginning and its place", 'd="m0 0 5 5 9-3"/></svg>', true],
  ])("%s: %s, told as unread: %s", (_, left, told) => {
    for (const lines of [[`${left}\n`, line], [left + line]]) {
      const doc = parsePage(page(...lines));
      expect(doc.elements.get(stroke.id)).toMatchObject({ points: stroke.points });
      expect([...doc.unread]).toEqual(told ? ["b1"] : []);
    }
  });

  it("draws nothing it cannot trust and counts what it cannot show", () => {
    const foreign = writeElement(image).replace("assets/4f1c0d2e.png", "https://example.org/x.png");
    expect(ids(page(foreign))).toEqual([]);
    expect(unreadLines(page(foreign))).toBe(1);
    expect(unreadLines(page(line, writeElement(text)))).toBe(0);
    expect(unreadLines(newPageText({ title: "x" }))).toBe(0);
  });

  it("finds attributes without their tag as one plain expression would, whatever blanks there are", () => {
    // Slow for many blanks, and so only the measure here.
    const plain =
      /\s*(?:class="[a-z0-9 -]*"|data-r="\d*"|id="[\w.-]*"|style="(?:(?:left|top|width|height):-?[\d.]*px;?)*")/g;
    const random = randomFrom(12);
    const pieces = [
      " ",
      "  ",
      "\t",
      "\u00a0",
      "\n",
      "x",
      "milk",
      '"',
      "=",
      "class=",
      'class="t"',
      'id="a"',
    ];
    pieces.push(
      'id="',
      'data-r="3"',
      'style="left:8px;top:3px"',
      'style="left:',
      ' class="t blue"',
    );
    for (let i = 0; i < 4_000; i += 1) {
      const text = Array.from(
        { length: 1 + Math.floor(random() * 14) },
        () => pieces[Math.floor(random() * pieces.length)],
      ).join("");
      const tokens: string[] = [];
      let at = 0;
      for (const m of text.matchAll(plain)) {
        tokens.push(...text.slice(at, m.index), m[0]);
        at = m.index + m[0].length;
      }
      expect(looseTokens(text), JSON.stringify(text)).toEqual([...tokens, ...text.slice(at)]);
    }
  });

  it("still finds a stroke and a box behind many that have no end", () => {
    const torn = "<svg class=s id=torn>".repeat(200);
    const whole = writeElement(stroke).trimEnd() + writeElement(text).trimEnd();
    expect(ids(page(`${torn}${whole}\n`))).toEqual([text.id, stroke.id]);
  });

  it("tells it when a line has too many beginnings without an end to look for more", () => {
    const torn = "<svg class=s id=torn>".repeat(400);
    // Attributes alone are nobody's work and would not be told.
    expect(unreadLines(`${torn}<div class=t id=far> class="t"${" ".repeat(2_500)}\n`)).toBe(1);
  });

  it("never fails, whatever is cut out of a page", () => {
    const file = newPageText({ title: "x", bands: 2 }).replace(
      "</section>\n",
      `${line}${writeElement(text)}${writeElement(image)}</section>\n`,
    );
    const start = file.indexOf("<main");
    for (let at = start; at < file.length; at += 3) {
      const doc = parsePage(file.slice(0, at) + file.slice(at + 40));
      expect(doc.bands.length).toBeGreaterThan(0);
      for (const element of doc.elements.values()) {
        expect(doc.bands.some((band) => band.id === element.band)).toBe(true);
      }
    }
    expect(parsePage("").bands).toHaveLength(1);
  });
});

describe("a page somebody else wrote", () => {
  const foreign = `<main style='width: 1200px' class='page ruled' id=top>
<section data-x="1" id='b1' >
<svg class='pen s blue' aria-label="a wave" style=" top: 3px; left: 120px ; z-index:4" xmlns="http://www.w3.org/2000/svg" data-p='00Z' id=e8f3a1c0dz viewBox="0 0 1 1"><path fill="none" d='m4 2 12 8 l9 -3' style="stroke-width: 24" /></svg>
<div  style="width:420px;top:10px;left:80px"  data-r='3' class="body t" title="note" id="k0c7r5m2ab">Words with <strong>weight</strong>.<br/>Second &amp; last.</div>
<img alt='a "lake" &amp; a hill' src=assets/4f1c0d2e.png id="p1q8w3e6ty" style="left:600px;width:320px;height:200px" class=i />
</section >
<section class="wide" id="b2"></section>
</main>
`;

  it("is read in any order of attributes, any quotes and with attributes keeper does not know", () => {
    const doc = parsePage(foreign);
    expect(doc.meta).toMatchObject({ template: "ruled", width: 1200 });
    expect(doc.bands.map((band) => band.id)).toEqual(["b1", "b2"]);
    expect([...doc.elements.values()]).toEqual([image, text, stroke]);
    expect(unreadLines(foreign)).toBe(0);
  });

  it.each([
    "class id style data-p",
    "style class data-p id",
    "data-p id class style",
  ])("finds a stroke with its attributes as %s", (order) => {
    const all: Record<string, string> = {
      id: 'id="e8f3a1c0dz"',
      class: 'class="s blue"',
      style: 'style="left:120px;top:3px"',
      "data-p": 'data-p="00Z"',
    };
    const tag = order
      .split(" ")
      .map((name) => all[name])
      .join(" ");
    const line = `<svg ${tag}><path d="m4 2 12 8 9-3"/></svg>\n`;
    expect(parsePage(page(line)).elements.get(stroke.id)).toEqual(stroke);
  });

  it("can be worked on: a change writes keeper's own order and keeps what it does not know", () => {
    const model = createPageModel(foreign);
    const words = model.doc.elements.get(text.id) as TextElement;
    model.apply({ kind: "text", id: text.id, html: words.html.replace("last", "very last") });
    expect(model.text).toContain('title="note" id="k0c7r5m2ab">Words');
    model.apply({
      kind: "replace",
      elements: [
        { ...stroke, x: 300 },
        { ...words, html: "moved", x: 5 },
      ],
    });
    expect(model.text).toMatch(
      /<svg id="e8f3a1c0dz" class="s blue" data-r="2" [^\n]*aria-label="a wave"/,
    );
    expect(model.text).toMatch(
      /<div id="k0c7r5m2ab" class="t" data-r="4" [^\n]* title="note">moved<\/div>/,
    );
    expect(model.doc).toEqual(parsePage(model.text));
    model.apply({ kind: "remove", ids: [stroke.id, text.id, image.id] });
    expect(model.doc.elements.size).toBe(0);
    expect(model.text).not.toMatch(/<svg|<div|<img/);
  });

  it("is not drawn wrong: a path that is no stroke stays in the file", () => {
    const curve =
      '<svg id="c000000001" class="s" style="left:1px;top:1px"><path d="M0 0C1 2 3 4 5 6"/></svg>\n';
    expect(ids(page(curve))).toEqual([]);
    expect(unreadLines(page(curve))).toBe(1);
  });

  it("never writes back what could make a page act", () => {
    const evil =
      '<svg class="s" onload="x()" id="c000000001" style="left:1px;top:1px"><path d="m0 0 5 5"/></svg>\n';
    const model = createPageModel(page(evil));
    const mine = model.doc.elements.get("c000000001") as StrokeElement;
    model.apply({ kind: "replace", elements: [{ ...mine, x: 9 }] });
    expect(model.text).not.toContain("onload");
  });
});

it("gives title and words from top to bottom", () => {
  const top = { ...text, id: "aaaaaaaaa1", y: 0, html: "<b>First</b> &lt;1&gt;" };
  expect(
    pageWords(
      parsePage(
        `<title>Lake</title>\n${page(writeElement(text), writeElement(top), writeElement(stroke))}`,
      ),
    ),
  ).toBe("Lake\nFirst <1>\nWords with weight.\nSecond & last.");
});
