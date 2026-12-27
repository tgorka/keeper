/** Texts a store holds: kept as they are asked for, over as the store has them no more, and of whoever typed them. */
import { beforeEach, expect, it, vi } from "vitest";
import { chatDraftRevision, resetDraftWritesForTest, writeAllNow } from "@/lib/draft-writes";
import { keepsTextsOf } from "@/lib/kept-store-texts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";

const [ANA, BO] = [3, 4];
const forget = vi.fn();
const tell = keepsTextsOf(forget);
const one = (of: string, text: string) => ({ of, name: `Text ${of}`, text, base: "was" });
const told = () =>
  untold().map(({ turn, texts, ended }) => [turn, texts.map(({ text }) => text), ended.length]);

beforeEach(() => {
  tell([]);
  resetDraftWritesForTest();
  resetKeptTextsForTest();
  forget.mockClear();
  setOffers({ turn: ANA, texts: [] });
});

it("keeps what stands there when keeper asks, and nothing before", async () => {
  tell([one("a", "x")]);
  tell([one("a", "xy"), one("b", "z")]);
  expect(told()).toEqual([]);
  expect(await writeAllNow("lock")).toBe(true);
  expect(told()).toEqual([[ANA, ["xy", "z"], 0]]);
  expect(untold()[0].texts[0]).toMatchObject({ name: "Text a", entryId: "a", baseText: "was" });
  tell([one("b", "z")]);
  expect(told()).toEqual([[ANA, ["z"], 1]]);
});

it("has whoever asks just now ask again for a text that changed, and for no other", () => {
  const before = chatDraftRevision();
  tell([one("a", "x")]);
  tell([one("a", "x")]);
  expect(chatDraftRevision()).toBe(before + 1);
});

it("leaves the texts with whoever typed them, and empties the store for the next", async () => {
  tell([one("a", "Ana's")]);
  setOffers({ turn: BO, texts: [], resetEditors: true });
  expect(forget).toHaveBeenCalledOnce();
  expect(told()).toEqual([[ANA, ["Ana's"], 0]]);
  expect(keptTextsStore.getState().offers).toEqual([]);
  tell([]);
  tell([one("a", "Bo's")]);
  await writeAllNow("lock");
  expect(told()).toEqual([
    [ANA, ["Ana's"], 0],
    [BO, ["Bo's"], 0],
  ]);
});
