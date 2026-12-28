/** One text of a form: which value has it, and when it is over. What an editor makes of it: `src/test/editors-answer.test.tsx`. */
import { act, cleanup, render } from "@testing-library/react";
import { StrictMode } from "react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  GivenUp,
  KeepsText,
  type KeptField,
  type TypedText,
  useKeptField,
} from "@/hooks/use-kept-field";
import { resetDraftWritesForTest, writeAllNow } from "@/lib/draft-writes";
import { anyWords, followTyping, handOver } from "@/lib/hand-over";
import { nameAccount } from "@/lib/kept-accounts";
import { accountLeft, resetKeptBetweenForTest, wasSent } from "@/lib/kept-between";
import { leaveKeepingDrafts, overtaken, rescueAllKeptDrafts, turnIsOver } from "@/lib/kept-drafts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";

vi.mock("sonner", () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }),
}));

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
  resetKeptBetweenForTest();
  putBack.mockClear();
  vi.mocked(toast.info).mockClear();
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

it("waits with the others where its form goes in any other way, as it was typed last", () => {
  const { rerender, unmount } = render(<Field text="typed" />);
  handOver();
  expect(offers()).toEqual([]);
  rerender(<Field text="typed on" />);
  unmount();
  expect(offers()).toEqual(["typed on"]);
  render(<Field text="was" base="was" />).unmount();
  expect(offers()).toEqual(["typed on"]);
});

it("says at each change that there is something to hand over, and writes nothing itself", () => {
  const heard = vi.fn();
  const stop = followTyping(heard);
  const { rerender, unmount } = render(<Field text="was" base="was" />);
  expect([heard.mock.calls.length, anyWords()]).toEqual([0, false]);
  rerender(<Field text="was, a" base="was" />);
  rerender(<Field text="was, ab" base="was" />);
  rerender(<Field text="was, ab" base="was" />);
  expect([heard.mock.calls.length, anyWords()]).toEqual([2, true]);
  expect(told()).toEqual([]);
  rerender(<Field text="was" base="was" />);
  expect([heard.mock.calls.length, anyWords()]).toEqual([2, false]);
  unmount();
  stop();
});

it("is nothing to keep where it is blanks alone, but for a text that was emptied", () => {
  const { rerender, unmount } = render(<Field text="a" />);
  handOver();
  rerender(<Field text="  " />);
  expect(told()).toEqual([[ANA, [], 1]]);
  unmount();
  expect(offers()).toEqual([]);
  render(<Field text="" base="was" />).unmount();
  expect(offers()).toEqual([""]);
});

it("is not handed over again once it was settled, though it stands in the field still", () => {
  render(<Field text="sent" />);
  handOver();
  act(() => kept.settle());
  // Before React draws the form anew, or takes it down.
  handOver();
  expect(told()).toEqual([[ANA, [], 1]]);
  cleanup();
  handOver();
  expect(told()).toEqual([[ANA, [], 1]]);
  expect(offers()).toEqual([]);
});

it("ends what a save was asked for, also where the field is of something else by then", () => {
  const { rerender } = render(<Field of="first" text="saved" />);
  const { settle } = kept;
  handOver();
  rerender(<Field of="second" text="typed" />);
  expect(offers()).toEqual(["saved"]);
  act(settle);
  expect(offers()).toEqual([]);
  handOver();
  expect(told()).toEqual([[ANA, ["typed"], 1]]);
});

it("goes along where the person chooses in the form what it belongs to, and comes back there alone", () => {
  const drawn = (of: string, text: string) => <Field of={of} text={text} goesAlong />;
  const { rerender } = render(drawn("harbor", "typed"));
  handOver();
  const [{ id }] = untold()[0].texts;
  rerender(drawn("wharf", "typed"));
  rerender(drawn("wharf", "typed on"));
  handOver();
  expect(untold()[0].texts).toMatchObject([{ id, entryId: "wharf", text: "typed on" }]);
  expect(offers()).toEqual([]);
  act(() => leaveKeepingDrafts(() => rerender(<p>elsewhere</p>)));
  rerender(drawn("harbor", ""));
  expect(putBack).not.toHaveBeenCalled();
  rerender(<p>elsewhere</p>);
  rerender(drawn("wharf", ""));
  expect(putBack).toHaveBeenCalledExactlyOnceWith("typed on");
});

it("is told anew for another account, though it is the same text of the same thing", () => {
  nameAccount("01A", "@ana:h");
  nameAccount("01B", "@bo:h");
  const { rerender } = render(<Field text="typed" account="01A" />);
  handOver();
  const [{ id, version, nodeId }] = untold()[0].texts;
  expect(nodeId).toBe("matrix:@ana:h");
  rerender(<Field text="typed" account="01B" />);
  handOver();
  expect(untold()[0].texts).toMatchObject([{ id, version: version + 1, nodeId: "matrix:@bo:h" }]);
});

