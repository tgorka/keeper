import { describe, expect, it, vi } from "vitest";
import { growth, MOST_GROWTH, workOf } from "./counted-work";
import { newElementId, newPageText, parsePage } from "./format";
import { createPageModel } from "./page-model";
import { letter, randomFrom } from "./page-model-harness";
import { smoothAndThin } from "./stroke-codec";
import type { ImageElement, PageModel, StrokeElement, TextElement, TextSplice } from "./types";

function spliced(text: string, splices: readonly TextSplice[]): string {
  let out = "";
  let at = 0;
  for (const { from, to, insert } of splices) {
    out += text.slice(at, from) + insert;
    at = to;
  }
  return out + text.slice(at);
}

/** Runs an act and proves that its splices are the change and that text and model are one. */
function act(model: PageModel, run: (model: PageModel) => readonly TextSplice[]) {
  const before = model.text;
  const splices = run(model);
  expect(spliced(before, splices)).toBe(model.text);
  expect(model.doc).toEqual(parsePage(model.text));
  return splices;
}

const open = (bands = 4) => createPageModel(newPageText({ title: "Page", bands }));
const band = (model: PageModel, i: number) => model.doc.bands[i].id;
const stroke = (over: Partial<StrokeElement> = {}): StrokeElement => ({
  type: "stroke",
  id: newElementId(),
  rev: 1,
  band: "",
  x: 100,
  y: 5,
  kind: "pen",
  ink: "ink",
  width: 2.4,
  points: [0, 0, 40, 30, 90, -10],
  pressure: null,
  ...over,
});
const box = (over: Partial<TextElement> = {}): TextElement => ({
  type: "text",
  id: newElementId(),
  rev: 1,
  band: "",
  x: 80,
  y: 0,
  w: 400,
  ink: "ink",
  size: "body",
  html: "one <b>two</b> &amp; three",
  ...over,
});
const picture = (over: Partial<ImageElement> = {}): ImageElement => ({
  type: "image",
  id: newElementId(),
  rev: 1,
  band: "",
  x: 10,
  y: 0,
  w: 50,
  h: 40,
  src: "assets/a.png",
  alt: "",
  ...over,
});
/** Another person with the same page. */
const other = (model: PageModel) => createPageModel(model.text);

