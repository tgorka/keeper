/** Words that landed in what a box left behind, and no such box any more: they show as one (docs/keeperbook.md). */
import { describe, expect, it } from "vitest";
import { actBetween, replay } from "./acts";
import { hasTraces, parsePage, unreadLines } from "./format";
import { createPageModel } from "./page-model";
import { band, page, pid, stroke, words } from "./session/page-fixture";
import type { PageModel, TextElement } from "./types";

const id = pid("t");
/** As a removal will leave it: the look and the place of the box, and none of its words. */
const husk = (html: string, more = "", line = id) =>
  `<div id="${line}" class="u${more}" style="left:80px;top:10px;width:420px">${html}</div>`;
/** As a box leaves it that moved to another band. */
const bare = (html: string) => `<div id="${id}" class="u">${html}</div>`;
const boxOf = (text: string) => parsePage(text).elements.get(id) as TextElement | undefined;
const box = (model: PageModel) => model.doc.elements.get(id) as TextElement | undefined;
const lines = (text: string) => text.split("\n").filter((line) => line.includes(`id="${id}`));

describe("a husk with letters and no box", () => {
  it("shows as a box, with the place and the look the line still has", () => {
    const text = page([
      band("b1", stroke("s1")),
      band("b2", husk("<b>fresh</b> bread", " small blue")),
    ]);
    expect(boxOf(text)).toEqual({
      type: "text",
      id,
      rev: 1,
      band: pid("b2"),
      x: 80,
      y: 10,
      w: 420,
      ink: "blue",
      size: "small",
      html: "<b>fresh</b> bread",
    });
    expect([unreadLines(text), parsePage(text).unread.size]).toEqual([0, 0]);
  });

  it("stands at the margin of its band where the line says no place, as that of a box that moved does", () => {
    const text = page([band("b1"), band("b2", bare("fresh"))]);
    expect(boxOf(text)).toMatchObject({ band: pid("b2"), x: 60, y: 0, w: 480, html: "fresh" });
  });

  it("is nothing while no letter is in it, and no second box beside its own", () => {
    for (const html of ["", " ", "<b></b>", "<br>&nbsp;"]) {
      expect(boxOf(page([band("b1", husk(html))])), html).toBeUndefined();
    }
    const text = page([band("b1", husk("fresh")), band("b2", words("t", "Buy milk "))]);
    expect(boxOf(text)).toMatchObject({ band: pid("b2"), html: "Buy milk fresh" });
    expect(parsePage(text).elements.size).toBe(1);
  });

  it("is no piece of a torn box where a removal left it empty; whatever else has the id is", () => {
    const traces = (line: string) => hasTraces(page([band("b1", line)]), id);
    const removed = husk("").replace('"u"', '"u" data-r="2"');
    expect([traces(removed), traces(stroke("s1"))]).toEqual([false, false]);
    expect([traces(`${removed}${stroke("s1")}`), traces(`${removed}\n${removed}`)]).toEqual([
      false,
      false,
    ]);
    const also = (attributes: string) => traces(removed.replace("></div>", `${attributes}></div>`));
    // Two removed it at once, or the other gave it a look or made a hidden copy of the line.
    const look = 'data-r="2" style="left:9px;top:9px;width:9px"';
    expect([` class="u" ${look}`, ` class="t" ${look}`, ' class="v"'].map(also)).toEqual([
      false,
      false,
      false,
    ]);
    // The other moved it.
    expect(also(' class="u"')).toBe(true);
    // A box that moved left it, and is not found where it went.
    expect([traces(bare("")), traces(`${removed}\n${bare("")}`)]).toEqual([true, true]);
    for (const line of [
      husk("fresh"),
      words("t", ""),
      `<div id="${id}" cla`,
      `${removed} id="${id}"`,
    ]) {
      expect(traces(line), line).toBe(true);
    }
  });

  it("holds the letters of all lines of its id, each once, where the first of them lies", () => {
    const text = page([band("b1", husk("one ")), band("b2", husk("two", "", `${id}.ab12`))]);
    expect(boxOf(text)).toMatchObject({ band: pid("b1"), html: "one two" });
    expect(parsePage(text).elements.size).toBe(1);
  });

  it("lies in the first band when its own is gone from above it", () => {
    const text = page([band("b1")]).replace("<section", `${husk("fresh")}\n<section`);
    expect(boxOf(text)?.band).toBe(pid("b1"));
  });

  it("stays the same object while something else changes", () => {
    const model = createPageModel(page([band("b1", husk("fresh")), band("b2", stroke("s1"))]));
    const before = box(model);
    model.apply({ kind: "remove", ids: [pid("s1")] });
    expect(box(model)).toBe(before);
  });
});

