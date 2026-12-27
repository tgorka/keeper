/** Which texts Rust is told of, under which turn and version, and what is offered back. */
import { beforeEach, expect, it } from "vitest";
import { editCounts } from "@/lib/close-edits";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import {
  HeldWords,
  heard,
  heardConfirmed,
  holdFile,
  isUntouched,
  keptTextsStore,
  letGo,
  lookAtTexts,
  resetKeptTextsForTest,
  setOffers,
  UNKNOWN,
  untold,
} from "@/lib/kept-texts";
import { leafDraftKey, leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";

const [ANA, BO] = [3, 4];
const store = () => leafDraftsStore.getState();
const editors = () => keptTextsStore.getState().editors;
const offers = () => keptTextsStore.getState().offers;
const answer = (turn: number, texts: KeptTextVm[] = []) => setOffers({ turn, texts });
const hold = (entryId: string) => holdFile("alpha", entryId, `n-${entryId}`, `${entryId}.md`);
/** An editor of a file in which a person has written `draft`. */
const wrote = (entryId: string, draft: string) => {
  const held = hold(entryId);
  held.wrote = true;
  held.write(draft, "before");
  return held;
};
const note = (id = "note") => new HeldWords("note:vault", id, (text) => `Note: ${text}`);
/** What is to be told of one turn. */
const of = (turn: number) =>
  untold().find((told) => told.turn === turn) ?? {
    turn,
    texts: [],
    ended: [],
    refused: [],
    loose: [],
  };
const hearAll = () => untold().map(heard);
const offered = (id: string, text: string): KeptTextVm => ({
  id,
  version: 4,
  domain: "alpha",
  entryId: `e-${id}`,
  nodeId: `n-${id}`,
  name: `${id}.md`,
  text,
  baseText: "before",
  at: 1,
});
const comment = {
  id: "1",
  fileLink: "",
  fileName: "",
  quote: "",
  note: "",
  anchor: { kind: "line", line: 1 },
} as const;

beforeEach(() => {
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  answer(ANA);
  lookAtTexts();
});

it("gives a text one id and a version that grows, and ends the version that was saved", () => {
  const held = wrote("a", "w");
  expect(lookAtTexts()).toBe("files");
  const [first] = of(ANA).texts;
  expect(first).toMatchObject({ version: 1, text: "w", entryId: "a" });
  held.write("wo", "before");
  expect(lookAtTexts()).toBe("words");
  const said = of(ANA);
  expect(said.texts).toMatchObject([{ id: first.id, version: 2, text: "wo" }]);
  // Typed on while Rust writes: what it confirms is the older text.
  held.write("wor", "before");
  heard(said);
  expect(of(ANA).texts).toMatchObject([{ version: 3, text: "wor" }]);
  hearAll();
  expect(untold()).toEqual([]);
  held.saved("wor");
  expect(lookAtTexts()).toBe("files");
  expect(of(ANA)).toMatchObject({ texts: [], ended: [{ id: first.id, version: 3 }] });
  expect(store().listDrafts()).toEqual([]);
  // Another text of the same file is another one.
  held.write("again", "before");
  expect(of(ANA).texts[0].id).not.toBe(first.id);
});

it("ends by a save what was saved, and not what was typed while it ran", () => {
  const held = wrote("a", "one");
  held.write("one two", "before");
  held.saved("one");
  expect(of(ANA)).toMatchObject({ ended: [], texts: [{ text: "one two" }] });
  expect(held.draft?.draft).toBe("one two");
  held.saved("one two");
  expect(of(ANA)).toMatchObject({ ended: [{ version: 2 }], texts: [] });
});

it("ends nothing because others write in the file too, or because it is in no store any more", () => {
  const held = wrote("a", "mine");
  hearAll();
  lookAtTexts();
  held.wrote = false;
  held.write("mine and hers", "before");
  expect(lookAtTexts()).toBe("nothing");
  hold("b").write("hers", "before");
  expect(lookAtTexts()).toBe("nothing");
  leafDraftsStore.setState({ drafts: {} });
  expect(untold()).toEqual([]);
});

it("offers a text and puts it back only when the person says so", () => {
  const text = offered("t", "typed before the stop");
  answer(ANA, [text]);
  expect(store().listDrafts()).toEqual([]);
  expect(offers()).toEqual([text]);
  const held = hold("e-t");
  held.putBack(text);
  expect(held.draft).toMatchObject({ draft: text.text });
  expect(offers()).toEqual([]);
  // Rust knows that it is in an editor: this window claimed it. It blocks no install, as the disk has
  // all of it, and there is nothing to tell.
  expect(lookAtTexts()).toBe("nothing");
  expect(untold()).toEqual([]);
  expect(isUntouched(leafDraftKey("alpha", "e-t"))).toBe(true);
  expect(editCounts().files).toBe(0);
  // Rust offers it to this window still, in case its answer was lost.
  answer(ANA, [text]);
  expect(offers()).toEqual([]);
  // Written on, it does.
  held.write("typed before the stop, and after", "before");
  expect(lookAtTexts()).toBe("files");
  expect(of(ANA).texts).toMatchObject([{ id: "t", version: 5 }]);
  expect(editCounts().files).toBe(1);
});

it("lets an offer go for good, whatever answer was still on its way", () => {
  const text = offered("t", "no more");
  answer(ANA, [text]);
  letGo(text);
  // It was never this page's own: that is another word to Rust than of a text it wrote.
  expect(of(ANA)).toMatchObject({ ended: [], refused: [{ id: "t", version: 4 }] });
  answer(ANA, [text]);
  expect(offers()).toEqual([]);
});

it("holds nothing of one turn in the next, and tells it still as that turn's", () => {
  const held = wrote("a", "ana's");
  held.comments = [comment];
  const before = editors();
  answer(BO);
  expect(editors()).toBe(before + 1);
  expect([store().drafts, store().comments]).toEqual([{}, {}]);
  const [hers] = of(ANA).texts.filter((t) => t.domain === "alpha");
  expect(hers).toMatchObject({ version: 1, text: "ana's" });
  expect(of(ANA).texts.some((t) => t.domain === "comments:alpha")).toBe(true);
  expect(of(ANA).ended).toEqual([]);
  // Her editor closes late: the same text one version on, and it stays in no window of his.
  held.write("ana's last word", "before");
  held.comments = [comment];
  const last = { ...hers, version: 2, text: "ana's last word", at: expect.any(Number) };
  expect(of(ANA).texts.filter((t) => t.domain === "alpha")).toEqual([last]);
  expect([store().drafts, store().comments]).toEqual([{}, {}]);
  expect(offers()).toEqual([]);
  // The same file by him is a text of his.
  wrote("a", "bo's");
  expect(of(BO).texts).toMatchObject([{ version: 1, text: "bo's" }]);
  expect(of(BO).texts[0].id).not.toBe(hers.id);
  // And once more hers: his is not ended by that, and hers not by his file being empty here.
  answer(ANA + 9);
  expect(of(BO)).toMatchObject({ ended: [], texts: [{ text: "bo's" }] });
  expect(of(ANA).ended).toEqual([]);
});

// Whatever an editor of hers still says once he has written in the same file.
it.each([
  ["saved", (hers: ReturnType<typeof hold>) => hers.saved("ana's"), true],
  ["discarded", (hers: ReturnType<typeof hold>) => hers.discard(), true],
  ["its last words", (hers: ReturnType<typeof hold>) => hers.write("ana's, more", ""), false],
  ["saved as another entry", (hers: ReturnType<typeof hold>) => hers.moved("b", "n-b"), false],
  ["renamed", (hers: ReturnType<typeof hold>) => hers.renamed("other.md"), false],
  [
    "its comments",
    (hers: ReturnType<typeof hold>) => {
      hers.comments = [];
    },
    false,
  ],
])("touches nothing of the next person's file by a late word: %s", (_, says, ends) => {
  const hers = wrote("a", "ana's");
  answer(BO);
  const his = wrote("a", "bo's");
  his.comments = [comment];
  hearAll();
  says(hers);
  expect(his.draft?.draft).toBe("bo's");
  expect(his.comments).toEqual([comment]);
  expect(of(BO)).toMatchObject({ texts: [], ended: [] });
  expect(of(ANA).ended).toHaveLength(ends ? 1 : 0);
  expect(offers()).toEqual([]);
});

it("keeps late words of one editor beside those of the next one, and offers them", () => {
  const first = wrote("a", "first");
  const second = hold("a");
  // What was unsaved goes on in the second, which has it from here on.
  expect(second.draft?.draft).toBe("first");
  second.wrote = true;
  second.write("first, and on", "before");
  hearAll();
  first.write("what a live file said late", "before");
  first.saved("first, and on");
  expect(second.draft?.draft).toBe("first, and on");
  expect(offers()).toMatchObject([{ text: "what a live file said late" }]);
  const [late] = of(ANA).texts;
  expect(of(ANA)).toMatchObject({ ended: [], loose: [late.id] });
  // Rust's next answer has not heard of it yet: it is offered still.
  answer(ANA, []);
  expect(offers()).toHaveLength(1);
});

it("goes on under the entry that a save made anew, with what is beside it", () => {
  const held = wrote("a", "typed on");
  held.comments = [comment];
  held.moved("b", "n-b");
  expect(store().getDraft("alpha", "a")).toBeNull();
  expect(store().getDraft("alpha", "b")).toMatchObject({ draft: "typed on", nodeId: "n-b" });
  expect([held.comments, store().getComments("alpha", "a")]).toEqual([[comment], []]);
  expect(of(ANA)).toMatchObject({
    ended: [],
    texts: expect.arrayContaining([
      expect.objectContaining({ domain: "alpha", entryId: "b", version: 2 }),
      expect.objectContaining({ domain: "comments:alpha", entryId: "b" }),
    ]),
  });
});

it("gives what was typed before Rust answered at all to nobody", () => {
  resetKeptTextsForTest();
  wrote("a", "somebody's");
  const before = editors();
  answer(ANA);
  expect(editors()).toBe(before + 1);
  expect(of(ANA).texts).toEqual([]);
  expect(of(UNKNOWN).texts).toMatchObject([{ text: "somebody's" }]);
  expect(store().listDrafts()).toEqual([]);
});

it("lets the editors stand at the first answer where nothing was typed", () => {
  resetKeptTextsForTest();
  const held = hold("a");
  answer(ANA);
  expect(editors()).toBe(0);
  held.wrote = true;
  held.write("hers", "before");
  expect(of(ANA).texts).toHaveLength(1);
});

it("keeps a note as the turn's it was typed in, and settles no newer words than were saved", () => {
  const hers = note();
  hers.rescue("first", 1, true);
  answer(BO);
  // Bo's own words of the same note fail too: another text of another turn.
  const his = note();
  his.rescue("his", 1, true);
  const [first, second] = [of(ANA).texts[0], of(BO).texts[0]];
  expect(first).toMatchObject({ name: "Note: first", text: "first" });
  expect(second.id).not.toBe(first.id);
  hearAll();
  // His save comes through: hers stays, and so does what he typed after that save began.
  his.rescue("his, and more", 3, true);
  his.saved(2);
  expect(of(BO)).toMatchObject({ ended: [], texts: [{ version: 3, text: "his, and more" }] });
  his.saved(3);
  expect(of(BO)).toMatchObject({ texts: [], ended: [{ id: second.id, version: 3 }] });
  expect(of(ANA)).toMatchObject({ texts: [], ended: [] });
});

it("keeps two openings of one note apart, though both count from one", () => {
  const first = note();
  first.rescue("X", 1, false);
  const second = note();
  second.saved(1);
  expect(of(ANA)).toMatchObject({ ended: [], texts: [{ text: "X" }] });
  second.rescue("Y", 1, true);
  expect(of(ANA).texts.map(({ text }) => text)).toEqual(["X", "Y"]);
  // The one that no editor has is offered, and is no quit's to take; the other is once it is left.
  expect(offers().map(({ text }) => text)).toEqual(["X"]);
  expect(of(ANA).loose).toHaveLength(1);
  second.loosen();
  expect(offers().map(({ text }) => text)).toEqual(["X", "Y"]);
  expect(of(ANA).loose).toHaveLength(2);
  second.saved(1);
  expect(offers().map(({ text }) => text)).toEqual(["X"]);
});

it("gives the first word of an editor that is gone to nobody, and not to who is here now", () => {
  resetKeptTextsForTest();
  // Made before Rust said whose turn it was; somebody has come since, and somebody else after them.
  const [held, words] = [hold("a"), note()];
  wrote("b", "typed too");
  answer(ANA);
  held.wrote = true;
  held.write("late", "before");
  words.rescue("late too", 1, false);
  expect(of(ANA).texts).toEqual([]);
  expect(of(UNKNOWN).texts.map(({ text }) => text)).toEqual(["typed too", "late", "late too"]);
  expect([store().listDrafts(), offers()]).toEqual([[], []]);
});

it("has a text in one place: who had it before the person took it up says no more of it", () => {
  const closed = new HeldWords("alpha", "a", (text) => `Note: ${text}`);
  closed.rescue("typed", 1, false);
  const [offer] = offers();
  const editor = hold("a");
  expect(editor.putBack(offer)).toBe(true);
  editor.write("typed, and on", "");
  // The value it came from speaks late: of a text of its own by now.
  closed.rescue("typed once more", 2, false);
  closed.saved(2);
  expect(of(ANA).texts).toMatchObject([{ id: offer.id, text: "typed, and on" }]);
  expect(of(ANA).ended).toHaveLength(1);
  expect(of(ANA).ended[0].id).not.toBe(offer.id);
  expect(editor.draft?.draft).toBe("typed, and on");
});

it("offers no older state of a text while the later words are still to be told", () => {
  const hers = wrote("a", "one");
  hearAll();
  const [older] = [{ ...offered("x", "one"), entryId: "a" }];
  hers.write("one two", "before");
  const { id } = of(ANA).texts[0];
  // She is back in another turn, and the disk did not take her last words yet.
  answer(ANA + 9, [{ ...older, id, version: 1 }]);
  expect(offers()).toEqual([]);
  expect(hold("a").putBack({ ...older, id, version: 1 })).toBe(false);
  hearAll();
  answer(ANA + 9, [{ ...older, id, version: 2, text: "one two" }]);
  expect(offers()).toMatchObject([{ text: "one two" }]);
  // And one that is shown is taken back as they come.
  hers.write("one two three", "before");
  expect(offers()).toEqual([]);
});

it("refuses putBack from a closed or overtaken HeldFile, or when base/entry differs (Blocker 3)", () => {
  const old = offered("t1", "old draft");
  answer(ANA, [old]);
  const first = hold("e-t1");
  first.close();
  expect(first.putBack(old, "before")).toBe(false);
  expect(store().getDraft("alpha", "e-t1")).toBeNull();

  // Reopen and type newer words: first is neither open nor present, so putBack cannot clobber second.
  const second = hold("e-t1");
  second.wrote = true;
  second.write("newer words", "before");
  expect(first.putBack(old, "before")).toBe(false);
  expect(second.draft?.draft).toBe("newer words");

  // Clean present editor with mismatched base also refuses.
  const third = hold("e-other");
  expect(third.putBack({ ...old, entryId: "e-other" }, "changed base")).toBe(false);
  expect(third.putBack({ ...old, entryId: "e-other" }, "before")).toBe(true);
});

it("persists passage comments on an owned value and clears them only when emptied (Blocker 7)", () => {
  const held = hold("a");
  held.comments = [
    {
      ...comment,
      quote: "important clause",
      note: "check deadline",
      anchor: { kind: "line", line: 12 },
    },
  ];
  const [keptComment] = of(ANA).texts;
  expect(keptComment).toMatchObject({
    domain: "comments:alpha",
    entryId: "a",
    name: "Comments on a.md",
  });
  expect(keptComment.text).toContain("important clause");
  expect(keptComment.text).toContain("check deadline");
  hearAll();

  // Turn reset clears store comments for the next person, but does NOT end ANA's persisted comments.
  answer(BO);
  expect(store().getComments("alpha", "a")).toEqual([]);
  expect(of(ANA).ended).toEqual([]);

  // Clearing comments in BO's own editor settles BO's comments only.
  const his = hold("a");
  his.comments = [{ ...comment, quote: "bo quote", note: "bo note" }];
  const [boComment] = of(BO).texts;
  hearAll();
  his.comments = [];
  expect(of(BO).ended).toEqual([{ id: boComment.id, version: 1 }]);
});

it("resets pre-answer passage comments and note edits when the first turn arrives (Blocker 2)", () => {
  resetKeptTextsForTest();
  const held = hold("a");
  held.comments = [{ ...comment, quote: "before answer", note: "pre-answer note" }];
  const before = editors();
  answer(BO);
  expect(editors()).toBe(before + 1);
  expect(store().getComments("alpha", "a")).toEqual([]);
  expect(of(UNKNOWN).texts).toMatchObject([
    expect.objectContaining({
      domain: "comments:alpha",
      text: expect.stringContaining("pre-answer note"),
    }),
  ]);
  expect(of(BO).texts).toEqual([]);
});

it("confirms only confirmed text ids and keeps failed drafts in untold for retry (E01-REQ-24)", () => {
  const first = note("n1");
  const second = note("n2");
  first.rescue("saved ok", 1, true);
  second.rescue("disk full", 1, true);
  const batch = of(ANA);
  expect(batch.texts).toHaveLength(2);
  const okId = batch.texts.find((t) => t.text === "saved ok")?.id as string;
  const failId = batch.texts.find((t) => t.text === "disk full")?.id as string;

  heardConfirmed(batch, new Set([okId]), true);
  expect(of(ANA).texts).toEqual([expect.objectContaining({ id: failId, text: "disk full" })]);

  heardConfirmed(of(ANA), new Set([failId]), true);
  expect(untold()).toEqual([]);
});