describe("acts and the text they touch", () => {
  it("writes a stroke as one new line and changes nothing else", () => {
    const model = open();
    const splices = act(model, (m) =>
      m.apply({ kind: "add", elements: [stroke({ band: band(m, 1) })] }),
    );
    expect(splices).toHaveLength(1);
    expect(splices[0].from).toBe(splices[0].to);
    expect(splices[0].insert).toMatch(/^<svg [^\n]*<\/svg>\n$/);
  });

  it("puts an element where its nib first touched, whatever band was named", () => {
    const model = open();
    const mine = stroke({ band: band(model, 0), y: 95, points: [20, 10, 20, -600] });
    model.apply({ kind: "add", elements: [mine] });
    expect(model.doc.elements.get(mine.id)).toMatchObject({
      band: band(model, 2),
      x: 102,
      y: 16,
      points: [0, 0, 0, -610],
    });
    const above = box({ band: band(model, 2), y: -45 });
    model.apply({ kind: "add", elements: [above] });
    expect(model.doc.elements.get(above.id)).toMatchObject({ band: band(model, 0), y: 35 });
  });

  it("replaces a changed stroke by one whole line with a higher revision", () => {
    const model = open();
    const mine = stroke({ band: band(model, 1) });
    model.apply({ kind: "add", elements: [mine, stroke({ band: band(model, 1) })] });
    const splices = act(model, (m) =>
      m.apply({ kind: "replace", elements: [{ ...mine, x: 300 }] }),
    );
    expect(splices).toHaveLength(1);
    expect(model.text.slice(splices[0].from, splices[0].from + 9)).toBe('<svg id="');
    expect(splices[0].insert).toContain('data-r="2"');
    expect(splices[0].insert.endsWith("</svg>\n")).toBe(true);
    expect(
      act(model, (m) => m.apply({ kind: "replace", elements: [{ ...mine, x: 300 }] })),
    ).toEqual([]);
  });

  it("makes room with band lines only and moves no element", () => {
    const model = open();
    const mine = stroke({ band: band(model, 1) });
    model.apply({ kind: "add", elements: [mine] });
    const before = model.doc.elements.get(mine.id);
    const splices = act(model, (m) => m.apply({ kind: "room", before: band(m, 1), count: 2 }));
    expect(splices).toHaveLength(1);
    expect(splices[0].insert).toMatch(/^(<section id="[a-z0-9]{10}">\n<\/section>\n){2}$/);
    expect(model.doc.elements.get(mine.id)).toBe(before);
    expect(model.doc.bands.findIndex((it) => it.id === mine.band)).toBe(3);
    act(model, (m) => m.apply({ kind: "room", before: null, count: 1 }));
    expect(model.doc.bands).toHaveLength(7);
    expect(model.apply({ kind: "room", before: "nowhere", count: 1 })).toEqual([]);
  });

  it("closes only empty bands and keeps one", () => {
    const model = open(3);
    const ids = model.doc.bands.map((it) => it.id);
    model.apply({ kind: "add", elements: [stroke({ band: ids[1] })] });
    act(model, (m) => m.apply({ kind: "close", bands: ids }));
    expect(model.doc.bands.map((it) => it.id)).toEqual([ids[1]]);
    const empty = open(3);
    act(empty, (m) => m.apply({ kind: "close", bands: m.doc.bands.map((it) => it.id) }));
    expect(empty.doc.bands).toHaveLength(1);
  });

  it("splices words letter by letter and cuts no tag and no entity", () => {
    const model = open();
    const mine = box({ band: band(model, 0) });
    model.apply({ kind: "add", elements: [mine] });
    const typed = act(model, (m) =>
      m.apply({ kind: "text", id: mine.id, html: "one <b>two!</b> &amp; three" }),
    );
    expect(typed).toEqual([{ from: expect.any(Number), to: expect.any(Number), insert: "!" }]);
    const swapped = act(model, (m) =>
      m.apply({ kind: "text", id: mine.id, html: "one <i>two!</i> &lt; three" }),
    );
    expect(swapped.map((it) => it.insert)).toEqual(["<i>", "</i>", "&lt;"]);
    expect(model.doc.elements.get(mine.id)?.rev).toBe(1);
    act(model, (m) => m.apply({ kind: "text", id: mine.id, html: "<script>x</script>safe\nend" }));
    expect(model.doc.elements.get(mine.id)).toMatchObject({ html: "safe end" });
  });

  it("changes several things as one act", () => {
    const model = open();
    const [a, b, c] = [
      stroke({ band: band(model, 0) }),
      box({ band: band(model, 1) }),
      picture({ band: band(model, 1) }),
    ];
    act(model, (m) =>
      m.apply([
        { kind: "add", elements: [a, b, c] },
        { kind: "room", before: band(m, 0), count: 1 },
      ]),
    );
    act(model, (m) =>
      m.apply([
        { kind: "remove", ids: [a.id] },
        {
          kind: "replace",
          elements: [
            { ...b, y: 90, html: "new" },
            { ...c, w: 90 },
          ],
        },
        { kind: "meta", meta: { title: "Two & more", template: "music", width: 2400 } },
      ]),
    );
    expect(model.doc.meta).toEqual({ title: "Two & more", template: "music", width: 2400 });
    act(model, (m) => m.undo());
    expect([...model.doc.elements.keys()].sort()).toEqual([a.id, b.id, c.id].sort());
    // The title is the file's name: it stays.
    expect(model.doc.meta).toEqual({ title: "Two & more", template: "dots", width: 1200 });
    act(model, (m) => m.undo());
    expect(model.doc.elements.size).toBe(0);
    expect(model.canUndo).toBe(false);
  });

  it("gives a new id to what comes with one that is taken, and refuses what a file cannot say", () => {
    const model = open();
    const mine = stroke({ band: band(model, 0) });
    act(model, (m) => m.apply({ kind: "add", elements: [mine, mine, { ...mine, id: "no good" }] }));
    expect(model.doc.elements.size).toBe(3);
    act(model, (m) =>
      m.apply({
        kind: "add",
        elements: [stroke({ points: [] }), picture({ src: "https://example.org/x.png" })],
      }),
    );
    expect(model.doc.elements.size).toBe(3);
  });

  it("orders highlights, pictures, text and ink", () => {
    const model = open();
    const all = [stroke(), box(), stroke({ kind: "marker", ink: "mark" }), picture()].map((it) => ({
      ...it,
      band: band(model, 0),
    }));
    model.apply({ kind: "add", elements: all });
    expect(
      [...model.doc.elements.values()].map((it) => (it.type === "stroke" ? it.kind : it.type)),
    ).toEqual(["marker", "image", "text", "pen"]);
  });
});

