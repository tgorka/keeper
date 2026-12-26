/** Which texts Rust is told of, under which turn and version, and what is offered back. */
import { beforeEach, expect, it } from "vitest";
import { editCounts } from "@/lib/close-edits";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import {
  heard,
  isUntouched,
  keepNote,
  keptTextsStore,
  letGo,
  lookAtTexts,
  noteSaved,
  putBack,
  resetKeptTextsForTest,
  setOffers,
  UNKNOWN,
  untold,
} from "@/lib/kept-texts";
import {
  type KeptLeafDraft,
  leafDraftKey,
  leafDraftsStore,
  resetLeafDraftsForTest,
} from "@/lib/stores/leaf-drafts";

const [ANA, BO] = [3, 4];
const store = () => leafDraftsStore.getState();
const editors = () => keptTextsStore.getState().editors;
const answer = (turn: number, texts: KeptTextVm[] = []) => setOffers({ turn, texts });
const write = (entryId: string, draft: string, more: Partial<KeptLeafDraft> = {}) => {
  store().setDraft({
    domain: "alpha",
    entryId,
    nodeId: `n-${entryId}`,
    name: `${entryId}.md`,
    draft,
    baseText: "before",
    others: false,
    ...more,
  });
  return lookAtTexts();
};
/** What is to be told of one turn. */
const of = (turn: number) =>
  untold().find((told) => told.turn === turn) ?? { turn, texts: [], ended: [], refused: [] };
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
});

beforeEach(() => {
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  answer(ANA);
});

it("gives a text one id and a version that grows, and ends the version that was saved", () => {
  expect(write("a", "w")).toBe("files");
  const [first] = of(ANA).texts;
  expect(first).toMatchObject({ version: 1, text: "w", entryId: "a" });
  expect(write("a", "wo")).toBe("words");
  const said = of(ANA);
  expect(said.texts).toMatchObject([{ id: first.id, version: 2, text: "wo" }]);
  // Typed on while Rust writes: what it confirms is the older text.
  write("a", "wor");
  heard(said);
  expect(of(ANA).texts).toMatchObject([{ version: 3, text: "wor" }]);
  hearAll();
  expect(untold()).toEqual([]);
  store().clearDraft("alpha", "a");
  expect(lookAtTexts()).toBe("files");
  expect(of(ANA)).toMatchObject({ texts: [], ended: [{ id: first.id, version: 3 }] });
  // Another text of the same file is another one.
  write("a", "again");
  expect(of(ANA).texts[0].id).not.toBe(first.id);
});

it("ends nothing because others write in the file too", () => {
  write("a", "mine");
  hearAll();
  expect(write("a", "mine and hers", { others: true })).toBe("nothing");
  expect(untold()).toEqual([]);
  expect(write("b", "hers", { others: true })).toBe("nothing");
});

it("offers a text and puts it back only when the person says so", () => {
  const text = offered("t", "typed before the stop");
  answer(ANA, [text]);
  expect(store().listDrafts()).toEqual([]);
  expect(keptTextsStore.getState().offers).toEqual([text]);
  putBack(text, ANA);
  const key = leafDraftKey("alpha", "e-t");
  expect(store().getDraft("alpha", "e-t")).toMatchObject({ draft: text.text, turn: ANA });
  expect(keptTextsStore.getState().offers).toEqual([]);
  // Rust knows that it is in an editor: this window claimed it. It blocks no install, as the disk has
  // all of it, and there is nothing to tell.
  expect(lookAtTexts()).toBe("nothing");
  expect(untold()).toEqual([]);
  expect(isUntouched(key)).toBe(true);
  expect(editCounts().files).toBe(0);
  // Rust offers it to this window still, in case its answer was lost.
  answer(ANA, [text]);
  expect(keptTextsStore.getState().offers).toEqual([]);
  // Written on, it does.
  expect(write("e-t", "typed before the stop, and after")).toBe("files");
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
  expect(keptTextsStore.getState().offers).toEqual([]);
});

it("holds nothing of one turn in the next, and tells it still as that turn's", () => {
  write("a", "ana's");
  store().setComments({
    domain: "alpha",
    entryId: "a",
    nodeId: "n-a",
    items: [
      {
        id: "1",
        fileLink: "",
        fileName: "",
        quote: "",
        note: "",
        anchor: { kind: "line", line: 1 },
      },
    ],
  });
  const before = editors();
  answer(BO);
  expect(editors()).toBe(before + 1);
  expect([store().drafts, store().comments]).toEqual([{}, {}]);
  expect(lookAtTexts()).toBe("nothing");
  const [hers] = of(ANA).texts;
  expect(hers).toMatchObject({ version: 1, text: "ana's" });
  expect(of(ANA).ended).toEqual([]);
  // Her editor closes late: the same text one version on, and it stays in no window of his.
  expect(write("a", "ana's last word", { turn: ANA })).toBe("files");
  expect(of(ANA).texts).toEqual([{ ...hers, version: 2, text: "ana's last word" }]);
  expect(store().drafts).toEqual({});
  // The same file by him is a text of his.
  write("a", "bo's");
  expect(of(BO).texts).toMatchObject([{ version: 1, text: "bo's" }]);
  expect(of(BO).texts[0].id).not.toBe(hers.id);
  // And once more hers: his is not ended by that, and hers not by his file being empty here.
  answer(ANA + 9);
  expect(of(BO)).toMatchObject({ ended: [], texts: [{ text: "bo's" }] });
  expect(of(ANA).ended).toEqual([]);
});

it("gives what was typed before Rust answered at all to nobody", () => {
  resetKeptTextsForTest();
  write("a", "somebody's");
  const before = editors();
  answer(ANA);
  expect(editors()).toBe(before + 1);
  expect(of(ANA).texts).toEqual([]);
  expect(of(UNKNOWN).texts).toMatchObject([{ text: "somebody's" }]);
  expect(store().listDrafts()).toEqual([]);
});

it("lets the editors stand at the first answer where nothing was typed", () => {
  resetKeptTextsForTest();
  answer(ANA);
  expect(editors()).toBe(0);
  write("a", "hers");
  expect(of(ANA).texts).toHaveLength(1);
});

it("keeps a note as the turn's it was typed in, and settles no newer words than were saved", () => {
  keepNote(ANA, "vault", "note", "# Pier\nfirst", 1);
  answer(BO);
  // Bo's own words of the same note fail too: another text of another turn.
  keepNote(BO, "vault", "note", "his", 1);
  const [hers, his] = [of(ANA).texts[0], of(BO).texts[0]];
  expect(hers).toMatchObject({ name: "Note: Pier", text: "# Pier\nfirst" });
  expect(his.id).not.toBe(hers.id);
  hearAll();
  // His save comes through: hers stays, and so does what he typed after that save began.
  keepNote(BO, "vault", "note", "his, and more", 3);
  noteSaved(BO, "vault", "note", 2);
  expect(of(BO)).toMatchObject({ ended: [], texts: [{ version: 2, text: "his, and more" }] });
  noteSaved(BO, "vault", "note", 3);
  expect(of(BO)).toMatchObject({ texts: [], ended: [{ id: his.id, version: 2 }] });
  expect(of(ANA)).toMatchObject({ texts: [], ended: [] });
});
