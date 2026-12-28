/** Texts a store holds: kept as they are asked for, over as the store has them no more, and of whoever typed them. */
import { beforeEach, expect, it, vi } from "vitest";
import { chatDraftRevision, resetDraftWritesForTest, writeAllNow } from "@/lib/draft-writes";
import { nameAccount } from "@/lib/kept-accounts";
import { keepsTextsOf } from "@/lib/kept-store-texts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";

const [ANA, BO] = [3, 4];
const forget = vi.fn();
const tell = keepsTextsOf(forget);
const one = (of: string, text: string) => ({ of, name: `Text ${of}`, text, base: "was" });
const told = () =>
  untold().map(({ turn, texts, ended }) => [turn, texts.map(({ text }) => text), ended.length]);

beforeEach(() => {
  tell.now([]);
  resetDraftWritesForTest();
  resetKeptTextsForTest();
  forget.mockClear();
  setOffers({ turn: ANA, texts: [] });
});

it("keeps what stands there when keeper asks, and nothing before", async () => {
  tell.now([one("a", "x")]);
  tell.now([one("a", "xy"), one("b", "z")]);
  expect(told()).toEqual([]);
  expect(await writeAllNow("quit")).toBe(true);
  expect(told()).toEqual([[ANA, ["xy", "z"], 0]]);
  expect(untold()[0].texts[0]).toMatchObject({ name: "Text a", entryId: "a", baseText: "was" });
  tell.now([one("b", "z")]);
  expect(told()).toEqual([[ANA, ["z"], 1]]);
});

it("has whoever asks just now ask again for a text that changed, and for no other", () => {
  const before = chatDraftRevision();
  tell.now([one("a", "x")]);
  tell.now([one("a", "x")]);
  expect(chatDraftRevision()).toBe(before + 1);
});

it("leaves the texts with whoever typed them, and empties the store for the next", async () => {
  tell.now([one("a", "Ana's")]);
  setOffers({ turn: BO, texts: [], resetEditors: true });
  expect(forget).toHaveBeenCalledOnce();
  expect(told()).toEqual([[ANA, ["Ana's"], 0]]);
  expect(keptTextsStore.getState().offers).toEqual([]);
  tell.now([]);
  tell.now([one("a", "Bo's")]);
  await writeAllNow("quit");
  expect(told()).toEqual([
    [ANA, ["Ana's"], 0],
    [BO, ["Bo's"], 0],
  ]);
});

it("lets go of a text that only leaves the store, and says nothing against it", () => {
  tell.now([one("a", "x"), one("b", "y")]);
  tell.leave("a");
  tell.now([one("b", "y")]);
  expect(told()).toEqual([[ANA, ["x"], 0]]);
  expect(keptTextsStore.getState().offers.map(({ text }) => text)).toEqual(["x"]);
});

it("says of a text whose account it is, by the name that stays", async () => {
  nameAccount("01A", "@ana:h");
  tell.now([{ ...one("a", "x"), accounts: ["01A", "01B"] }]);
  await writeAllNow("quit");
  expect(untold()[0].texts[0].nodeId).toBe("matrix:01B @ana:h");
});
