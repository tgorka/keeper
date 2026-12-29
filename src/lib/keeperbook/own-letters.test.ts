/**
 * Moving a window's own typed letters out of a removed box without taking anyone else's letters
 * or doubling them when a window dies and replays its journal.
 */
import { describe, expect, it } from "vitest";
import { actBetween, type PageAct, replay } from "./acts";
import { parsePage } from "./format";
import { ownAmong, typedOn } from "./own-letters";
import { createPageModel } from "./page-model";
import { plainWords } from "./sanitize";
import type { KeptJournal } from "./session/journal-store";
import { band, page, pid, stroke, strokeElement, words } from "./session/page-fixture";
import { recovered } from "./session/recover";
import type { PageModel, TextElement } from "./types";

const BOX_ID = pid("t");
const initial = (html = "Buy milk") => page([band("b1", words("t", html)), band("b2"), band("b3")]);

const textBoxes = (model: PageModel): TextElement[] =>
  [...model.doc.elements.values()].filter(
    (element): element is TextElement => element.type === "text",
  );

const boxWords = (model: PageModel): string[] =>
  textBoxes(model).map((box) => plainWords(box.html));

/** Simulates another person removing `id` without having seen `loose`, leaving `loose` in its place. */
const removeLeaving = (text: string, loose: string, id = BOX_ID): string =>
  text.replace(new RegExp(`<div id="${id}(?:\\.[^"]*)?"[^>]*>[^\\n]*</div>\\n`, "g"), loose);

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

  it("does not steal a single letter or short suffix out of another person's loose word", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    // Alice types " fresh" keystroke by keystroke; Carol later sees all of it.
    let typed = "Buy milk";
    for (const ch of " fresh") {
      typed += ch;
      alice.apply({ kind: "text", id: BOX_ID, html: typed });
    }

    const bob = createPageModel(alice.text);
    bob.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh hello" });

    // Carol had seen "Buy milk fresh" and removed the box while Bob typed " hello", leaving only " hello" loose.
    const merged = removeLeaving(alice.text, " hello");
    alice.acceptRemote(merged);
    expect(alice.takeIn?.() ?? []).toEqual([]);
    expect(textBoxes(alice)).toEqual([]);

    bob.acceptRemote(merged);
    bob.takeIn?.();
    expect(boxWords(bob)).toEqual(["hello"]);
    expect(bob.doc.unread.size).toBe(0);
  });

  it("does not steal a mid-word suffix out of another person's loose words, yet still rescues a lone partial send", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    let typed = "Buy milk";
    for (const ch of " this") {
      typed += ch;
      alice.apply({ kind: "text", id: BOX_ID, html: typed });
    }

    // Carol saw "Buy milk this" and removed the box while Bob typed " is great".
    alice.acceptRemote(removeLeaving(alice.text, " is great"));
    expect(alice.takeIn?.() ?? []).toEqual([]);
    expect(textBoxes(alice)).toEqual([]);

    // Partial-send recovery: if Carol saw only "Buy milk fre", Alice's lone "sh" is still rescued.
    const solo = createPageModel(base);
    let wordsNow = "Buy milk";
    for (const ch of " fresh") {
      wordsNow += ch;
      solo.apply({ kind: "text", id: BOX_ID, html: wordsNow });
    }
    solo.acceptRemote(removeLeaving(solo.text, "sh"));
    solo.takeIn?.();
    expect(boxWords(solo)).toEqual(["sh"]);
    expect(solo.doc.unread.size).toBe(0);
  });

  it("does not steal loose words from another band in a multi-box removal or during an in-place edit", () => {
    const t1 = pid("t1");
    const t2 = pid("t2");
    const base = page([
      band("b1", words("t1", "Buy milk")),
      band("b2"),
      band("b3"),
      band("b4"),
      band("b5", words("t2", "Note")),
    ]);
    const alice = createPageModel(base);
    let typed = "Buy milk";
    for (const ch of " fresh") {
      typed += ch;
      alice.apply({ kind: "text", id: t1, html: typed });
    }

    // Batch removal: Carol saw Alice's " fresh" on b1 and removed both t1 (b1) and t2 (b5), leaving Bob's " hello" on b5.
    const batchRemoved = removeLeaving(removeLeaving(alice.text, "", t1), " hello", t2);
    alice.acceptRemote(batchRemoved);
    expect(alice.takeIn?.() ?? []).toEqual([]);
    expect(textBoxes(alice)).toEqual([]);

    // Even if Bob typed the exact same word " fresh" on b5, b1 must not steal from b5.
    const aliceSame = createPageModel(base);
    aliceSame.apply({ kind: "text", id: t1, html: "Buy milk fresh" });
    const sameWordOtherBand = removeLeaving(removeLeaving(aliceSame.text, "", t1), " fresh", t2);
    aliceSame.acceptRemote(sameWordOtherBand);
    expect(aliceSame.takeIn?.() ?? []).toEqual([]);
    expect(textBoxes(aliceSame)).toEqual([]);

    // Non-removed box in-place edit: Carol deletes Alice's word inside t1 while unrelated loose text exists in b1.
    const aliceEdit = createPageModel(base);
    aliceEdit.apply({ kind: "text", id: t1, html: "Buy milk fresh" });
    const editedInPlace = aliceEdit.text
      .replace("Buy milk fresh", "Buy milk")
      .replace(`<section id="${pid("b1")}">\n`, `<section id="${pid("b1")}">\n fresh\n`);
    aliceEdit.acceptRemote(editedInPlace);
    expect(aliceEdit.takeIn?.() ?? []).toEqual([]);
    expect(aliceEdit.doc.elements.get(t1)?.type).toBe("text");
    expect(aliceEdit.text).toContain("\n fresh\n");
  });

  it("keeps bold formatting without leaving a dangling tag when moving bold words from a removed box", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: BOX_ID, html: "<b>Buy milk</b>" });
    alice.apply({ kind: "text", id: BOX_ID, html: "<b>Buy milk fresh</b>" });

    // Carol removed "Buy milk" before seeing bold or " fresh", leaving "<b> fresh</b>" loose.
    alice.acceptRemote(removeLeaving(base, "<b> fresh</b>"));
    alice.takeIn?.();

    const boxes = textBoxes(alice);
    expect(boxes).toHaveLength(1);
    expect(boxes[0].html).toBe("<b> fresh</b>");
    expect(alice.doc.unread.size).toBe(0);
    // No stray <b> left inside the section outside the box line.
    const outsideBoxes = alice.text.replace(/<div\b[^>]*>[^\n]*<\/div>/g, "");
    expect(outsideBoxes).not.toContain("<b>");
    expect(outsideBoxes).not.toContain("</b>");
  });

  it("keeps own-ness when undoing deletion of one's own letter and when redoing one's own typing", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk frsh" });
    alice.undo();
    expect(boxWords(alice)).toEqual(["Buy milk fresh"]);

    alice.acceptRemote(removeLeaving(base, " fresh"));
    alice.takeIn?.();
    expect(boxWords(alice)).toEqual(["fresh"]);
    expect(alice.doc.unread.size).toBe(0);

    // Redo of own typing also keeps own-ness.
    const bob = createPageModel(base);
    bob.apply({ kind: "text", id: BOX_ID, html: "Buy milk bread" });
    bob.undo();
    bob.redo();
    expect(boxWords(bob)).toEqual(["Buy milk bread"]);

    bob.acceptRemote(removeLeaving(base, " bread"));
    bob.takeIn?.();
    expect(boxWords(bob)).toEqual(["bread"]);
    expect(bob.doc.unread.size).toBe(0);
  });

  it("does not wipe redo or add an undo step when moving loose letters into a box", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    alice.apply({ kind: "add", elements: [strokeElement("s1")] });
    alice.undo();
    expect(alice.canRedo).toBe(true);
    expect(alice.doc.elements.has(pid("s1"))).toBe(false);

    alice.acceptRemote(removeLeaving(base, " fresh"));
    alice.takeIn?.();
    expect(boxWords(alice)).toEqual(["fresh"]);
    // Redo stack still holds the undone stroke, and undo does not delete the rescued box.
    expect(alice.canRedo).toBe(true);
    alice.redo();
    expect(alice.doc.elements.has(pid("s1"))).toBe(true);
    expect(boxWords(alice)).toEqual(["fresh"]);

    // Undoing removes the redone stroke, leaving the rescued box untouched.
    alice.undo();
    expect(alice.doc.elements.has(pid("s1"))).toBe(false);
    expect(boxWords(alice)).toEqual(["fresh"]);
  });

  it("handles two consecutive remote removals before takeIn without overlapping cuts or duplicates", () => {
    const t1 = pid("t1");
    const t2 = pid("t2");
    const base = page([band("b1", words("t1", "One"), words("t2", "Two")), band("b2")]);
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: t1, html: "One apples" });
    alice.apply({ kind: "text", id: t2, html: "Two bread" });

    const afterFirst = removeLeaving(alice.text, " apples", t1);
    alice.acceptRemote(afterFirst);
    const afterSecond = removeLeaving(afterFirst, " bread", t2);
    alice.acceptRemote(afterSecond);

    alice.takeIn?.();
    expect(boxWords(alice).sort()).toEqual(["apples", "bread"]);
    expect(alice.doc.unread.size).toBe(0);
  });

  it("shifts loose cuts cleanly when takeIn creates the first band on a bandless page", () => {
    const bandless = `<!doctype html><title>Page</title><main class="p t-ruled">\n${stroke("s1")}\n${words("t", "Buy milk")}\n</main>\n`;
    const alice = createPageModel(bandless);
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    // Peer removes the box on the bandless page (with a stroke ahead of the loose words), leaving " fresh" loose.
    const removedBandless = `<!doctype html><title>Page</title><main class="p t-ruled">\n${stroke("s1")}\n fresh\n</main>\n`;
    alice.acceptRemote(removedBandless);
    alice.takeIn?.();

    expect(boxWords(alice)).toEqual(["fresh"]);
    expect(alice.doc.elements.has(pid("s1"))).toBe(true);
    expect(alice.doc.unread.size).toBe(0);
  });

  it("does not match inside HTML tags, attributes, or entities in loose text", () => {
    const base = initial("Buy milk ");
    // Alice types "mark", "done", "fresh", and "amp"; Carol sees them and removes the box while Bob leaves HTML loose.
    for (const [typed, looseHtml] of [
      ["mark", "<mark>urgent</mark>"],
      ["done", '<ul class="todo"><li class="done">task</li></ul>'],
      ["fresh", '<a href="https://example.org/fresh">link</a>'],
      ["amp", "a &amp; b"],
    ] as const) {
      const alice = createPageModel(base);
      alice.apply({ kind: "text", id: BOX_ID, html: `Buy milk ${typed}` });
      alice.acceptRemote(removeLeaving(base, looseHtml));
      expect(alice.takeIn?.() ?? []).toEqual([]);
      expect(alice.text).toContain(looseHtml);
    }

    // When the real word also stands outside the tag, only the real word is cut and the tag stays intact.
    const markModel = createPageModel(base);
    markModel.apply({ kind: "text", id: BOX_ID, html: "Buy milk mark" });
    markModel.acceptRemote(removeLeaving(base, "<mark>note</mark> mark"));
    markModel.takeIn?.();
    expect(boxWords(markModel)).toEqual(["mark"]);
    expect(markModel.text).toContain("<mark>note</mark>");
  });

  it("treats line breaks and list tags as word separators for boundaries and mid-word checks", () => {
    const base = initial("Buy milk ");
    const alice = createPageModel(base);
    const bob = createPageModel(base);
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk hello" });
    bob.apply({ kind: "text", id: BOX_ID, html: "Buy milk <br>world" });

    // Both "hello" and "<br>world" land loose together as "hello<br>world"; <br> separates the words.
    const merged = removeLeaving(base, "hello<br>world");
    alice.acceptRemote(merged);
    alice.takeIn?.();
    bob.acceptRemote(alice.text);
    bob.takeIn?.();
    alice.acceptRemote(bob.text);
    expect(boxWords(alice).sort()).toEqual(["hello", "world"]);
    expect(boxWords(bob).sort()).toEqual(["hello", "world"]);
    expect(alice.doc.unread.size).toBe(0);

    // Typing a word right after Enter or a list item is not treated as a mid-word tail.
    const enterBase = initial("Buy milk");
    const afterEnter = createPageModel(enterBase);
    afterEnter.apply({ kind: "text", id: BOX_ID, html: "Buy milk<br>world" });
    afterEnter.acceptRemote(removeLeaving(enterBase, "<br>world bread"));
    afterEnter.takeIn?.();
    expect(boxWords(afterEnter)).toEqual(["world"]);

    const listBase = initial("<ul><li>one</li></ul>");
    const afterList = createPageModel(listBase);
    afterList.apply({ kind: "text", id: BOX_ID, html: "<ul><li>one</li><li>two</li></ul>" });
    afterList.acceptRemote(removeLeaving(listBase, "<li>two</li> bread"));
    afterList.takeIn?.();
    expect(boxWords(afterList)).toEqual(["two"]);
  });

  it("does not stop early on a mid-word tail act when a later act adds an unrestricted word", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    // Act 1 appends "s" directly to "milk" (mid-word tail), act 2 adds " fresh" (unrestricted).
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milks" });
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milks fresh" });

    // Loose has "s fresh bread" (Bob also typed " bread"). Act 1 ("s fresh") is restricted and cannot match,
    // so ownAmong must continue to act 2 (" fresh") and rescue it cleanly.
    alice.acceptRemote(removeLeaving(base, "s fresh bread"));
    alice.takeIn?.();
    expect(boxWords(alice)).toEqual(["fresh"]);
  });

  it("rescues short words and lone partial sends when the loose line ends with a newline", () => {
    const base = initial("Buy milk");
    const shortModel = createPageModel(base);
    shortModel.apply({ kind: "text", id: BOX_ID, html: "Buy milk ok" });
    shortModel.acceptRemote(removeLeaving(base, " ok\n"));
    shortModel.takeIn?.();
    expect(boxWords(shortModel)).toEqual(["ok"]);
    expect(shortModel.doc.unread.size).toBe(0);

    const partial = createPageModel(base);
    let typed = "Buy milk";
    for (const ch of " fresh") {
      typed += ch;
      partial.apply({ kind: "text", id: BOX_ID, html: typed });
    }
    partial.acceptRemote(removeLeaving(base, "sh\n"));
    partial.takeIn?.();
    expect(boxWords(partial)).toEqual(["sh"]);
    expect(partial.doc.unread.size).toBe(0);
  });

  it("coalesces overlapping loose spans when a box stood on multiple removed lines", () => {
    const dupLine = `<div id="${BOX_ID}.copy" class="v" style="left:80px;top:10px;width:420px"></div>`;
    const base = page([band("b1", words("t", "Buy milk"), dupLine), band("b2")]);
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy foo milk" });
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy foo milk foo" });

    // Both lines of BOX_ID are removed together leaving only one " foo" loose.
    const removedBoth = alice.text.replace(
      new RegExp(`<div id="${BOX_ID}(?:\\.[^"]*)?"[^>]*>[^\\n]*</div>\\n`, "g"),
      (match) => (match.includes(".copy") ? "" : " foo"),
    );
    alice.acceptRemote(removedBoth);
    alice.takeIn?.();
    expect(boxWords(alice)).toEqual(["foo"]);
    expect(alice.doc.unread.size).toBe(0);
  });

  it("does not split an NFD combining mark away from its base letter", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk cafe" });

    // Carol saw Alice's " cafe" and removed the box while Bob typed NFD " cafe\u0301".
    alice.acceptRemote(removeLeaving(alice.text, " cafe\u0301"));
    expect(alice.takeIn?.() ?? []).toEqual([]);
    expect(alice.text).toContain(" cafe\u0301");
  });

  it("keeps moveLeft scoped when the removed box's band was already closed", () => {
    const t1 = pid("t1");
    const t2 = pid("t2");
    const base = page([
      band("b1", words("t1", "Buy milk")),
      band("b2"),
      band("b3", words("t2", "Other")),
    ]);
    const alice = createPageModel(base);
    alice.apply({ kind: "text", id: t1, html: "Buy milk fresh" });

    // First remote change removes t1 and closes b1, leaving " fresh" loose at top level.
    const closedB1 = alice.text.replace(
      new RegExp(`<section id="${pid("b1")}">\\n[\\s\\S]*?</section>\\n`),
      " fresh\n",
    );
    alice.acceptRemote(closedB1);

    // Second remote change clears Alice's " fresh" while Bob's " fresh" lands loose in unrelated band b3.
    const clearedAndBob = removeLeaving(closedB1.replace(" fresh\n", ""), " fresh\n", t2);
    alice.acceptRemote(clearedAndBob);

    expect(alice.takeIn?.() ?? []).toEqual([]);
    expect(alice.text).toContain(" fresh\n");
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

  it("does not delete another person's matching loose text if the rescued box was removed later in the journal", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    const acts = recordJournal(alice);

    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    alice.acceptRemote(removeLeaving(base, " fresh"));
    alice.takeIn?.();
    const movedId = textBoxes(alice)[0].id;
    // Alice then deletes the rescued box before crashing; both acts remain unsent in the journal.
    alice.apply({ kind: "remove", ids: [movedId] });

    // Meanwhile on the server, Bob has loose " fresh" from another box.
    const serverWithBobLoose = removeLeaving(base, " fresh");
    const replayed = replay(serverWithBobLoose, acts, {
      mayBeThere: () => false,
      writer: () => "w1",
    });

    expect(replayed).toContain(" fresh");
    expect(parsePage(replayed).elements.has(movedId)).toBe(false);
  });

  it("cuts multi-run moved text longest-first without tearing words and aborts atomically on partial match", () => {
    const base = initial("Buy milk");
    const leftBox: TextElement = {
      type: "text",
      id: "left-aaaaaaaaaa",
      rev: 1,
      band: pid("b1"),
      x: 80,
      y: 50,
      w: 420,
      ink: "ink",
      size: "body",
      html: "cat scatter",
    };
    const beforeDoc = parsePage(removeLeaving(base, "scatter cat"));
    const afterModel = createPageModel(removeLeaving(base, ""));
    afterModel.apply({ kind: "add", elements: [leftBox] });
    const act = actBetween(beforeDoc, afterModel.doc, [leftBox.id], ["cat", "scatter"], [BOX_ID]);

    // Shorter run "cat" listed before longer "scatter" against "scatter cat": cuts longest-first, not "cat" inside "scatter".
    const replayed = replay(removeLeaving(base, "scatter cat"), [act], {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    const doc = parsePage(replayed);
    expect(doc.unread.size).toBe(0);
    expect(doc.elements.get(leftBox.id)?.type).toBe("text");

    // Partial match: loose has "scatter bob" (missing standalone "cat") -> atomic abort leaves "scatter bob" intact.
    const partial = replay(removeLeaving(base, "scatter bob"), [act], {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    expect(partial).toContain("scatter bob");
  });

  it("does not steal another writer's short loose word across an uncovered space gap during multi-band replay", () => {
    // b1 had a 2-line box (rescued "a" landed in b3), b2 had a 1-line box (rescued "cat" landed in b3),
    // while Bob left " a" beside "cat" in b2. Replay must fall through `near` ({b3, b2}) to `atOrAbove` ({b1, b2, b3}),
    // stripping Alice's "a" from b1 and "cat" from b2 while preserving Bob's " a" in b2.
    const base = page([band("b1"), band("b2"), band("b3")]);
    const leftCat: TextElement = {
      type: "text",
      id: "left-bbbbbbbbbb",
      rev: 1,
      band: pid("b3"),
      x: 80,
      y: 50,
      w: 420,
      ink: "ink",
      size: "body",
      html: "cat",
    };
    const leftA: TextElement = {
      type: "text",
      id: "left-cccccccccc",
      rev: 1,
      band: pid("b3"),
      x: 80,
      y: 90,
      w: 420,
      ink: "ink",
      size: "body",
      html: "a",
    };
    const withLoose = base
      .replace(
        `<section id="${pid("b1")}">\n</section>`,
        `<section id="${pid("b1")}">\na\n</section>`,
      )
      .replace(
        `<section id="${pid("b2")}">\n</section>`,
        `<section id="${pid("b2")}">\ncat a\n</section>`,
      );
    const beforeDoc = parsePage(withLoose);
    const afterModel = createPageModel(base);
    afterModel.apply({ kind: "add", elements: [leftCat, leftA] });
    const act = actBetween(
      beforeDoc,
      afterModel.doc,
      [leftCat.id, leftA.id],
      ["a", "cat"],
      [BOX_ID],
    );

    const replayed = replay(withLoose, [act], {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    expect(replayed).toContain(`<section id="${pid("b1")}">\n\n</section>`);
    expect(replayed).toContain(`<section id="${pid("b2")}">\n a\n</section>`);
    const doc = parsePage(replayed);
    expect(doc.elements.get(leftCat.id)?.type).toBe("text");
    expect(doc.elements.get(leftA.id)?.type).toBe("text");
  });

  it("strips loose text when recovered merges a drive file with loose words and a kept stand holding the rescued box", () => {
    const base = initial("Buy milk");
    const alice = createPageModel(base);
    const acts = recordJournal(alice);

    alice.apply({ kind: "text", id: BOX_ID, html: "Buy milk fresh" });
    const driveWithLoose = removeLeaving(base, " fresh");
    alice.acceptRemote(driveWithLoose);
    alice.takeIn?.();
    const standWithMoved = alice.text;
    const movedId = textBoxes(alice)[0].id;

    const journal: KeptJournal = {
      head: {
        id: "owner\nw1",
        owner: "owner",
        principal: "alice",
        server: "s",
        domain: "d",
        entryId: "p1",
        writer: "w1",
        title: "Page",
        place: null,
        unborn: false,
        gone: false,
        mark: null,
        handed: [],
        live: 0,
        within: acts.length,
        erased: {},
        strays: [],
        changedMs: 1,
      },
      text: {
        id: "owner\nw1",
        text: standWithMoved,
        revision: "1",
        ahead: true,
        erased: {},
      },
      acts: acts.map((act, i) => ({ journal: "owner\nw1", g: i + 1, by: "w1", act })),
    };

    const result = recovered({ revision: "2", contentId: null, text: driveWithLoose }, [journal]);
    expect(result).not.toBeNull();
    const doc = parsePage(result?.text ?? "");
    const boxes = [...doc.elements.values()].filter(
      (element): element is TextElement => element.type === "text",
    );
    expect(boxes.map((one) => one.id)).toEqual([movedId]);
    expect(boxes.map((one) => plainWords(one.html))).toEqual(["fresh"]);
    expect(doc.unread.size).toBe(0);
  });

  it("cuts moved text on HTML token boundaries without corrupting markup tags during replay", () => {
    const base = initial("Buy milk");
    const leftBox: TextElement = {
      type: "text",
      id: "left-bbbbbbbbbb",
      rev: 1,
      band: pid("b1"),
      x: 80,
      y: 50,
      w: 420,
      ink: "ink",
      size: "body",
      html: "mark",
    };
    const beforeDoc = parsePage(removeLeaving(base, "<mark>note</mark> mark"));
    const afterModel = createPageModel(removeLeaving(base, ""));
    afterModel.apply({ kind: "add", elements: [leftBox] });
    const act = actBetween(beforeDoc, afterModel.doc, [leftBox.id], ["mark"], [BOX_ID]);

    const replayed = replay(removeLeaving(base, "<mark>note</mark> mark"), [act], {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    expect(replayed).toContain("<mark>note</mark>");
    expect(replayed).not.toContain("<>note</mark>");
  });

  it("does not strip short words out of a distant band or multi-word loose text during replay", () => {
    const base = page([band("b1", words("t", "Buy milk")), band("b2"), band("b3"), band("b4")]);
    const leftBox: TextElement = {
      type: "text",
      id: "left-cccccccccc",
      rev: 1,
      band: pid("b1"),
      x: 80,
      y: 50,
      w: 420,
      ink: "ink",
      size: "body",
      html: " is",
    };
    const beforeDoc = parsePage(removeLeaving(base, " is"));
    const afterModel = createPageModel(removeLeaving(base, ""));
    afterModel.apply({ kind: "add", elements: [leftBox] });
    const act = actBetween(beforeDoc, afterModel.doc, [leftBox.id], [" is"], [BOX_ID]);

    // b1 is already clean; Bob has "it is good" in distant band b4 (below b2): must not be touched.
    const distantLoose = removeLeaving(base, "").replace(
      `<section id="${pid("b4")}">\n</section>`,
      `<section id="${pid("b4")}">\nit is good\n</section>`,
    );
    const replayedDistant = replay(distantLoose, [act], {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    expect(replayedDistant).toContain("it is good");

    // Even in the same band b1, short " is" must not be stripped out of Bob's "it is good".
    const sameBandLoose = removeLeaving(base, "it is good\n");
    const replayedSameBand = replay(sameBandLoose, [act], {
      mayBeThere: () => false,
      writer: () => "w1",
    });
    expect(replayedSameBand).toContain("it is good");
  });

  it("does not steal another writer's loose word across an uncovered space gap in multi-run rescue", () => {
    // Trace 1 (midWordTail): Act 1 appends "is" to "<br>th", Act 2 inserts "hello" before "<br>".
    // Peer removes "<br>this" while Bob added " is", leaving loose "hello is\n".
    let own = typedOn(undefined, "<br>th", 0);
    own = typedOn(own, "<br>this", 1);
    own = typedOn(own, "hello<br>this", 2);
    const rescuedMid = ownAmong(own, [{ text: "hello is\n", at: 0 }]);
    expect(rescuedMid).toEqual({ html: "hello", cuts: [[0, 5]] });

    // Trace 2 (shortSpaced, non-midWordTail): Act 1 appends "is" after "<br>Buy milk ",
    // Act 2 inserts "hello" before "<br>". Loose "hello is\n" must rescue only "hello".
    let ownShort = typedOn(undefined, "<br>Buy milk ", 0);
    ownShort = typedOn(ownShort, "<br>Buy milk is", 1);
    ownShort = typedOn(ownShort, "hello<br>Buy milk is", 2);
    const rescuedShort = ownAmong(ownShort, [{ text: "hello is\n", at: 0 }]);
    expect(rescuedShort).toEqual({ html: "hello", cuts: [[0, 5]] });
  });
});