describe("where somebody changed meanwhile what it was typed over", () => {
  const elsewhere = <p>elsewhere</p>;
  const comesTo = (base: string | null, typed = "typed") => {
    const all = render(<Field text={typed} base="was" />);
    act(() => leaveKeepingDrafts(() => all.rerender(elsewhere)));
    all.rerender(<Field text={base} base={base} />);
    return all;
  };

  it("does not come back over the newer text: it waits with the others, and the person is told", () => {
    comesTo("newer");
    expect(putBack).not.toHaveBeenCalled();
    expect(offers()).toEqual(["typed"]);
    expect(toast.info).toHaveBeenCalledExactlyOnceWith(overtaken("A form"), expect.anything());
  });

  it("comes back where nobody did, once that is known", () => {
    const { rerender } = comesTo(null);
    expect(putBack).not.toHaveBeenCalled();
    rerender(<Field text="was" base="was" />);
    expect(putBack).toHaveBeenCalledExactlyOnceWith("typed");
    expect([offers(), vi.mocked(toast.info).mock.calls]).toEqual([[], []]);
  });

  it("is over where what stands there now is just what was typed", () => {
    comesTo("typed");
    expect(putBack).not.toHaveBeenCalled();
    expect(told()).toEqual([[ANA, [], 1]]);
    expect(toast.info).not.toHaveBeenCalled();
  });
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

describe("an editor that comes back", () => {
  const drawn = (text: string) => (
    <StrictMode>
      <Field text={text} comesBack account="01A" />
    </StrictMode>
  );
  const elsewhere = <p>elsewhere</p>;

  it("goes on with the one text it had, on the disk and in this page", async () => {
    const { rerender } = render(drawn("typed"));
    rescueAllKeptDrafts();
    const [{ id }] = untold()[0].texts;
    rerender(drawn("typed on"));
    act(() => leaveKeepingDrafts(() => rerender(elsewhere)));
    // Its copy stays while nobody shows it, offered to nobody, and what is newer is asked for as well.
    expect(told()).toEqual([[ANA, ["typed"], 0]]);
    await writeAllNow("quit");
    expect(untold()[0].texts).toMatchObject([{ id, text: "typed on" }]);
    expect(offers()).toEqual([]);
    rerender(drawn(""));
    rerender(drawn("typed on"));
    rerender(drawn("typed on, and sent"));
    rescueAllKeptDrafts();
    expect(untold()[0].texts).toMatchObject([{ id, text: "typed on, and sent" }]);
    rerender(drawn(""));
    expect(told()).toEqual([[ANA, [], 1]]);
  });

  it("is over where it was sent after the editor had gone", async () => {
    const { rerender } = render(drawn("typed"));
    rerender(elsewhere);
    await writeAllNow("quit");
    expect(told()).toEqual([[ANA, ["typed"], 0]]);
    act(() => wasSent("form"));
    expect(told()).toEqual([[ANA, [], 1]]);
  });

  it("does not come back for the next person, nor after its account signed out", async () => {
    const { rerender } = render(drawn("Ana's"));
    rerender(elsewhere);
    act(() => setOffers({ turn: BO, texts: [], resetEditors: true }));
    expect(offers()).toEqual([]);
    rerender(drawn(""));
    rerender(drawn("Bo's"));
    rescueAllKeptDrafts();
    expect(told()).toEqual([
      [ANA, ["Ana's"], 0],
      [BO, ["Bo's"], 0],
    ]);
    act(() => accountLeft("01A"));
    rerender(elsewhere);
    expect(offers()).toEqual(["Bo's"]);
  });

  it("begins anew for the next person where it is open as they come", () => {
    const { rerender } = render(<div key={ANA}>{drawn("Ana's")}</div>);
    act(() => setOffers({ turn: BO, texts: [], resetEditors: true }));
    rerender(<div key={BO}>{drawn("")}</div>);
    rerender(<div key={BO}>{drawn("Bo's")}</div>);
    rescueAllKeptDrafts();
    expect(told()).toEqual([
      [ANA, ["Ana's"], 0],
      [BO, ["Bo's"], 0],
    ]);
  });
});

it("stays whole where a form has several, and ends with a form that was given up", () => {
  const isGivenUp = { current: false };
  const drawn = (texts: Record<string, string | null>) => (
    <GivenUp value={isGivenUp}>
      {Object.entries(texts).map(([of, text]) => (
        <KeepsText key={of} of={of} name={of} text={text} />
      ))}
    </GivenUp>
  );
  const { rerender } = render(drawn({ a: "one", b: "two" }));
  rescueAllKeptDrafts();
  expect(told()).toEqual([[ANA, ["one", "two"], 0]]);
  rerender(drawn({ a: null, b: "two" }));
  expect(told()).toEqual([[ANA, ["two"], 1]]);
  isGivenUp.current = true;
  rerender(<p>gone</p>);
  expect(told()).toEqual([[ANA, [], 2]]);
  // A form that is opened again was not given up yet.
  render(drawn({ a: "" }));
  expect(isGivenUp.current).toBe(false);
});

it("is of whoever typed it, though they are known only later", () => {
  resetKeptTextsForTest();
  const { rerender } = render(<Field text="" />);
  rerender(<Field text="typed early" />);
  act(() => setOffers({ turn: BO, texts: [] }));
  expect(offers()).toEqual([]);
  expect(told()).toEqual([[0, ["typed early"], 0]]);
});
