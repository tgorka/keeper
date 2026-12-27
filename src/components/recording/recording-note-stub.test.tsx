import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Mock the typed IPC client so the surface never touches Tauri.
vi.mock("@/lib/ipc/client", () => ({
  recordingNoteStub: vi.fn(),
  recordingNoteStubSave: vi.fn(),
  recordingNoteStubDismiss: vi.fn(),
}));

import {
  NOTE_STUB_BODY_TESTID,
  NOTE_STUB_CHANGED,
  NOTE_STUB_FAULT_TESTID,
  NOTE_STUB_HINT,
  NOTE_STUB_HINT_TESTID,
  NOTE_STUB_KEPT_TESTID,
  NOTE_STUB_SAVE_MINE,
  NOTE_STUB_SAVED,
  NOTE_STUB_TAKE_THEIRS,
  RecordingNoteStub,
} from "@/components/recording/recording-note-stub";
import { writeAllNow } from "@/lib/draft-writes";
import type { RecordingNoteStubVm } from "@/lib/ipc/client";
import {
  recordingNoteStub,
  recordingNoteStubDismiss,
  recordingNoteStubSave,
} from "@/lib/ipc/client";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";

const mockResolve = vi.mocked(recordingNoteStub);
const mockSave = vi.mocked(recordingNoteStubSave);
const mockDismiss = vi.mocked(recordingNoteStubDismiss);

const FOLDER = "/Users/alice/Movies/keeper/2026/2026-08-08 1423 quarterly review";

/** Where a rename moves the session. The stub itself does not move. */
const MOVED_FOLDER = "/Users/alice/Movies/keeper/2026/2026-08-08 1423 retro";

/** The keeper-authored block, verbatim — the em dash is deliberate: it is one
 *  UTF-16 code unit and three UTF-8 bytes, so a split at `bodyOffset` only
 *  lands on the body if the offset really is in code units. */
const FRONT = "---\ntitle: Quarterly review — Q3\nsession: 01JDEVICE-01JSESSION\n---\n";

/** What keeper prefilled the body with. */
const BODY = "# Quarterly review — Q3\n\n";

function stub(p: Partial<RecordingNoteStubVm> = {}): RecordingNoteStubVm {
  const contents = p.contents ?? `${FRONT}${BODY}`;
  return {
    path: p.path ?? "/Users/alice/Movies/keeper/2026/2026-08-08-quarterly-review.md",
    filename: p.filename ?? "2026-08-08-quarterly-review.md",
    contents,
    bodyOffset: p.bodyOffset ?? FRONT.length,
    inVault: p.inVault ?? false,
    sessionId: p.sessionId ?? "01JDEVICE-01JSESSION",
    // Beside the recording the anchor is the session folder's PARENT, so the
    // relative path is the bare filename; in a vault it is anchored on the
    // synced folder (see the vault case below).
    relativePath: p.relativePath ?? "2026-08-08-quarterly-review.md",
  };
}

beforeEach(() => {
  mockResolve.mockReset();
  mockResolve.mockResolvedValue(stub());
  mockSave.mockReset();
  mockSave.mockResolvedValue(undefined);
  mockDismiss.mockReset();
  mockDismiss.mockResolvedValue(true);
});

afterEach(() => {
  vi.clearAllMocks();
});

