/**
 * `saveNote`: one write per note at a time. Blur, the idle autosave and a
 * block's forced save can all ask within one round trip; a second write that
 * carried the revision the first had already moved past would leave a
 * conflict copy of the note's own words.
 */
import { renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { writeAllNow } from "@/lib/draft-writes";
import type * as IpcClient from "@/lib/ipc/client";
import type { NoteWriteVm } from "@/lib/ipc/client";
import { resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import {
  adoptBodySubscription,
  applyBodyBatch,
  dropNoteDocument,
  editBuffer,
  openNoteDocument,
  readNoteDocument,
  resetNotesEditorStoreForTest,
} from "@/lib/stores/notes-editor";
import { saveNote, useNotesBody } from "./use-notes-body";

const notesClose = vi.fn(async (_id: string, _request: unknown) => false);
const notesSave = vi.fn<(id: string, text: string, rev: string) => Promise<NoteWriteVm>>();
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof IpcClient>()),
  notesClose: (id: string, request: unknown) => notesClose(id, request),
  notesSave: (id: string, text: string, rev: string) => notesSave(id, text, rev),
}));

const VAULT = "v1";
const NOTE = "n1";

function written(rev: string): NoteWriteVm {
  return { rev, frontmatter: "", path: "n1.md", conflictCopy: null };
}

beforeEach(() => {
  resetNotesEditorStoreForTest();
  notesSave.mockReset();
  openNoteDocument(VAULT, NOTE);
  applyBodyBatch(VAULT, NOTE, {
    kind: "reset",
    rev: "rev-1",
    path: "n1.md",
    frontmatter: "",
    text: "",
    cursor: null,
  });
  adoptBodySubscription(VAULT, NOTE, readNoteDocument(VAULT, NOTE).generation, "sub-1");
});

describe("saveNote", () => {
  it("waits for the write in flight, then writes the rest against the revision it landed", async () => {
    let land: (write: NoteWriteVm) => void = () => {};
    notesSave.mockImplementationOnce(
      () =>
        new Promise<NoteWriteVm>((resolve) => {
          land = resolve;
        }),
    );
    notesSave.mockResolvedValueOnce(written("rev-3"));
    editBuffer(VAULT, NOTE, "a");
    const first = saveNote(VAULT, NOTE);
    editBuffer(VAULT, NOTE, "ab");
    const second = saveNote(VAULT, NOTE);
    await Promise.resolve();

    expect(notesSave).toHaveBeenCalledTimes(1);
    land(written("rev-2"));
    expect(await first).toBe(true);
    expect(await second).toBe(true);

    expect(notesSave.mock.calls).toEqual([
      ["sub-1", "a", "rev-1"],
      ["sub-1", "ab", "rev-2"],
    ]);
  });

  it("writes nothing more when the write in flight already carried every word", async () => {
    notesSave.mockResolvedValue(written("rev-2"));
    editBuffer(VAULT, NOTE, "a");

    const both = await Promise.all([saveNote(VAULT, NOTE), saveNote(VAULT, NOTE)]);

    expect(both).toEqual([true, true]);
    expect(notesSave).toHaveBeenCalledTimes(1);
  });
});

it("writes the words of a moment ago when keeper quits, and none once the note was left", () => {
  notesSave.mockResolvedValue(written("rev-2"));
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  editBuffer(VAULT, NOTE, "typed just now");
  expect(notesSave).not.toHaveBeenCalled();
  writeAllNow();
  expect(notesSave.mock.calls).toEqual([["sub-1", "typed just now", "rev-1"]]);
  unmount();
  notesSave.mockClear();
  writeAllNow();
  expect(notesSave).not.toHaveBeenCalled();
});

it("keeps the words that a note does not take as keeper ends, until one save takes them", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  notesSave.mockRejectedValue(new Error("no"));
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  editBuffer(VAULT, NOTE, "the newest words");
  await writeAllNow();
  const words = { text: "the newest words", entryId: NOTE };
  expect(untold()).toMatchObject([{ turn: 3, texts: [words] }]);
  notesSave.mockResolvedValue(written("rev-2"));
  expect(await saveNote(VAULT, NOTE)).toBe(true);
  expect(untold()).toMatchObject([{ turn: 3, texts: [], ended: [{ version: 1 }] }]);
  unmount();
});

it("keeps the words that a note does not take as its editor closes", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  notesClose.mockRejectedValueOnce(new Error("no"));
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  // This editor is the last one over the note.
  expect(dropNoteDocument(VAULT, NOTE)).toBeNull();
  editBuffer(VAULT, NOTE, "typed and left");
  unmount();
  // They ride the close itself: no save was asked for that could have kept them.
  await vi.waitFor(() => expect(untold()).toHaveLength(1));
  expect(notesSave).not.toHaveBeenCalled();
  expect(untold()).toMatchObject([{ turn: 3, texts: [{ text: "typed and left" }] }]);
});

it("keeps a failed save as the words of whoever typed them, also where the next one is here by then", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  let refuse = (_: Error) => {};
  notesSave.mockReturnValueOnce(new Promise((_, no) => (refuse = no)));
  notesClose.mockRejectedValueOnce(new Error("no"));
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  editBuffer(VAULT, NOTE, "hers");
  const written = writeAllNow();
  // Somebody else is here before the note has answered, and her editor goes down.
  setOffers({ turn: 4, texts: [] });
  unmount();
  refuse(new Error("no"));
  await written;
  await vi.waitFor(() => expect(untold()).toHaveLength(1));
  expect(untold()).toMatchObject([{ turn: 3, texts: [{ text: "hers" }] }]);
});