describe("what the model does not understand", () => {
  it("stays in the file through every act that is not about it", () => {
    const strange = '<aside data-future="7">someone\'s work, a new kind of thing</aside>\n';
    const start = newPageText({ title: "x", bands: 3 }).replace(
      "</section>\n",
      `${strange}</section>\n`,
    );
    const model = createPageModel(start);
    const mine = stroke({ band: band(model, 0) });
    model.apply({ kind: "add", elements: [mine] });
    model.apply({ kind: "replace", elements: [{ ...mine, x: 5 }] });
    model.apply({ kind: "room", before: band(model, 1), count: 2 });
    model.apply({ kind: "remove", ids: [mine.id] });
    // Something keeper cannot read may be somebody's stroke: the band is not empty.
    act(model, (m) => m.apply({ kind: "close", bands: m.doc.bands.map((it) => it.id) }));
    expect(model.text).toContain(strange);
    expect(model.doc.bands).toHaveLength(1);
  });

  it("is told by band, for as long as it is there", () => {
    const strange = '<aside data-future="7">someone\'s work, a new kind of thing</aside>\n';
    const start = newPageText({ title: "x", bands: 3 });
    const model = createPageModel(start);
    expect(model.doc.unread.size).toBe(0);
    model.acceptRemote(start.replace("</section>\n", `${strange}</section>\n`));
    expect([...model.doc.unread]).toEqual([band(model, 0)]);
    // An act beside it does not make a new set of it.
    const { unread } = model.doc;
    act(model, (m) => m.apply({ kind: "add", elements: [stroke({ band: band(m, 2) })] }));
    expect(model.doc.unread).toBe(unread);
    model.acceptRemote(model.text.replace(strange, ""));
    expect(model.doc.unread.size).toBe(0);
  });

  it("goes along with an element: a foreign ink and recognised words", () => {
    const line =
      '<svg id="a000000001" class="s violet" style="left:10px;top:1px" data-text="lake"><path d="m0 0 9 9"/></svg>\n';
    const model = createPageModel(
      newPageText({ title: "x", bands: 2 }).replace("</section>\n", `${line}</section>\n`),
    );
    const mine = model.doc.elements.get("a000000001") as StrokeElement;
    expect(mine.ink).toBe("ink");
    act(model, (m) => m.apply({ kind: "replace", elements: [{ ...mine, x: 50 }] }));
    expect(model.text).toMatch(/class="s violet"[^\n]*data-text="lake"/);
    act(model, (m) =>
      m.apply({ kind: "replace", elements: [{ ...mine, ink: "red", points: [0, 0, 5, 5] }] }),
    );
    expect(model.text).toContain('class="s red"');
    expect(model.text).not.toContain("data-text");
  });
});

describe("one changes a box while another removes it", () => {
  const remnant = ' class="t" data-r="3" style="left:80px;top:10px;width:420px"';
  /** A page as the merge leaves it: `left` stands in the second row, in front of a stroke or on a line of its own. */
  const merged = (left: string, inFront = false) => {
    const model = open();
    const ink = stroke({ band: band(model, 1) });
    model.apply({ kind: "add", elements: [ink] });
    const text = model.text.replace(
      `<svg id="${ink.id}"`,
      (it) => left + (inFront ? "" : "\n") + it,
    );
    return { model: createPageModel(text), ink };
  };

  it.each([
    false,
    true,
  ])("the attributes that are left go with the next change of that row (in front: %s)", (inFront) => {
    const { model } = merged(remnant, inFront);
    expect(model.doc.unread.size).toBe(0);
    act(model, (m) => m.apply({ kind: "add", elements: [stroke({ band: band(m, 2) })] }));
    act(model, (m) => m.apply({ kind: "room", before: band(m, 0), count: 1 }));
    // Another row: nobody has to do with it yet.
    expect(model.text).toContain(remnant);
    act(model, (m) => m.apply({ kind: "add", elements: [stroke({ band: band(m, 2) })] }));
    expect(model.text).not.toContain(remnant);
    expect(model.doc.elements.size).toBe(3);
    act(model, (m) => m.undo());
    expect(model.doc.elements.size).toBe(2);
  });

  it.each([
    false,
    true,
  ])("the letters that were typed stay, whatever happens to the row (in front: %s)", (inFront) => {
    const { model, ink } = merged(`${remnant}milk`, inFront);
    const row = band(model, 1);
    expect([...model.doc.unread]).toEqual([row]);
    act(model, (m) => m.apply({ kind: "replace", elements: [{ ...ink, x: 400 }] }));
    act(model, (m) => m.apply({ kind: "remove", ids: [ink.id] }));
    act(model, (m) => m.apply({ kind: "close", bands: [row] }));
    act(model, (m) => m.undo());
    expect(model.text).toMatch(/^milk$/m);
    expect(model.text).not.toContain(remnant);
    expect([...model.doc.unread]).toEqual([row]);
    expect(model.doc.bands.some((it) => it.id === row)).toBe(true);
  });

  it("letters in front of the end of a row keep the row", () => {
    const start = newPageText({ title: "x", bands: 2 }).replace("</section>", "milk</section>");
    const model = createPageModel(start);
    expect(act(model, (m) => m.apply({ kind: "close", bands: [band(m, 0)] }))).toEqual([]);
    act(model, (m) => m.apply({ kind: "add", elements: [stroke({ band: band(m, 0) })] }));
    expect(model.text).toContain("milk</section>");
  });

  it("leaves attributes alone inside a tag that another program wrote over several lines", () => {
    const foreign =
      '<svg id="a000000001"\n  class="s"\n  style="left:1px;top:1px"\n><path d="m0 0 5 5"/></svg>\n';
    const start = newPageText({ title: "x", bands: 2 }).replace(
      "</section>\n",
      `${foreign}</section>\n`,
    );
    const model = createPageModel(start);
    expect([...model.doc.unread]).toEqual([band(model, 0)]);
    act(model, (m) => m.apply({ kind: "add", elements: [stroke({ band: band(m, 0) })] }));
    expect(model.text).toContain(foreign);
  });
});

