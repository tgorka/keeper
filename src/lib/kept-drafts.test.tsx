import { act, render, screen } from "@testing-library/react";
import { type FocusEvent, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import {
  discardDraft,
  keepDraft,
  leaveKeepingDrafts,
  purgeDrafts,
  settleDraft,
  takeDraft,
  useKeptDraft,
} from "./kept-drafts";
import { HeldWords, resetKeptTextsForTest, setOffers, untold } from "./kept-texts";

let show: (shown: boolean) => void;
function Editor({ name, always, device, onBlur }: Parameters<typeof Page>[0]) {
  const [text, setText] = useState("");
  useKeptDraft(() => (text === "" ? null : { key: name, text, device }), always);
  return (
    <input
      aria-label={name}
      value={text}
      onBlur={onBlur}
      onChange={(e) => setText(e.target.value)}
    />
  );
}
function Page(props: {
  name: string;
  always?: boolean;
  device?: boolean;
  onBlur?: (event: FocusEvent) => void;
}) {
  const [shown, setShown] = useState(true);
  show = setShown;
  return shown ? <Editor {...props} /> : null;
}
async function typed(name: string, text: string) {
  const field = screen.getByRole("textbox", { name });
  const { fireEvent } = await import("@testing-library/react");
  field.focus();
  fireEvent.change(field, { target: { value: text } });
}
const leave = () => act(() => leaveKeepingDrafts(() => show(false)));
const later = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("unsaved text", () => {
  it("is kept when the person is taken elsewhere, and given back once", async () => {
    render(<Page name="a" />);
    await typed("a", "Renewals slipped");
    leave();
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(takeDraft("b")).toBeNull();
    expect(takeDraft("a")?.text).toBe("Renewals slipped");
    await later();
    expect(takeDraft("a")).toBeNull();
  });

  it("is not kept when the editor goes any other way, unless it asks to", async () => {
    render(<Page name="closed" />);
    await typed("closed", "never mind");
    act(() => show(false));
    expect(takeDraft("closed")).toBeNull();
    render(<Page name="stubborn" always />);
    await typed("stubborn", "but this");
    act(() => show(false));
    expect(takeDraft("stubborn")?.text).toBe("but this");
  });

  it("is not kept once its owned value was settled, and a newer opening's draft stays", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const firstWords = new HeldWords("recording", "s1", () => "Recording note");
    const first = keepDraft(
      { key: "saved", kind: "note", text: "one", device: true },
      firstWords,
      1,
    );
    // Persisted immediately on same-turn unmount/keep so a kill does not lose it (Blocker 7).
    expect(untold()).toMatchObject([{ turn: 3, texts: [{ text: "one" }] }]);
    // A second opening replaces the key; settling the first opening must NOT delete the second.
    const secondWords = new HeldWords("recording", "s1", () => "Recording note");
    const second = keepDraft(
      { key: "saved", kind: "note", text: "one", device: true },
      secondWords,
      1,
    );
    settleDraft(firstWords, 1);
    expect(takeDraft("saved")).toBe(second);
    discardDraft(second);
    expect(takeDraft("saved")).toBeNull();
    expect(first.turn).toBe(3);
  });

  it("keeps a replacement handed back before the first take finishes", async () => {
    keepDraft({ key: "same", text: "first" });
    expect(takeDraft("same")?.text).toBe("first");
    keepDraft({ key: "same", text: "new" });
    await later();
    expect(takeDraft("same")?.text).toBe("new");
  });

  it("goes with the account and the drive it belongs to; this device's own stays", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const fileWords = new HeldWords("file:v1", "a.md", () => "a.md");
    keepDraft({ key: "file-key", kind: "file", text: "file draft", name: "a.md" }, fileWords, 1);
    render(<Page name="theirs" />);
    await typed("theirs", "of a drive");
    leave();
    render(<Page name="here" device />);
    await typed("here", "of this device");
    leave();
    purgeDrafts();
    expect(takeDraft("theirs")).toBeNull();
    expect(takeDraft("file-key")).toBeNull();
    expect(untold()).toMatchObject([{ turn: 3, loose: [expect.any(String)] }]);
    expect(takeDraft("here")?.text).toBe("of this device");
  });

  it("tells the field it leaves, while it is still there: what saves on blur saves", async () => {
    const onBlur = vi.fn((event: FocusEvent) => expect(event.target.isConnected).toBe(true));
    render(<Page name="blurred" onBlur={onBlur} />);
    await typed("blurred", "x");
    leave();
    expect(onBlur).toHaveBeenCalledTimes(1);
  });
});