describe("whoever changes it", () => {
  const start = page([band("b1", husk("fresh", " blue"), stroke("s1")), band("b2")]);

  it("makes a box of it again in its own line, by writing in it", () => {
    const model = createPageModel(start);
    model.apply({ kind: "text", id, html: "fresh bread" });
    expect(lines(model.text)).toEqual([
      `<div id="${id}" class="t blue" style="left:80px;top:10px;width:420px">fresh bread</div>`,
    ]);
    // Emptied it is still there, and the next letter finds it.
    model.apply({ kind: "text", id, html: "" });
    expect(box(model)?.html).toBe("");
    model.undo();
    model.undo();
    expect(box(model)).toMatchObject({ html: "fresh", x: 80, ink: "blue" });
  });

  it("does so by giving it another look or place, and takes that back", () => {
    const model = createPageModel(start);
    const was = box(model) as TextElement;
    model.apply({ kind: "replace", elements: [{ ...was, x: 200, ink: "red" }] });
    expect(lines(model.text)).toEqual([
      `<div id="${id}" class="t red" data-r="2" style="left:200px;top:10px;width:420px">fresh</div>`,
    ]);
    model.undo();
    expect(box(model)).toMatchObject({ x: 80, ink: "blue", html: "fresh" });
  });

  it("moves it to another band, and what comes after still lands with it", () => {
    const model = createPageModel(start);
    const was = box(model) as TextElement;
    model.apply({ kind: "replace", elements: [{ ...was, band: pid("b2"), html: "fresh bread" }] });
    expect(box(model)).toMatchObject({ band: pid("b2"), html: "fresh bread" });
    const [old, now] = lines(model.text);
    expect(old).toBe(bare(""));
    expect(now).toContain('class="t blue"');
    expect(boxOf(model.text.replace(bare(""), bare(" too")))?.html).toBe("fresh bread too");
  });

  it("removes it, and can take that back", () => {
    const model = createPageModel(start);
    model.apply({ kind: "remove", ids: [id] });
    expect([box(model), lines(model.text)]).toEqual([undefined, []]);
    model.undo();
    expect(box(model)).toMatchObject({ html: "fresh", x: 80, ink: "blue", band: pid("b1") });
  });

  it("does so on a line that somebody else wrote as well", () => {
    const foreign = `<div style='top:10px; left:80px; width:420px' class='u' id='${id}'>fresh</div>`;
    const model = createPageModel(page([band("b1", foreign)]));
    model.apply({ kind: "text", id, html: "fresh bread" });
    expect(box(model)).toMatchObject({ html: "fresh bread", x: 80 });
  });
});

it("counts for a line that says both, whichever came first: whoever took the box away took its look with it", () => {
  const [gone, look] = [
    ' class="u small" style="left:80px;top:10px;width:420px"',
    ' class="t red" style="left:9px"',
  ];
  const read = (both: string) => boxOf(page([band("b1", `<div id="${id}"${both}>fresh</div>`)]));
  expect(read(gone + look)).toMatchObject({ x: 80, size: "small", ink: "ink", html: "fresh" });
  expect(read(look + gone)).toEqual(read(gone + look));
});

it("reads the same look that two people gave it as one, and the next change leaves one of them", () => {
  const look = ' class="t blue" style="left:80px;top:10px;width:420px"';
  const line = (attributes: string) => `<div id="${id}"${attributes}>fresh</div>`;
  const model = createPageModel(page([band("b1", line(look + look))]));
  expect(model.doc).toEqual(parsePage(page([band("b1", line(look))])));
  model.apply({ kind: "replace", elements: [{ ...(box(model) as TextElement), ink: "red" }] });
  expect(lines(model.text)).toEqual([
    `<div id="${id}" class="t red" data-r="2" style="left:80px;top:10px;width:420px">fresh</div>`,
  ]);
});

it("has every letter once when somebody's kept work is done again on it", () => {
  const was = page([band("b1", words("t", "Buy milk today"))]);
  const model = createPageModel(was);
  const before = model.doc;
  model.apply({ kind: "text", id, html: "Buy fresh milk today" });
  const act = actBetween(before, model.doc, [id]);
  // The letters arrived, and the box was removed at that moment.
  const there = page([band("b1", husk("fresh "))]);
  const again = replay(there, [act], { isThere: () => true });
  expect(boxOf(again)?.html).toBe("fresh ");
  expect(replay(again, [act], { isThere: () => true })).toBe(again);
});
