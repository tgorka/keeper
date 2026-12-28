/**
 * Moving a window's own typed letters out of a removed box without taking anyone else's letters
 * or doubling them when a window dies and replays its journal.
 */
import { describe, expect, it } from "vitest";
import { actBetween, type PageAct, replay } from "./acts";
import { parsePage } from "./format";
import { createPageModel } from "./page-model";
import { plainWords } from "./sanitize";
import { band, page, pid, words } from "./session/page-fixture";
import type { PageModel, TextElement } from "./types";

const BOX_ID = pid("t");
const initial = (html = "Buy milk") => page([band("b1", words("t", html)), band("b2"), band("b3")]);

const textBoxes = (model: PageModel): TextElement[] =>
  [...model.doc.elements.values()].filter(
    (element): element is TextElement => element.type === "text",
  );

const boxWords = (model: PageModel): string[] =>
  textBoxes(model).map((box) => plainWords(box.html));

/** Simulates another person removing `BOX_ID` without having seen `loose`, leaving `loose` in its place. */
const removeLeaving = (text: string, loose: string): string =>
  text.replace(new RegExp(`<div id="${BOX_ID}(?:\\.[^"]*)?"[^>]*>[^\\n]*</div>\\n`, "g"), loose);

describe("only a window's own letters are taken from a removed box", () => {
  it("does not take another person's letter after undoing a deletion of it", () => {
    const model = createPageModel(initial("Buy milk Ada"));
    // This window deletes Ada's letter, then undoes that deletion.
    model.apply({ kind: "text", id: BOX_ID, html: "Buy milk " });
    model.undo();
    expect(boxWords(model)).toEqual(["Buy milk Ada"]);

    // Another person removes the box concurrently with the undo, leaving "Ada" loose.
    model.acceptRemote(removeLeaving(model.text, "Ada"));
    const splices = model.takeIn?.() ?? [];

    expect(splices).toEqual([]);
    expect(textBoxes(model)).toEqual([]);
  });

  it("does not take another person's letters after undoing a box removal", () => {
    const model = createPageModel(initial("Buy milk Ada"));
    model.apply({ kind: "remove", ids: [BOX_ID] });
    model.undo();
    expect(boxWords(model)).toEqual(["Buy milk Ada"]);

    model.acceptRemote(removeLeaving(model.text, "Buy milk Ada"));
    const splices = model.takeIn?.() ?? [];

    expect(splices).toEqual([]);
    expect(textBoxes(model)).toEqual([]);
  });

  it("still takes this window's own typed letters after undoing a deletion of an earlier letter", () => {
    const model = createPageModel(initial("one two three"));
    model.apply({ kind: "text", id: BOX_ID, html: "oXe two three" });
    model.apply({ kind: "text", id: BOX_ID, html: "oXe two threYZ" });
    // Delete an original letter "t", then undo that deletion.
    model.apply({ kind: "text", id: BOX_ID, html: "oXe two hreYZ" });
    model.undo();
    expect(boxWords(model)).toEqual(["oXe two threYZ"]);

    // Another person removed the box without seeing X or YZ, leaving them loose together.
    model.acceptRemote(removeLeaving(model.text, "XYZ"));
    model.takeIn?.();

    expect(boxWords(model)).toEqual(["X YZ"]);
    expect(model.doc.unread.size).toBe(0);
  });

  it("gives two typists in one removed box two boxes with their own words, never the other's", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    const bob = createPageModel(base);

    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk apples" });
    bob.apply({ kind: "text", id: BOX_ID, html: "Buy milk bread" });

    // A third person removed the box without seeing either word, leaving both loose.
    const merged = removeLeaving(base, " apples bread");
    alice.acceptRemote(merged);
    alice.takeIn?.();
    bob.acceptRemote(alice.text);
    bob.takeIn?.();
    alice.acceptRemote(bob.text);

    expect(boxWords(alice).sort()).toEqual(["apples", "bread"]);
    expect(boxWords(bob).sort()).toEqual(["apples", "bread"]);
    expect(alice.doc.unread.size).toBe(0);
    expect(bob.doc.unread.size).toBe(0);
  });
});

