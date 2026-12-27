import { act, render, screen } from "@testing-library/react";
import { type FocusEvent, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import {
  discardDraft,
  keepDraft,
  leaveKeepingDrafts,
  purgeDrafts,
  rescueAllKeptDrafts,
  settleDraft,
  takeDraft,
  useKeptDraft,
} from "./kept-drafts";
import {
  HeldWords,
  keptTextsStore,
  resetKeptTextsForTest,
  setOffers,
  UNKNOWN,
  untold,
} from "./kept-texts";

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
    expect(untold()[0]?.loose).toHaveLength(2);
    expect(takeDraft("here")?.text).toBe("of this device");
  });

  it("tells the field it leaves, while it is still there: what saves on blur saves", async () => {
    const onBlur = vi.fn((event: FocusEvent) => expect(event.target.isConnected).toBe(true));
    render(<Page name="blurred" onBlur={onBlur} />);
    await typed("blurred", "x");
    leave();
    expect(onBlur).toHaveBeenCalledTimes(1);
  });
  it("handles nested leaveKeepingDrafts calls without dropping drafts or nesting flushSync", async () => {
    render(<Page name="nested" />);
    await typed("nested", "kept across outer and room door");
    act(() =>
      leaveKeepingDrafts(() => {
        leaveKeepingDrafts(() => show(false));
      }),
    );
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(takeDraft("nested")?.text).toBe("kept across outer and room door");
  });

  it("reserves a taken draft synchronously for one opening while still allowing same-opening replay (B7c)", async () => {
    keepDraft({ key: "shared", text: "once" });
    const openingA = {};
    const openingB = {};
    // First opening reserves it; same-opening StrictMode replay gets it again, while a second
    // concurrent opening in the same tick receives null instead of sharing the mutable HeldWords.
    const taken = takeDraft("shared", openingA);
    expect(taken?.text).toBe("once");
    expect(takeDraft("shared", openingA)).toBe(taken);
    expect(takeDraft("shared", openingB)).toBeNull();
    await later();
    expect(takeDraft("shared", openingA)).toBeNull();
  });

  it("locks a mounted editor's turn synchronously on bind() before open resolves (B2)", () => {
    resetKeptTextsForTest();
    expect(keptTextsStore.getState().turn).toBeNull();
    const initialEditors = keptTextsStore.getState().editors;
    let draftText = "";
    function PreAnswerEditor() {
      const bind = useKeptDraft(() =>
        draftText === "" ? null : { key: "pre-open-bound", kind: "session", text: draftText },
      );
      return (
        <input
          aria-label="pre-open"
          onChange={(e) => {
            draftText = e.target.value;
            if (draftText !== "") bind();
          }}
        />
      );
    }
    const mounted = render(<PreAnswerEditor />);
    const input = screen.getByRole("textbox", { name: "pre-open" });
    act(() => {
      input.focus();
    });
    // Type before initial open resolves (`setOffers` without `resetEditors`).
    act(() => {
      draftText = "typed early";
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // Trigger React onChange via fireEvent so bind() runs synchronously.
    return import("@testing-library/react").then(({ fireEvent }) => {
      fireEvent.change(input, { target: { value: "typed early" } });
      setOffers({ turn: 99, texts: [] });
      expect(keptTextsStore.getState().editors).toBe(initialEditors + 1);
      // Pre-answer session draft MUST survive under UNKNOWN and never land under turn 99!
      expect(untold().find((u) => u.turn === UNKNOWN)?.texts).toContainEqual(
        expect.objectContaining({ text: "typed early" }),
      );
      expect(untold().filter((u) => u.turn === 99)).toEqual([]);
      act(() => leaveKeepingDrafts(() => mounted.unmount()));
      expect(takeDraft("pre-open-bound")).toBeNull();
    });
  });

  it("loosens a displaced independent holder when two dirty editors share a key on leaveKeepingDrafts (Important #4)", () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const wordsOne = new HeldWords("file:p1", "dup.txt", () => "dup.txt");
    const wordsTwo = new HeldWords("file:p1", "dup.txt", () => "dup.txt");
    wordsOne.rescue("from first editor", 1, true, "base");
    wordsTwo.rescue("from second editor", 1, true, "base");
    const firstId = untold()[0].texts.find((t) => t.text === "from first editor")?.id;
    expect(firstId).toBeDefined();

    let hide = () => {};
    function TwoEditors() {
      const [visible, setVisible] = useState(true);
      hide = () => setVisible(false);
      return visible ? (
        <>
          <DirtyFile words={wordsOne} text="from first editor" />
          <DirtyFile words={wordsTwo} text="from second editor" />
        </>
      ) : null;
    }
    function DirtyFile({ words, text }: { words: HeldWords; text: string }) {
      useKeptDraft(() => ({
        key: "same-file-key",
        kind: "file",
        text,
        base: "base",
        name: "dup.txt",
        words,
        version: 1,
      }));
      return null;
    }

    render(<TwoEditors />);
    act(() => leaveKeepingDrafts(hide));

    // Displaced first holder MUST be loosened (offered for recovery, never orphaned in inEditors),
    // while the second holder stays in `kept` for takeDraft.
    expect(untold()[0]?.loose).toContain(firstId);
    expect(keptTextsStore.getState().offers).toContainEqual(
      expect.objectContaining({ id: firstId, text: "from first editor" }),
    );
    expect(takeDraft("same-file-key")?.text).toBe("from second editor");
  });

  it("snapshots mounted dirty session/node drafts on rescueAllKeptDrafts across edits without dropping old-turn drafts on unmount", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    let draftText = "first session words";
    function LiveSessionDraft() {
      useKeptDraft(() =>
        draftText === ""
          ? null
          : {
              key: "sess-1",
              kind: "session",
              text: draftText,
              name: "Agent session: Planning",
            },
      );
      return null;
    }

    const view = render(<LiveSessionDraft />);
    rescueAllKeptDrafts();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [
          expect.objectContaining({
            name: "Agent session: Planning",
            text: "first session words",
            version: 1,
          }),
        ],
      },
    ]);

    // Typing again and locking a second time advances the version so newer words are rescued.
    draftText = "updated session words";
    rescueAllKeptDrafts();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [expect.objectContaining({ text: "updated session words", version: 2 })],
      },
    ]);

    // Turn switch + unmount must preserve turn 3's rescued draft instead of ending it.
    setOffers({ turn: 4, texts: [] });
    view.unmount();
    expect(untold().find((u) => u.turn === 3)?.texts).toContainEqual(
      expect.objectContaining({ text: "updated session words", version: 2 }),
    );
  });

  it("never calls saved() on normal unmount or transient null (sending/busy); only explicit settleDraft ends it (Bloker 6)", () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    let sending = false;
    const words = new HeldWords("session", "sess-sending", () => "Agent session: Sending");
    function SendingSession() {
      useKeptDraft(() =>
        sending
          ? null
          : {
              key: "sess-sending",
              kind: "session",
              text: "wait for send confirmation",
              name: "Agent session: Sending",
              words,
              version: 1,
            },
      );
      return null;
    }

    const view = render(<SendingSession />);
    // Lock rescues the draft.
    rescueAllKeptDrafts();
    expect(untold()[0]?.texts).toContainEqual(
      expect.objectContaining({ text: "wait for send confirmation", version: 1 }),
    );

    // Send starts (`sending = true` -> latest() returns null); a second rescue must NOT delete it!
    sending = true;
    rescueAllKeptDrafts();
    expect(untold()[0]?.ended ?? []).toEqual([]);
    expect(untold()[0]?.texts).toContainEqual(
      expect.objectContaining({ text: "wait for send confirmation", version: 1 }),
    );

    // Normal unmount without confirmed send must NOT call saved() either.
    view.unmount();
    expect(untold()[0]?.ended ?? []).toEqual([]);
    expect(untold()[0]?.texts).toContainEqual(
      expect.objectContaining({ text: "wait for send confirmation", version: 1 }),
    );

    // Explicit settleDraft after confirmed send cleanly ends the rescued draft.
    settleDraft(words, 1);
    expect(untold()[0]?.texts ?? []).toEqual([]);
    expect(untold()[0]?.ended).toEqual([expect.objectContaining({ version: 1 })]);
  });
});
