import { describe, expect, it, vi } from "vitest";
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
    expect(model.doc.meta.title).toBe("Page");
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

  it("leaves what somebody else changed since, and takes back the rest", () => {
    const model = open();
    const mine = stroke({ band: band(model, 1) });
    model.apply({ kind: "add", elements: [mine] });
    model.apply({ kind: "replace", elements: [{ ...mine, ink: "blue", x: 200 }] });
    const ada = other(model);
    ada.apply({
      kind: "replace",
      elements: [{ ...(ada.doc.elements.get(mine.id) as StrokeElement), x: 700 }],
    });
    model.acceptRemote(ada.text);
    act(model, (m) => m.undo());
    expect(model.doc.elements.get(mine.id)).toMatchObject({ ink: "ink", x: 700 });
    // The stroke is her work too by now: it stays, and the person can be told.
    expect(act(model, (m) => m.undo())).toEqual([]);
    expect(model.doc.elements.has(mine.id)).toBe(true);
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
  /** What a quarter of the runs stay below: other work on the machine only ever adds time. */
  const quarter = (times: number[]) => times.sort((a, b) => a - b)[times.length >> 2];

  it("keeps up with the pen on a page of 5,000 strokes", () => {
    const random = randomFrom(1);
    const model = open(200);
    const written = Array.from({ length: 5000 }, () => {
      const raw = letter(random, 16);
      const thin = smoothAndThin(raw.points, raw.pressure);
      return stroke({ band: band(model, Math.floor(random() * 200)), x: random() * 1100, ...thin });
    });
    model.apply({ kind: "add", elements: written });
    const next = () =>
      stroke({ band: band(model, Math.floor(random() * 200)), points: written[0].points });
    for (let i = 0; i < 60; i += 1) model.apply({ kind: "add", elements: [next()] });
    const applied: number[] = [];
    const accepted: number[] = [];
    const ada = other(model);
    for (let i = 0; i < 100; i += 1) {
      let start = performance.now();
      model.apply({ kind: "add", elements: [next()] });
      applied.push(performance.now() - start);
      const { text } = model;
      start = performance.now();
      ada.acceptRemote(text);
      accepted.push(performance.now() - start);
    }
    const opened = performance.now();
    parsePage(model.text);
    const parse = performance.now() - opened;
    const [apply, accept] = [quarter(applied), quarter(accepted)];
    console.info(
      `5,000 strokes, ${model.text.length} bytes: apply ${apply.toFixed(2)} ms, acceptRemote ${accept.toFixed(2)} ms, open ${parse.toFixed(0)} ms`,
    );
    expect(apply).toBeLessThan(4);
    expect(accept).toBeLessThan(4);
  });
});
