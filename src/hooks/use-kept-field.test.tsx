/** One text of a form: which value has it, and when it is over. What an editor makes of it: `src/test/editors-answer.test.tsx`. */
import { act, cleanup, render } from "@testing-library/react";
import { StrictMode, useRef } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { KeepsText, type KeptField, type TypedText, useKeptField } from "@/hooks/use-kept-field";
import { resetDraftWritesForTest } from "@/lib/draft-writes";
import { leaveKeepingDrafts, rescueAllKeptDrafts, turnIsOver } from "@/lib/kept-drafts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";

const [ANA, BO] = [3, 4];
let kept: KeptField;
const putBack = vi.fn();
function Field({ text, ...more }: Pick<TypedText, "text"> & Partial<TypedText>) {
  kept = useKeptField({ of: "form", name: "A form", ...{ text, ...more } }, putBack);
  return null;
}
/** What Rust has to hear: the words that are kept, and how many are over. */
const told = () =>
  untold().map(({ turn, texts, ended }) => [turn, texts.map(({ text }) => text), ended.length]);
const offers = () => keptTextsStore.getState().offers.map(({ text }) => text);

beforeEach(() => {
  resetDraftWritesForTest();
  resetKeptTextsForTest();
  putBack.mockClear();
  setOffers({ turn: ANA, texts: [] });
});
afterEach(() => {
  act(() => turnIsOver());
  cleanup();
});

it("is kept only once it is asked for, under one id and with a version that grows", () => {
  const { rerender } = render(<Field text="" />);
  rerender(<Field text="a" />);
  rerender(<Field text="ab" />);
  expect(told()).toEqual([]);
  rescueAllKeptDrafts();
  const [first] = untold()[0].texts;
  expect(first).toMatchObject({ name: "A form", text: "ab", baseText: "" });
  rerender(<Field text="abc" />);
  rescueAllKeptDrafts();
  rescueAllKeptDrafts();
  expect(untold()[0].texts).toMatchObject([
    { id: first.id, text: "abc", version: first.version + 1 },
  ]);
});

it("is over as it is saved, given up, or reads as before", () => {
  for (const [end, base] of [
    [null, ""],
    ["was", "was"],
  ] as const) {
    const { rerender, unmount } = render(<Field text="typed" base={base} />);
    rescueAllKeptDrafts();
    expect(told()).toEqual([[ANA, ["typed"], 0]]);
    rerender(<Field text={end} base={base} />);
    expect(told()).toEqual([[ANA, [], 1]]);
    unmount();
    resetKeptTextsForTest();
    setOffers({ turn: ANA, texts: [] });
  }
});

it("is over where the form hears only after it went that it was sent, and is kept again once it is another text", () => {
  const { rerender, unmount } = render(<Field text="sent" />);
  rescueAllKeptDrafts();
  act(() => kept.settle());
  rerender(<Field text="sent" />);
  rescueAllKeptDrafts();
  expect(told()).toEqual([[ANA, [], 1]]);
  rerender(<Field text="sent, and more" />);
  rescueAllKeptDrafts();
  expect(told()).toEqual([[ANA, ["sent, and more"], 1]]);
  unmount();
  expect(offers()).toEqual(["sent, and more"]);
  act(() => kept.settle());
  expect(offers()).toEqual([]);
  expect(told()).toEqual([[ANA, [], 2]]);
});

it("waits with the others where its form goes in any other way, if it was asked for", () => {
  const first = render(<Field text="never asked for" />);
  first.unmount();
  expect(told()).toEqual([]);
  const { unmount } = render(<Field text="typed" />);
  rescueAllKeptDrafts();
  expect(offers()).toEqual([]);
  unmount();
  expect(offers()).toEqual(["typed"]);
});

it("comes back into its form after a link led away, also where React draws it twice", () => {
  const { rerender } = render(<Field text="typed" />);
  act(() => leaveKeepingDrafts(() => rerender(<p>elsewhere</p>)));
  expect(told()).toEqual([[ANA, ["typed"], 0]]);
  const [{ id }] = untold()[0].texts;
  const drawn = (text: string) => (
    <StrictMode>
      <Field text={text} />
    </StrictMode>
  );
  rerender(drawn(""));
  expect(putBack).toHaveBeenCalledWith("typed");
  rerender(drawn("typed on"));
  rescueAllKeptDrafts();
  expect(untold()[0].texts).toMatchObject([{ id, text: "typed on" }]);
});

it("is told by nobody where its words go on elsewhere in the page", () => {
  const { rerender } = render(<Field text="typed" goesOn />);
  rescueAllKeptDrafts();
  act(() => leaveKeepingDrafts(() => rerender(<p>elsewhere</p>)));
  expect(told()).toEqual([[ANA, [], 1]]);
  // But not where another person is here by now: nobody goes on with it for them.
  rerender(<Field text="Ana's" goesOn />);
  act(() => setOffers({ turn: BO, texts: [], resetEditors: true }));
  rerender(<p>elsewhere</p>);
  expect(told().find(([turn]) => turn === ANA)).toEqual([ANA, ["Ana's"], 1]);
  expect(offers()).toEqual([]);
});

it("stays whole where a form has several, and ends with a form that says so", () => {
  let over = { current: false };
  function Form({ texts }: { texts: Record<string, string | null> }) {
    const isOver = useRef(false);
    over = isOver;
    return Object.entries(texts).map(([of, text]) => (
      <KeepsText key={of} of={of} name={of} text={text} isOver={isOver} />
    ));
  }
  const { rerender } = render(<Form texts={{ a: "one", b: "two" }} />);
  rescueAllKeptDrafts();
  expect(told()).toEqual([[ANA, ["one", "two"], 0]]);
  rerender(<Form texts={{ a: null, b: "two" }} />);
  expect(told()).toEqual([[ANA, ["two"], 1]]);
  over.current = true;
  rerender(<p>gone</p>);
  expect(told()).toEqual([[ANA, [], 2]]);
});

it("is of whoever typed it, though they are known only later", () => {
  resetKeptTextsForTest();
  const { rerender } = render(<Field text="" />);
  rerender(<Field text="typed early" />);
  act(() => setOffers({ turn: BO, texts: [] }));
  expect(offers()).toEqual([]);
  expect(told()).toEqual([[0, ["typed early"], 0]]);
});