describe("replaying a journal after a window dies with moved letters", () => {
  const recordJournal = (model: PageModel): PageAct[] => {
    const acts: PageAct[] = [];
    let prev = model.doc;
    model.subscribe(({ doc, origin, touched, moved, taken }) => {
      if (origin !== "remote") {
        const movedFrom = taken === undefined ? undefined : [...taken.keys()];
        acts.push(actBetween(prev, doc, touched, moved, movedFrom));
      }
      prev = doc;
    });
    return acts;
  };

  it("does not resurrect the removed box beside the new box when replayed", () => {
    const base = initial("Buy milk");
    const model = createPageModel(base);
    const acts = recordJournal(model);

    model.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    const serverAfterRemove = removeLeaving(base, " fresh");
    model.acceptRemote(serverAfterRemove);
    model.takeIn?.();

    // Window died before its acts reached the server; a reopened window replays the journal.
    const replayed = replay(serverAfterRemove, acts, {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    const doc = parsePage(replayed);
    const boxes = [...doc.elements.values()].filter(
      (element): element is TextElement => element.type === "text",
    );

    expect(boxes.map((one) => plainWords(one.html))).toEqual(["fresh"]);
    expect(doc.elements.has(BOX_ID)).toBe(false);
    expect(doc.unread.size).toBe(0);
  });

  it("does not type the moved letters a second time if the removed box was undone on the server", () => {
    const base = initial("Buy milk");
    const model = createPageModel(base);
    const acts = recordJournal(model);

    model.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    model.acceptRemote(removeLeaving(base, " fresh"));
    model.takeIn?.();

    // On the server, the remover undid the removal: BOX_ID is back as "Buy milk" while " fresh" is loose.
    const serverAfterUndo = base.replace("</section>", " fresh</section>");
    const replayed = replay(serverAfterUndo, acts, { mayBeThere: () => false, writer: () => "w1" });
    const doc = parsePage(replayed);
    const boxes = [...doc.elements.values()].filter(
      (element): element is TextElement => element.type === "text",
    );

    expect(boxes.map((one) => plainWords(one.html)).sort()).toEqual(["Buy milk", "fresh"]);
    expect(doc.unread.size).toBe(0);
  });

  it("still replays later typing on the box if it came back after the move", () => {
    const base = initial("Buy milk");
    const model = createPageModel(base);
    const acts = recordJournal(model);

    model.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    model.acceptRemote(removeLeaving(base, " fresh"));
    model.takeIn?.();
    // The box comes back on the server and this window types new words into it before dying.
    model.acceptRemote(base);
    model.apply({ kind: "text", id: BOX_ID, html: "Buy milk today" });

    const serverNow = base.replace("</section>", " fresh</section>");
    const replayed = replay(serverNow, acts, { mayBeThere: () => false, writer: () => "w1" });
    const doc = parsePage(replayed);
    const boxes = [...doc.elements.values()].filter(
      (element): element is TextElement => element.type === "text",
    );

    expect(boxes.map((one) => plainWords(one.html)).sort()).toEqual(["Buy milk today", "fresh"]);
    expect(doc.unread.size).toBe(0);
  });

  it("stays readable to an older keeper that ignores moved and movedFrom, losing no words", () => {
    const base = initial("Buy milk");
    const model = createPageModel(base);
    const acts = recordJournal(model);

    model.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    const serverAfterRemove = removeLeaving(base, " fresh");
    model.acceptRemote(serverAfterRemove);
    model.takeIn?.();

    expect(acts.some((act) => act.moved !== undefined && act.movedFrom?.includes(BOX_ID))).toBe(
      true,
    );
    // An older keeper ignores `moved` and `movedFrom` on replay: nothing fails and "fresh" is kept.
    const asOlder = acts.map(({ moved: _m, movedFrom: _f, ...older }) => older);
    const replayed = replay(serverAfterRemove, asOlder, {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    const doc = parsePage(replayed);
    const allWords = [...doc.elements.values()]
      .filter((element): element is TextElement => element.type === "text")
      .map((box) => plainWords(box.html))
      .join(" ");

    expect(allWords).toContain("fresh");
  });
});