describe("writing below the page's last row", () => {
  it.each(["add", "replace"] as const)("%s and the rows it needs are one act", (kind) => {
    const model = open(4);
    const mine = stroke({ band: band(model, 0) });
    if (kind === "replace") model.apply({ kind: "add", elements: [mine] });
    const before = model.doc;
    // Row 7 is not there yet: 190 below the top of the last one, in whatever order the act is put together.
    const low = { ...mine, band: band(model, 3), y: 190 };
    act(model, (m) =>
      m.apply([
        { kind, elements: [low] },
        { kind: "room", before: null, count: 24 },
      ]),
    );
    expect(model.doc.bands).toHaveLength(28);
    expect(model.doc.elements.get(mine.id)).toMatchObject({ band: band(model, 7), y: 30 });
    act(model, (m) => m.undo());
    expect(model.doc.bands).toHaveLength(4);
    expect([...model.doc.elements.keys()]).toEqual([...before.elements.keys()]);
    expect(model.canUndo).toBe(kind === "replace");
  });
});

describe("undo is one's own", () => {
  it("takes back and brings back each kind of act", () => {
    const model = open();
    const mine = stroke({ band: band(model, 1) });
    const words = box({ band: band(model, 2) });
    const states = [model.doc];
    for (const op of [
      { kind: "add", elements: [mine, words] },
      { kind: "replace", elements: [{ ...mine, y: 100, ink: "red" }] },
      { kind: "text", id: words.id, html: "one" },
      { kind: "replace", elements: [{ ...words, html: "one", y: -60 }] },
      { kind: "room", before: band(model, 0), count: 3 },
      { kind: "remove", ids: [mine.id, words.id] },
    ] as const) {
      act(model, (m) => m.apply(op));
      states.push(model.doc);
    }
    const plain = (doc: typeof model.doc) => ({
      ...doc,
      elements: Object.fromEntries([...doc.elements].map(([id, it]) => [id, { ...it, rev: 0 }])),
    });
    for (let i = states.length - 2; i >= 0; i -= 1) {
      act(model, (m) => m.undo());
      expect(plain(model.doc)).toEqual(plain(states[i]));
    }
    for (let i = 1; i < states.length; i += 1) {
      act(model, (m) => m.redo());
      expect(plain(model.doc)).toEqual(plain(states[i]));
    }
    expect(model.canRedo).toBe(false);
  });

  /** Ada does something on her copy, and this person hears of it. */
  const meanwhile = (model: PageModel, run: (ada: PageModel) => void) => {
    const ada = other(model);
    run(ada);
    model.acceptRemote(ada.text);
  };
  const at = (model: PageModel, id: string) => model.doc.elements.get(id) as StrokeElement;

  it("leaves an element alone as a whole once somebody else has changed it", () => {
    const changes: ((ada: PageModel, id: string) => Partial<StrokeElement>)[] = [
      (ada) => ({ band: band(ada, 3) }),
      () => ({ x: 700 }),
      () => ({ y: 30 }),
      () => ({ ink: "red" }),
      () => ({ width: 8 }),
      () => ({ kind: "marker" }),
      () => ({ points: [0, 0, 7, 7] }),
      () => ({ pressure: [0, 1, 0] }),
    ];
    for (const change of changes) {
      const model = open();
      const mine = stroke({ band: band(model, 1) });
      model.apply({ kind: "add", elements: [mine] });
      model.apply({ kind: "replace", elements: [{ ...mine, ink: "blue", x: 200 }] });
      meanwhile(model, (ada) =>
        ada.apply({
          kind: "replace",
          elements: [{ ...at(ada, mine.id), ...change(ada, mine.id) }],
        }),
      );
      const hers = model.doc;
      // Neither the change nor the stroke itself: both are her work too by now, and the person is told.
      expect(act(model, (m) => m.undo())).toEqual([]);
      expect(act(model, (m) => m.undo())).toEqual([]);
      expect(model.doc).toBe(hers);
      expect(model.canUndo).toBe(false);
    }
  });

  it("knows a change of somebody else also when the element looks as before again", () => {
    const model = open();
    const mine = stroke({ band: band(model, 1) });
    model.apply({ kind: "add", elements: [mine] });
    meanwhile(model, (ada) => ada.apply({ kind: "replace", elements: [{ ...mine, x: 500 }] }));
    meanwhile(model, (ada) => ada.apply({ kind: "replace", elements: [{ ...mine }] }));
    expect(act(model, (m) => m.undo())).toEqual([]);
    expect(at(model, mine.id).x).toBe(mine.x);
  });

  it("takes back what is still mine beside it, and what I did after somebody else", () => {
    const model = open();
    const [a, b] = [stroke({ band: band(model, 0) }), stroke({ band: band(model, 1) })];
    model.apply({ kind: "add", elements: [a, b] });
    meanwhile(model, (ada) => ada.apply({ kind: "replace", elements: [{ ...a, x: 500 }] }));
    model.apply({ kind: "replace", elements: [{ ...at(model, a.id), ink: "red" }] });
    act(model, (m) => m.undo());
    expect(at(model, a.id)).toMatchObject({ x: 500, ink: "ink" });
    act(model, (m) => m.undo());
    expect([...model.doc.elements.keys()]).toEqual([a.id]);
    act(model, (m) => m.redo());
    expect(model.doc.elements.has(b.id)).toBe(true);
    expect(at(model, a.id).x).toBe(500);
  });

  describe("words", () => {
    const start = "Meet at 10, bring tea";
    /** I write `mine`, others write each of `theirs` after that; what undo makes of it. */
    const written = (from: string, mine: string, theirs: readonly string[]) => {
      const model = open();
      const it = box({ band: band(model, 1), html: from });
      meanwhile(model, (ada) => ada.apply({ kind: "add", elements: [it] }));
      model.apply({ kind: "text", id: it.id, html: mine });
      for (const html of theirs) {
        meanwhile(model, (ada) => ada.apply({ kind: "text", id: it.id, html }));
      }
      const words = () => (model.doc.elements.get(it.id) as TextElement).html;
      return { model, words, id: it.id };
    };

    it.each([
      ["the same letter", "Meet at 11, bring tea", ["Meet at 12, bring tea"]],
      [
        "the same letter and back",
        "Meet at 11, bring tea",
        ["Meet at 12, bring tea", "Meet at 11, bring tea"],
      ],
      [
        "what I put in, away and back",
        "Meet us at 10, bring tea",
        [start, "Meet us at 10, bring tea"],
      ],
      ["the letter beside it", "Meet at 11, bring tea", ["Meet at 21, bring tea"]],
      ["a letter put in beside it", "Meet at 11, bring tea", ["Meet at 115, bring tea"]],
      [
        "a letter inside what I put in",
        "Meet at 10, bring green tea",
        ["Meet at 10, bring grey tea"],
      ],
      ["my letter taken out", "Meet at 11, bring tea", ["Meet at 1, bring tea"]],
      ["the place of what I took out", "Meet at 10", ["Meet at 10 or 11"]],
      ["one of two places I changed", "Greet at 11, bring tea", ["Greet at 12, bring tea"]],
      ["everything", "Meet at 11, bring tea", ["Come at noon"]],
      ["a tag of mine", "<b>Meet</b> at 10, bring tea", ["<b>Meet at</b> 10, bring tea"]],
    ])("undo leaves the words alone when somebody changed %s", (_, mine, theirs) => {
      const { model, words } = written(start, mine, theirs);
      expect(act(model, (m) => m.undo())).toEqual([]);
      expect(words()).toBe(theirs[theirs.length - 1]);
      expect(model.canRedo).toBe(false);
    });

    it.each([
      [
        "behind it",
        "Meet at 11, bring tea",
        "Meet at 11, bring tea and milk",
        "Meet at 10, bring tea and milk",
      ],
      [
        "before it",
        "Meet at 11, bring tea",
        "We meet at 11, bring tea",
        "We meet at 10, bring tea",
      ],
      [
        "between two places of mine",
        "Greet at 11, bring tea",
        "Greet us at 11, bring tea",
        "Meet us at 10, bring tea",
      ],
      [
        "right behind what I put in",
        "Meet at 10, bring tea!",
        "Meet at 10, bring tea! Yes",
        "Meet at 10, bring tea Yes",
      ],
      [
        "on both sides of what I put in",
        "Meet us at 10, bring tea",
        "Meet all us two at 10, bring tea",
        "Meet all two at 10, bring tea",
      ],
      [
        "inside a tag of mine",
        "<b>Meet at 10</b>, bring tea",
        "<b>Meet us at 10</b>, bring tea",
        "Meet us at 10, bring tea",
      ],
    ])("undo takes back my words when somebody wrote %s, and redo brings them again", (_, mine, theirs, wanted) => {
      const { model, words } = written(start, mine, [theirs]);
      act(model, (m) => m.undo());
      expect(words()).toBe(wanted);
      act(model, (m) => m.redo());
      expect(words()).toBe(theirs);
    });

    it("redo follows the same rule", () => {
      const { model, words, id } = written(start, "Meet at 11, bring tea", []);
      act(model, (m) => m.undo());
      meanwhile(model, (ada) => ada.apply({ kind: "text", id, html: "Meet at 12, bring tea" }));
      expect(act(model, (m) => m.redo())).toEqual([]);
      expect(words()).toBe("Meet at 12, bring tea");
    });

    it("look and words of one act go back together or not at all", () => {
      const model = open();
      const it = box({ band: band(model, 1), html: start });
      meanwhile(model, (ada) => ada.apply({ kind: "add", elements: [it] }));
      model.apply({ kind: "replace", elements: [{ ...it, size: "large", html: "Meet at 11" }] });
      meanwhile(model, (ada) => ada.apply({ kind: "text", id: it.id, html: "Meet at 12" }));
      expect(act(model, (m) => m.undo())).toEqual([]);
      expect(model.doc.elements.get(it.id)).toMatchObject({ size: "large", html: "Meet at 12" });
    });
  });

  it("still takes back my stroke when somebody closed the row under it", () => {
    const model = open(4);
    const ada = other(model);
    const mine = stroke({ band: band(model, 2) });
    model.apply({ kind: "add", elements: [mine] });
    ada.apply({ kind: "close", bands: [band(ada, 2)] });
    // As the merge leaves it: the row is gone, the line of the stroke is not.
    const line = model.text.split("\n").find((it) => it.includes(mine.id));
    model.acceptRemote(
      ada.text.replace(`<section id="${band(ada, 2)}">`, (it) => `${line}\n${it}`),
    );
    expect(model.doc.elements.get(mine.id)?.band).toBe(band(ada, 1));
    act(model, (m) => m.undo());
    expect(model.doc.elements.size).toBe(0);
  });

  it("moves a box back and leaves the words somebody typed; takes words back and leaves the box where it is", () => {
    const model = open();
    const mine = box({ band: band(model, 1), html: "one" });
    model.apply({ kind: "add", elements: [mine] });
    model.apply({ kind: "replace", elements: [{ ...mine, x: 300, band: band(model, 2) }] });
    meanwhile(model, (ada) => ada.apply({ kind: "text", id: mine.id, html: "one two" }));
    act(model, (m) => m.undo());
    expect(model.doc.elements.get(mine.id)).toMatchObject({
      x: 80,
      band: band(model, 1),
      html: "one two",
    });
    // The box holds her words now.
    expect(act(model, (m) => m.undo())).toEqual([]);
    model.apply({ kind: "text", id: mine.id, html: "one big two" });
    meanwhile(model, (ada) => {
      const now = ada.doc.elements.get(mine.id) as TextElement;
      ada.apply({ kind: "replace", elements: [{ ...now, band: band(ada, 3) }] });
    });
    act(model, (m) => m.undo());
    expect(model.doc.elements.get(mine.id)).toMatchObject({
      band: band(model, 3),
      html: "one two",
    });
  });

  it("does not bring back what somebody else removed, and keeps what they typed", () => {
    const model = open();
    const [mine, words] = [
      stroke({ band: band(model, 1) }),
      box({ band: band(model, 1), html: "one two" }),
    ];
    model.apply({ kind: "add", elements: [mine, words] });
    model.apply({ kind: "text", id: words.id, html: "one big two" });
    model.apply({ kind: "replace", elements: [{ ...mine, x: 300 }] });
    const ada = other(model);
    ada.apply([
      { kind: "remove", ids: [mine.id] },
      { kind: "text", id: words.id, html: "one big two three" },
    ]);
    model.acceptRemote(ada.text);
    expect(act(model, (m) => m.undo())).toEqual([]);
    act(model, (m) => m.undo());
    expect(model.doc.elements.get(words.id)).toMatchObject({ html: "one two three" });
    expect(model.doc.elements.has(mine.id)).toBe(false);
  });

  it("takes back room only where the rows are still empty", () => {
    const model = open(2);
    model.apply({ kind: "room", before: band(model, 1), count: 3 });
    const ada = other(model);
    const hers = stroke({ band: band(ada, 2) });
    ada.apply({ kind: "add", elements: [hers] });
    model.acceptRemote(ada.text);
    act(model, (m) => m.undo());
    expect(model.doc.bands).toHaveLength(3);
    expect(model.doc.elements.get(hers.id)?.band).toBe(band(model, 1));
  });

  it("brings an element back next to where its closed band was", () => {
    const model = open(4);
    const mine = stroke({ band: band(model, 2) });
    model.apply({ kind: "add", elements: [mine] });
    model.apply({ kind: "remove", ids: [mine.id] });
    const ada = other(model);
    ada.apply({ kind: "close", bands: [band(ada, 1), band(ada, 2)] });
    model.acceptRemote(ada.text);
    act(model, (m) => m.undo());
    expect(model.doc.elements.get(mine.id)?.band).toBe(band(model, 1));
  });
});