describe("RecordingNoteStub", () => {
  it("presents the composed body prefilled, with the cursor in it and the frontmatter nowhere", async () => {
    render(<RecordingNoteStub folder={FOLDER} />);

    const field = await screen.findByTestId<HTMLTextAreaElement>(NOTE_STUB_BODY_TESTID);
    expect(mockResolve).toHaveBeenCalledWith(FOLDER);
    // Split at `bodyOffset` in UTF-16 code units: the body, exactly, and not
    // one character of keeper's block.
    expect(field.value).toBe(BODY);
    expect(screen.queryByText(/session:/)).not.toBeInTheDocument();
    expect(screen.queryByText(/^---$/)).not.toBeInTheDocument();

    // UX-DR51: the cursor is IN THE BODY, at the end of what keeper prefilled,
    // so the first keystroke continues the note instead of shoving keeper's own
    // first line down the page.
    //
    // Waited for, not asserted straight after the `findBy`: the field is in the
    // DOM as soon as the stub resolves, and the caret is placed by an effect a
    // tick later. Asserting across that gap passed alone and failed in a loaded
    // full run, which is the worst kind of test — one that is only true when
    // nothing else is happening.
    await waitFor(() => {
      expect(field).toHaveFocus();
      expect(field.selectionStart).toBe(BODY.length);
    });
    expect(screen.getByTestId(NOTE_STUB_HINT_TESTID)).toHaveTextContent(NOTE_STUB_HINT);
  });

  it("deletes an untouched note on the dismiss key, calling dismiss exactly once and writing nothing", async () => {
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.keyDown(field, { key: "Escape" });

    await waitFor(() => expect(mockDismiss).toHaveBeenCalledWith(FOLDER));
    expect(mockDismiss).toHaveBeenCalledTimes(1);
    // An untouched stub is never written first — a save would make it
    // non-identical on disk and Rust would then refuse to delete it.
    expect(mockSave).not.toHaveBeenCalled();
    // Deleted: the surface goes with the file.
    await waitFor(() =>
      expect(screen.queryByTestId(NOTE_STUB_BODY_TESTID)).not.toBeInTheDocument(),
    );
    expect(screen.queryByTestId(NOTE_STUB_KEPT_TESTID)).not.toBeInTheDocument();
  });

  it("saves the typed words BEFORE dismissing, so the dismiss key cannot discard them", async () => {
    // Rust deletes only a file still byte-identical to what keeper composed.
    // Words that never reached disk would therefore be deleted with it.
    mockDismiss.mockResolvedValue(false);
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Renewals slipped a quarter.` } });
    fireEvent.keyDown(field, { key: "Escape" });

    // The whole file, with keeper's block returned byte-identical: the user can
    // never damage the frontmatter AC1's round-trip depends on.
    await waitFor(() =>
      expect(mockSave).toHaveBeenCalledWith(FOLDER, `${FRONT}${BODY}Renewals slipped a quarter.`),
    );
    expect(mockSave).toHaveBeenCalledTimes(1);
    expect(mockDismiss).toHaveBeenCalledTimes(1);
    // Rust kept it, and the card says so rather than going quiet. The path is
    // the fixture's own `relativePath` — the beside-the-folder case, whose stub
    // is a bare filename; the vault case asserts its `recordings/` prefix below.
    await waitFor(() => expect(screen.getByTestId(NOTE_STUB_KEPT_TESTID)).toBeInTheDocument());
    expect(screen.getByTestId(NOTE_STUB_KEPT_TESTID)).toHaveTextContent(
      "Kept beside the recording as 2026-08-08-quarterly-review.md",
    );
  });

  describe("when the person is taken to another view", () => {
    const words = `${BODY}Renewals slipped a quarter.`;
    /** The note with `words` typed, the caret still in it. */
    const typed = async () => {
      const card = render(<RecordingNoteStub folder={FOLDER} />);
      const field = await screen.findByTestId<HTMLTextAreaElement>(NOTE_STUB_BODY_TESTID);
      await waitFor(() => expect(field).toHaveFocus());
      fireEvent.change(field, { target: { value: words } });
      return card;
    };
    const back = async (folder = FOLDER) => {
      const card = render(<RecordingNoteStub folder={folder} />);
      const field = await screen.findByTestId<HTMLTextAreaElement>(NOTE_STUB_BODY_TESTID);
      return { ...card, field };
    };

    it("saves the words on the way, as a blur does", async () => {
      leaveKeepingDrafts((await typed()).unmount);
      expect(mockSave).toHaveBeenCalledWith(FOLDER, `${FRONT}${words}`);
      // Saved, so the file on disk is what the person comes back to.
      await waitFor(() => expect(mockSave.mock.settledResults).toHaveLength(1));
      const { field } = await back();
      expect(field.value).toBe(BODY);
    });

    it("has the same draft when they come back, where nothing could save it", async () => {
      mockSave.mockRejectedValue({ code: "notesWriteFailed", message: "Read-only." });
      leaveKeepingDrafts((await typed()).unmount);

      // Another recording's note is its own; this one's is found though a rename moved the folder.
      mockResolve.mockResolvedValue(stub({ sessionId: "01JDEVICE-01JOTHER" }));
      const other = await back("/Users/alice/Movies/keeper/2026/another");
      expect(other.field.value).toBe(BODY);
      other.unmount();
      mockResolve.mockResolvedValue(stub());
      mockSave.mockResolvedValue(undefined);
      const { field, unmount } = await back(MOVED_FOLDER);
      expect(field.value).toBe(words);

      // Unsaved still, so leaving the field saves it; then nothing is kept.
      fireEvent.blur(field);
      await waitFor(() =>
        expect(mockSave).toHaveBeenLastCalledWith(MOVED_FOLDER, `${FRONT}${words}`),
      );
      await waitFor(() =>
        expect(screen.getByTestId(NOTE_STUB_HINT_TESTID)).toHaveTextContent(NOTE_STUB_SAVED),
      );
      unmount();
      expect((await back()).field.value).toBe(BODY);
    });

    describe("and the note was changed elsewhere meanwhile", () => {
      const theirs = `${BODY}Someone wrote this since.`;
      const refused = { code: "notesWriteFailed", message: "Read-only." };
      /** Back at the card, the draft of a failed save over a newer note. */
      const conflicted = async () => {
        mockSave.mockRejectedValueOnce(refused);
        leaveKeepingDrafts((await typed()).unmount);
        await waitFor(() => expect(mockSave).toHaveBeenCalledTimes(1));
        mockSave.mockClear();
        mockResolve.mockResolvedValue(stub({ contents: `${FRONT}${theirs}` }));
        return back();
      };
      const said = () => screen.queryByText(NOTE_STUB_CHANGED);

      it("shows the draft and says so, and no blur, key or second jump writes it", async () => {
        const { field, unmount } = await conflicted();
        expect(field.value).toBe(words);
        expect(said()).toBeInTheDocument();
        fireEvent.change(field, { target: { value: `${words} More.` } });
        fireEvent.blur(field);
        fireEvent.keyDown(field, { key: "Escape" });
        leaveKeepingDrafts(unmount);
        const again = await back();
        expect(again.field.value).toBe(`${words} More.`);
        expect(said()).toBeInTheDocument();
        fireEvent.blur(again.field);
        expect(mockSave).not.toHaveBeenCalled();
        expect(mockDismiss).not.toHaveBeenCalled();
        fireEvent.click(screen.getByRole("button", { name: NOTE_STUB_TAKE_THEIRS }));
      });

      it("saves the person's text over it when they say so", async () => {
        const { field } = await conflicted();
        fireEvent.click(screen.getByRole("button", { name: NOTE_STUB_SAVE_MINE }));
        await waitFor(() => expect(mockSave).toHaveBeenCalledWith(FOLDER, `${FRONT}${words}`));
        await waitFor(() => expect(said()).toBeNull());
        expect(field.value).toBe(words);
        expect(mockSave).toHaveBeenCalledTimes(1);
      });

      it("takes the newer note when they say so, and keeps nothing", async () => {
        const { field, unmount } = await conflicted();
        fireEvent.click(screen.getByRole("button", { name: NOTE_STUB_TAKE_THEIRS }));
        expect(field.value).toBe(theirs);
        expect(said()).toBeNull();
        fireEvent.blur(field);
        leaveKeepingDrafts(unmount);
        expect(mockSave).not.toHaveBeenCalled();
        expect((await back()).field.value).toBe(theirs);
      });
    });

    it.each([
      "landed",
      "failed",
    ])("leaves another recording's note alone when a save of the one before %s late", async (how) => {
      // B's own draft, kept over a note that changed since: its warning must stand.
      const B = "/Users/alice/Movies/keeper/2026/another";
      const other = (body: string) =>
        stub({ sessionId: "01JDEVICE-01JOTHER", contents: `${FRONT}${body}` });
      mockResolve.mockResolvedValue(other(BODY));
      mockSave.mockRejectedValueOnce({ code: "notesWriteFailed", message: "Read-only." });
      const left = await back(B);
      fireEvent.change(left.field, { target: { value: `${BODY}Mine.` } });
      leaveKeepingDrafts(left.unmount);
      await waitFor(() => expect(mockSave).toHaveBeenCalledTimes(1));

      const notes: Record<string, RecordingNoteStubVm> = {
        [FOLDER]: stub(),
        [B]: other(`${BODY}Theirs.`),
      };
      mockResolve.mockImplementation(async (folder) => notes[folder] ?? null);
      const { rerender, field } = await back();
      let settle = () => {};
      mockSave.mockReturnValueOnce(
        new Promise((resolve, reject) => {
          settle = () => (how === "landed" ? resolve() : reject({ code: "x", message: "Late." }));
        }),
      );
      fireEvent.change(field, { target: { value: words } });
      fireEvent.blur(field);
      rerender(<RecordingNoteStub folder={B} />);
      await screen.findByText(NOTE_STUB_CHANGED);
      mockSave.mockClear();
      await act(async () => settle());

      expect(field.value).toBe(`${BODY}Mine.`);
      expect(screen.getByText(NOTE_STUB_CHANGED)).toBeInTheDocument();
      expect(screen.queryByText("Late.")).toBeNull();
      expect(screen.queryByText(NOTE_STUB_SAVED)).toBeNull();
      fireEvent.blur(field);
      expect(mockSave).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: NOTE_STUB_TAKE_THEIRS }));
      expect(field.value).toBe(`${BODY}Theirs.`);
    });

    it("writes one note once at a time, also there and back again", async () => {
      const { rerender, field } = await back();
      let written = () => {};
      mockSave.mockReturnValueOnce(
        new Promise<void>((resolve) => {
          written = resolve;
        }),
      );
      fireEvent.change(field, { target: { value: words } });
      fireEvent.blur(field);
      mockResolve.mockResolvedValueOnce(stub({ sessionId: "01JDEVICE-01JOTHER" }));
      rerender(<RecordingNoteStub folder="/Users/alice/Movies/keeper/2026/another" />);
      await waitFor(() => expect(field.value).toBe(BODY));
      rerender(<RecordingNoteStub folder={FOLDER} />);
      await waitFor(() => expect(field.value).toBe(words));

      // The older write is still on its way: a newer one could be overtaken by it.
      const newer = `${words} And more.`;
      fireEvent.change(field, { target: { value: newer } });
      fireEvent.blur(field);
      expect(mockSave).toHaveBeenCalledTimes(1);
      await act(async () => written());
      expect(field.value).toBe(newer);
      fireEvent.blur(field);
      await waitFor(() => expect(mockSave).toHaveBeenLastCalledWith(FOLDER, `${FRONT}${newer}`));
    });

    it("can save another recording's note while a save of the one before hangs", async () => {
      const B = "/Users/alice/Movies/keeper/2026/another";
      const { rerender, field } = await back();
      mockSave.mockReturnValueOnce(new Promise(() => {}));
      fireEvent.change(field, { target: { value: words } });
      fireEvent.blur(field);
      mockResolve.mockResolvedValue(stub({ sessionId: "01JDEVICE-01JOTHER" }));
      rerender(<RecordingNoteStub folder={B} />);
      await waitFor(() => expect(field.value).toBe(BODY));
      fireEvent.change(field, { target: { value: `${BODY}Of the other.` } });
      fireEvent.blur(field);
      await waitFor(() =>
        expect(mockSave).toHaveBeenLastCalledWith(B, `${FRONT}${BODY}Of the other.`),
      );
      await waitFor(() =>
        expect(screen.getByTestId(NOTE_STUB_HINT_TESTID)).toHaveTextContent(NOTE_STUB_SAVED),
      );
    });

    describe("and the card asks for another folder's note", () => {
      const NEXT = "/Users/alice/Movies/keeper/2026/2026-08-08 1600 standup";
      const nextBody = "# Standup\n\n";
      /** The card on `folder`, its note not answered yet, and leave taken of the field meanwhile. */
      const asking = async (folder: string) => {
        const card = await typed();
        let land = (_: RecordingNoteStubVm) => {};
        mockResolve.mockReturnValueOnce(
          new Promise((resolve) => {
            land = resolve;
          }),
        );
        card.rerender(<RecordingNoteStub folder={folder} />);
        const field = screen.getByTestId<HTMLTextAreaElement>(NOTE_STUB_BODY_TESTID);
        fireEvent.blur(field);
        fireEvent.keyDown(field, { key: "Escape" });
        expect(mockSave).not.toHaveBeenCalled();
        expect(mockDismiss).not.toHaveBeenCalled();
        return { ...card, field, land };
      };

      it("writes nothing into the next recording's note, and has the words on return", async () => {
        const { field, land, unmount } = await asking(NEXT);
        land(stub({ sessionId: "01JDEVICE-01JOTHER", contents: `${FRONT}${nextBody}` }));
        await waitFor(() => expect(field.value).toBe(nextBody));
        fireEvent.blur(field);
        unmount();
        expect(mockSave).not.toHaveBeenCalled();
        expect((await back()).field.value).toBe(words);
      });

      it("saves the words where a rename moved the recording, once that is known", async () => {
        const { field, land } = await asking(MOVED_FOLDER);
        await act(async () => land(stub()));
        expect(field.value).toBe(words);
        fireEvent.blur(field);
        await waitFor(() =>
          expect(mockSave).toHaveBeenCalledExactlyOnceWith(MOVED_FOLDER, `${FRONT}${words}`),
        );
      });
    });

    it("keeps the draft however the card goes, a blur or none", async () => {
      (await typed()).unmount();
      expect(mockSave).not.toHaveBeenCalled();
      const { field } = await back();
      expect(field.value).toBe(words);
      fireEvent.keyDown(field, { key: "Escape" });
      await waitFor(() => expect(mockDismiss).toHaveBeenCalled());
    });
  });

  it("refuses to dismiss behind a failed save, keeping the words on screen", async () => {
    mockSave.mockRejectedValue({
      code: "notesWriteFailed",
      message: "The volume holding your notes is read-only.",
    });
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Renewals slipped.` } });
    fireEvent.keyDown(field, { key: "Escape" });

    await waitFor(() =>
      expect(screen.getByTestId(NOTE_STUB_FAULT_TESTID)).toHaveTextContent(
        "The volume holding your notes is read-only.",
      ),
    );
    // Dismissing now would delete the pristine file the words were meant to
    // replace — the one unrecoverable move on this surface.
    expect(mockDismiss).not.toHaveBeenCalled();
    expect(screen.getByTestId(NOTE_STUB_BODY_TESTID)).toHaveValue(`${BODY}Renewals slipped.`);
  });

  it("commits a dirty draft on blur, once, and says so", async () => {
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Ship date moved.` } });
    fireEvent.blur(field);

    await waitFor(() =>
      expect(mockSave).toHaveBeenCalledWith(FOLDER, `${FRONT}${BODY}Ship date moved.`),
    );
    await waitFor(() =>
      expect(screen.getByTestId(NOTE_STUB_HINT_TESTID)).toHaveTextContent(NOTE_STUB_SAVED),
    );

    // A second blur on text Rust already has writes nothing.
    fireEvent.blur(field);
    await waitFor(() => expect(mockSave).toHaveBeenCalledTimes(1));
  });

  it("writes nothing when the body was never touched", async () => {
    // Saving an untouched stub would make it non-identical on disk, and Rust
    // would then keep the empty note this story exists to delete.
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.blur(field);
    fireEvent.change(field, { target: { value: BODY } });
    fireEvent.blur(field);

    await waitFor(() => expect(mockResolve).toHaveBeenCalled());
    expect(mockSave).not.toHaveBeenCalled();
  });

  it("is simply absent when no stub could be written", async () => {
    mockResolve.mockResolvedValue(null);
    render(<RecordingNoteStub folder={FOLDER} />);

    await waitFor(() => expect(mockResolve).toHaveBeenCalledWith(FOLDER));
    expect(screen.queryByTestId(NOTE_STUB_BODY_TESTID)).not.toBeInTheDocument();
    expect(screen.queryByTestId(NOTE_STUB_HINT_TESTID)).not.toBeInTheDocument();
  });

  it("treats a failed resolution as absence, never as an error", async () => {
    // The recording finalized. A stub that cannot even be looked up is logged
    // in Rust and silent here — it is never allowed to read as a failure.
    mockResolve.mockRejectedValue({ code: "notesVaultUnknown", message: "No vault configured." });
    render(<RecordingNoteStub folder={FOLDER} />);

    await waitFor(() => expect(mockResolve).toHaveBeenCalledWith(FOLDER));
    expect(screen.queryByTestId(NOTE_STUB_BODY_TESTID)).not.toBeInTheDocument();
    expect(screen.queryByTestId(NOTE_STUB_FAULT_TESTID)).not.toBeInTheDocument();
  });

  it("does not steal the caret from a field the user is already typing in", async () => {
    // The stub arrives a round trip after the card mounts, and the rename field
    // is one click away.
    render(
      <>
        <input data-testid="elsewhere" />
        <RecordingNoteStub folder={FOLDER} />
      </>,
    );
    screen.getByTestId("elsewhere").focus();

    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);
    expect(screen.getByTestId("elsewhere")).toHaveFocus();
    expect(field).not.toHaveFocus();
  });

  it("keeps the user's words when a rename re-resolves the SAME session at its new folder", async () => {
    const { rerender } = render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);
    fireEvent.change(field, { target: { value: `${BODY}Half-typed sentence` } });

    // A rename moves the session folder (Story 40.4); the stub lives in the
    // parent and does not move, so the same note resolves from the new path.
    mockResolve.mockResolvedValue(stub({ contents: `${FRONT}${BODY}` }));
    rerender(<RecordingNoteStub folder={MOVED_FOLDER} />);

    await waitFor(() => expect(mockResolve).toHaveBeenCalledWith(MOVED_FOLDER));
    expect(screen.getByTestId(NOTE_STUB_BODY_TESTID)).toHaveValue(`${BODY}Half-typed sentence`);

    // And the commands follow the session to where it is now.
    fireEvent.keyDown(screen.getByTestId(NOTE_STUB_BODY_TESTID), { key: "Escape" });
    await waitFor(() => expect(mockDismiss).toHaveBeenCalledWith(MOVED_FOLDER));
  });

  it("re-seeds for a DIFFERENT session in the same card slot", async () => {
    const { rerender } = render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);
    fireEvent.change(field, { target: { value: `${BODY}Belongs to the first session` } });

    const NEXT_BODY = "# Standup\n\n";
    mockResolve.mockResolvedValue(
      stub({
        sessionId: "01JDEVICE-01JOTHER",
        contents: `${FRONT}${NEXT_BODY}`,
        filename: "2026-08-08-standup.md",
      }),
    );
    rerender(
      <RecordingNoteStub folder="/Users/alice/Movies/keeper/2026/2026-08-08 1600 standup" />,
    );

    // One session's draft must never be offered as another session's note.
    await waitFor(() => expect(screen.getByTestId(NOTE_STUB_BODY_TESTID)).toHaveValue(NEXT_BODY));
  });

  it("names where a kept note landed beside the recording", async () => {
    mockDismiss.mockResolvedValue(false);
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Kept.` } });
    fireEvent.keyDown(field, { key: "Escape" });

    // A note the user wrote does not vanish silently: the card says where it
    // is, by its RELATIVE path (FR-145 — no absolute path anywhere in 42.4).
    await waitFor(() =>
      expect(screen.getByTestId(NOTE_STUB_KEPT_TESTID)).toHaveTextContent(
        "Kept beside the recording as 2026-08-08-quarterly-review.md",
      ),
    );
  });

  it("names the vault when that is where the note landed", async () => {
    mockDismiss.mockResolvedValue(false);
    // In a vault the note is anchored on the synced folder, in a sibling
    // subtree — never inside the recordings folder, which RecordingsConfig
    // refuses to overlap.
    mockResolve.mockResolvedValue(
      stub({ inVault: true, relativePath: "recordings/2026-08-08-quarterly-review.md" }),
    );
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Kept in the vault.` } });
    fireEvent.keyDown(field, { key: "Escape" });

    await waitFor(() =>
      expect(screen.getByTestId(NOTE_STUB_KEPT_TESTID)).toHaveTextContent(
        "Kept in your notes as recordings/2026-08-08-quarterly-review.md",
      ),
    );
  });

  it("rescues exact failed version on blur failure, settles on success, and flushes on writeAllNow (Blocker 7)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    mockSave.mockRejectedValueOnce({ code: "io", message: "disk full" });
    const { unmount } = render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Meeting action items.` } });
    fireEvent.blur(field);
    await waitFor(() =>
      expect(screen.getByTestId(NOTE_STUB_FAULT_TESTID)).toHaveTextContent("disk full"),
    );
    // Rescued immediately to Rust recovery storage on blur failure!
    expect(untold()).toMatchObject([
      { turn: 3, texts: [expect.objectContaining({ text: `${BODY}Meeting action items.` })] },
    ]);
    const rescuedId = untold()[0].texts[0].id;

    // Quit and lock flushes are rescue-only: never write unfinished notes into the recording file (Q2=A, E01-REQ-23).
    mockSave.mockClear();
    await act(async () => {
      await writeAllNow("lock");
      await writeAllNow("quit");
    });
    expect(mockSave).not.toHaveBeenCalled();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [expect.objectContaining({ id: rescuedId, text: `${BODY}Meeting action items.` })],
      },
    ]);

    // Explicit blur save retries writing to disk and settles the rescued copy on success!
    mockSave.mockResolvedValueOnce(undefined);
    fireEvent.blur(field);
    await waitFor(() =>
      expect(untold()).toMatchObject([{ turn: 3, texts: [], ended: [{ id: rescuedId }] }]),
    );

    // Type new words and unmount in the same turn: immediately persisted to Rust recovery storage!
    fireEvent.change(field, { target: { value: `${BODY}Typed before unmount.` } });
    unmount();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [expect.objectContaining({ text: `${BODY}Typed before unmount.` })],
      },
    ]);
    const unmountedId = untold()[0].texts[0].id;

    // Reopen over a changed note on disk and choose "Take the changed note" -> settles rescued draft!
    mockResolve.mockResolvedValueOnce(stub({ contents: `${FRONT}${BODY}Changed outside.` }));
    render(<RecordingNoteStub folder={FOLDER} />);
    const takeTheirs = await screen.findByRole("button", { name: "Take the changed note" });
    fireEvent.click(takeTheirs);
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [],
        ended: expect.arrayContaining([expect.objectContaining({ id: unmountedId })]),
      },
    ]);
  });

  it("rescues dirty recording note synchronously on writeAllNow before a hung save resolves (B4)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    mockSave.mockReturnValueOnce(new Promise(() => {}));
    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}Hung shutdown note.` } });
    // Invoke writeAllNow WITHOUT awaiting: the hung save must NOT delay synchronous rescue!
    void writeAllNow();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [expect.objectContaining({ text: `${BODY}Hung shutdown note.` })],
      },
    ]);
  });

  it("aborts slow Escape dismissal when v2 arrives and preserves v2 on unmount (B7a)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    let finishSave = () => {};
    let finishDismiss = (_deleted: boolean) => {};
    mockSave.mockImplementationOnce(() => new Promise<void>((done) => (finishSave = done)));
    mockDismiss.mockImplementationOnce(
      () => new Promise<boolean>((done) => (finishDismiss = done)),
    );

    const { unmount } = render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    // Type v1 -> press Escape -> save is in flight.
    fireEvent.change(field, { target: { value: `${BODY}v1` } });
    fireEvent.keyDown(field, { key: "Escape" });
    expect(field).toHaveAttribute("readonly");

    // Concurrent edit v2 arrives while save is still in flight.
    fireEvent.change(field, { target: { value: `${BODY}v2` } });
    await act(async () => {
      finishSave();
      await Promise.resolve();
    });

    // Dismissal MUST abort (never calling recordingNoteStubDismiss), keeping v2 visible and rescued!
    expect(mockDismiss).not.toHaveBeenCalled();
    expect(screen.getByTestId(NOTE_STUB_BODY_TESTID)).toHaveValue(`${BODY}v2`);
    expect(untold()).toMatchObject([
      { turn: 3, texts: [expect.objectContaining({ text: `${BODY}v2` })] },
    ]);

    // Also test v2 arriving specifically while recordingNoteStubDismiss itself is in flight.
    mockSave.mockResolvedValueOnce(undefined);
    fireEvent.keyDown(screen.getByTestId(NOTE_STUB_BODY_TESTID), { key: "Escape" });
    await waitFor(() => expect(mockDismiss).toHaveBeenCalledTimes(1));
    fireEvent.change(screen.getByTestId(NOTE_STUB_BODY_TESTID), { target: { value: `${BODY}v3` } });
    await act(async () => {
      finishDismiss(false);
      await Promise.resolve();
    });
    expect(screen.queryByTestId(NOTE_STUB_KEPT_TESTID)).toBeNull();
    expect(screen.getByTestId(NOTE_STUB_BODY_TESTID)).toHaveValue(`${BODY}v3`);

    unmount();
    expect(untold()).toMatchObject([
      { turn: 3, texts: [expect.objectContaining({ text: `${BODY}v3` })] },
    ]);
  });

  it("commits v2 typed during an in-flight blur save followed by another blur (B7a)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    let finishFirstSave = () => {};
    mockSave
      .mockImplementationOnce(() => new Promise<void>((done) => (finishFirstSave = done)))
      .mockResolvedValueOnce(undefined);

    render(<RecordingNoteStub folder={FOLDER} />);
    const field = await screen.findByTestId(NOTE_STUB_BODY_TESTID);

    fireEvent.change(field, { target: { value: `${BODY}v1` } });
    fireEvent.blur(field);
    expect(mockSave).toHaveBeenCalledTimes(1);

    // While v1 save is in flight, type v2 and blur again.
    fireEvent.change(field, { target: { value: `${BODY}v2` } });
    fireEvent.blur(field);
    expect(mockSave).toHaveBeenCalledTimes(1);

    // Once v1 save lands, the queued blur MUST automatically save v2!
    await act(async () => {
      finishFirstSave();
      await Promise.resolve();
    });
    await waitFor(() => expect(mockSave).toHaveBeenCalledTimes(2));
    expect(mockSave.mock.calls[1]).toEqual([FOLDER, `${FRONT}${BODY}v2`]);
  });
});