describe("undo and what belongs to the whole page", () => {
  const hers = (model: PageModel, op: Parameters<PageModel["apply"]>[0]) => {
    const ada = other(model);
    ada.apply(op);
    model.acceptRemote(ada.text);
  };
  const far = (model: PageModel, x = 1800) => stroke({ band: band(model, 1), x });
  const wide = { kind: "meta", meta: { width: 2400 } } as const;

  it("keeps the wide page while something of others stands on it, and gives it back when nothing does", () => {
    const model = open();
    const mine = far(model, 1700);
    model.apply([wide, { kind: "add", elements: [mine] }]);
    const ink = far(model);
    hers(model, { kind: "add", elements: [ink] });
    act(model, (m) => m.undo());
    expect(model.doc.meta.width).toBe(2400);
    expect([...parsePage(model.text).elements.values()]).toMatchObject([{ id: ink.id, x: 1800 }]);
    act(model, (m) => m.redo());
    expect(model.doc.elements.get(mine.id)?.x).toBe(1700);

    const alone = open();
    alone.apply([wide, { kind: "add", elements: [far(alone)] }]);
    act(alone, (m) => m.undo());
    expect(alone.doc.meta.width).toBe(1200);
    act(alone, (m) => m.redo());
    expect([...alone.doc.elements.values()]).toMatchObject([{ x: 1800 }]);
  });

  it.each([
    [
      "a stroke that reaches over the edge",
      (m: PageModel) => stroke({ band: band(m, 0), x: 1100, points: [0, 0, 1500, 0] }),
    ],
    ["a picture", (m: PageModel) => picture({ band: band(m, 0), x: 1100, w: 200 })],
    ["a box", (m: PageModel) => box({ band: band(m, 0), x: 1000 })],
  ])("counts %s as in need of the width", (_, make) => {
    const model = open();
    model.apply(wide);
    hers(model, { kind: "add", elements: [make(model)] });
    expect(act(model, (m) => m.undo())).toEqual([]);
    expect(model.doc.meta.width).toBe(2400);
  });

  it("does not count what stood over the edge before the page was made wide", () => {
    const model = open();
    hers(model, { kind: "add", elements: [box({ band: band(model, 0), x: 1000 })] });
    model.apply(wide);
    act(model, (m) => m.undo());
    expect(model.doc.meta.width).toBe(1200);
  });

  it("does not narrow the page again over what was written since", () => {
    const model = createPageModel(newPageText({ title: "Page", bands: 3, width: 2400 }));
    hers(model, { kind: "add", elements: [far(model)] });
    model.apply({ kind: "meta", meta: { width: 1200 } });
    act(model, (m) => m.undo());
    // Undo of the narrowing touches no line of hers.
    expect(model.text).not.toContain("data-r");
    hers(model, { kind: "add", elements: [far(model, 2000)] });
    expect(act(model, (m) => m.redo())).toEqual([]);
    expect(model.doc.meta.width).toBe(2400);
  });

  it("makes the page wide again for ink that comes back, and keeps the paper somebody chose", () => {
    const model = createPageModel(newPageText({ title: "Page", bands: 3, template: "board" }));
    const marks = [far(model, 1701), far(model, 1961)];
    model.apply({ kind: "add", elements: marks });
    model.apply({ kind: "remove", ids: marks.map((it) => it.id) });
    hers(model, { kind: "meta", meta: { template: "ruled", width: 1200 } });
    act(model, (m) => m.undo());
    expect(model.doc.meta).toMatchObject({ template: "ruled", width: 2400 });
    expect([...parsePage(model.text).elements.values()].map((it) => it.x)).toEqual([1701, 1961]);
    act(model, (m) => m.redo());
    expect(model.doc.meta.width).toBe(1200);
    expect(model.doc.elements.size).toBe(0);
  });

  it("does the same for ink that is moved back, and leaves the page narrow for ink that fits", () => {
    for (const [x, width] of [
      [1700, 2400],
      [300, 1200],
    ]) {
      const model = createPageModel(newPageText({ title: "Page", bands: 3, width: 2400 }));
      const mark = far(model, x);
      model.apply({ kind: "add", elements: [mark] });
      model.apply({ kind: "replace", elements: [{ ...mark, x: 100 }] });
      hers(model, { kind: "meta", meta: { width: 1200 } });
      act(model, (m) => m.undo());
      expect(model.doc.meta.width).toBe(width);
      expect(model.doc.elements.get(mark.id)?.x).toBe(x);
    }
  });

  it("knows nothing of the title: a rename is no act to take back, and loses none", () => {
    const model = open();
    const mine = far(model, 100);
    model.apply({ kind: "add", elements: [mine] });
    model.undo();
    expect(act(model, (m) => m.apply({ kind: "meta", meta: { title: "Afternoon" } }))).toHaveLength(
      1,
    );
    expect([model.canUndo, model.canRedo]).toEqual([false, true]);
    act(model, (m) => m.redo());
    act(model, (m) => m.undo());
    expect(model.doc.meta.title).toBe("Afternoon");
  });

  it("leaves template and width once somebody else has set them", () => {
    const model = open();
    model.apply({ kind: "meta", meta: { title: "Mine", template: "ruled", width: 2400 } });
    hers(model, { kind: "meta", meta: { title: "Hers" } });
    hers(model, { kind: "meta", meta: { template: "grid" } });
    // Even back at my value: it is hers by now.
    hers(model, { kind: "meta", meta: { template: "ruled" } });
    act(model, (m) => m.undo());
    expect(model.doc.meta).toEqual({ title: "Hers", template: "ruled", width: 1200 });
  });
});

describe("acts in the middle of an act", () => {
  it("keeps an act apart from what was heard while it was told", () => {
    const model = open();
    const [mine, hers] = [stroke({ band: band(model, 0) }), stroke({ band: band(model, 1) })];
    let once = true;
    model.subscribe(({ origin }) => {
      if (origin !== "local" || !once) return;
      once = false;
      const ada = other(model);
      ada.apply({ kind: "add", elements: [hers] });
      model.acceptRemote(ada.text);
    });
    model.apply({ kind: "add", elements: [mine] });
    expect(model.doc.elements.size).toBe(2);
    model.undo();
    expect([...model.doc.elements.keys()]).toEqual([hers.id]);
    model.redo();
    expect(model.doc.elements.size).toBe(2);
  });

  it("does a nested act at once and tells everybody in the same order", () => {
    const model = open();
    const [first, second] = [stroke({ band: band(model, 0) }), stroke({ band: band(model, 1) })];
    let answer: readonly TextSplice[] = [];
    const told: number[][] = [[], []];
    model.subscribe(({ doc }) => {
      told[0].push(doc.elements.size);
      if (doc.elements.size !== 1 || answer.length > 0) return;
      const { text } = model;
      answer = model.apply({ kind: "add", elements: [second] });
      expect(spliced(text, answer)).toBe(model.text);
    });
    model.subscribe(({ doc }) => told[1].push(doc.elements.size));
    model.apply({ kind: "add", elements: [first] });
    expect(answer).toHaveLength(1);
    expect(told).toEqual([
      [1, 2],
      [1, 2],
    ]);
    model.undo();
    expect([...model.doc.elements.keys()]).toEqual([first.id]);
    model.undo();
    expect(model.doc.elements.size).toBe(0);
  });

  it("lets everybody hear a change although one of them fails, and keeps the act", () => {
    const model = open();
    const heard = vi.fn();
    const stop = model.subscribe(() => {
      throw new Error("no luck");
    });
    model.subscribe(heard);
    expect(() =>
      model.apply({ kind: "add", elements: [stroke({ band: band(model, 0) })] }),
    ).toThrow("no luck");
    expect(heard).toHaveBeenCalledTimes(1);
    stop();
    act(model, (m) => m.undo());
    expect(heard).toHaveBeenCalledTimes(2);
    expect(model.doc.elements.size).toBe(0);
  });
});

describe("listening", () => {
  it("tells what changed and shares what did not", () => {
    const model = open();
    const [a, b] = [stroke({ band: band(model, 0) }), stroke({ band: band(model, 1) })];
    model.apply({ kind: "add", elements: [a, b] });
    const kept = model.doc.elements.get(b.id);
    const listener = vi.fn();
    const stop = model.subscribe(listener);
    const ada = other(model);
    ada.apply({ kind: "replace", elements: [{ ...a, x: 9 }] });
    model.acceptRemote(ada.text);
    expect(listener).toHaveBeenCalledExactlyOnceWith({
      doc: model.doc,
      touched: new Set([a.id]),
      bandsChanged: false,
      origin: "remote",
    });
    expect(model.doc.elements.get(b.id)).toBe(kept);
    model.acceptRemote(model.text);
    stop();
    model.apply({ kind: "remove", ids: [a.id] });
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("takes any text without failing", () => {
    const model = open();
    for (const text of ["", "\n", "<section", "plain", newPageText({ title: "y" }), '<svg id="']) {
      model.acceptRemote(text);
      expect(model.text).toBe(text);
      expect(model.doc).toEqual(parsePage(text));
      const mine = stroke({ band: band(model, 0) });
      act(model, (m) => m.apply({ kind: "add", elements: [mine] }));
      expect(model.doc.elements.has(mine.id)).toBe(true);
    }
  });
});

describe("speed", () => {
  /** A written page, and what it takes to add a stroke to it and to hear of that stroke. */
  const written = (strokes: number) => {
    const random = randomFrom(1);
    const model = open(strokes / 25);
    const anywhere = () => band(model, Math.floor((random() * strokes) / 25));
    const elements = Array.from({ length: strokes }, () => {
      const raw = letter(random, 16);
      const thin = smoothAndThin(raw.points, raw.pressure);
      return stroke({ band: anywhere(), x: random() * 1100, ...thin });
    });
    model.apply({ kind: "add", elements });
    const texts = [model.text];
    const ada = other(model);
    const add = () => {
      model.apply({ kind: "add", elements: [stroke({ band: anywhere() })] });
      texts.push(model.text);
    };
    add();
    let heard = 0;
    const hear = () => {
      // To and fro between two versions: one line comes or goes each time.
      heard += 1;
      ada.acceptRemote(texts[heard % 2]);
    };
    return { add, hear };
  };

  it("keeps up with the pen on a page of 5,000 strokes, and grows no faster than the page", () => {
    const [small, large] = [written(1250), written(5000)];
    // A walk over the page and a little for each stroke, in blocks and steps: about 30 and 17 when this was written.
    expect(workOf(large.add) / 5000).toBeLessThan(45);
    expect(workOf(large.hear) / 5000).toBeLessThan(26);
    expect(growth(small.add, large.add)).toBeLessThan(MOST_GROWTH);
    expect(growth(small.hear, large.hear)).toBeLessThan(MOST_GROWTH);
  });
});
