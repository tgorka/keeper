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

it("rescues unfinished note words on quit and lock without writing to the drive file (Q2=A, E01-REQ-23)", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  notesSave.mockResolvedValue(written("rev-2"));
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  editBuffer(VAULT, NOTE, "typed just now");
  expect(notesSave).not.toHaveBeenCalled();
  await writeAllNow("lock");
  expect(notesSave).not.toHaveBeenCalled();
  expect(untold()).toMatchObject([{ turn: 3, texts: [{ text: "typed just now", entryId: NOTE }] }]);
  await writeAllNow("quit");
  expect(notesSave).not.toHaveBeenCalled();
  unmount();
  notesSave.mockClear();
  await writeAllNow("quit");
  expect(notesSave).not.toHaveBeenCalled();
});

it("keeps unfinished note words across quit/lock until an explicit save takes them", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  editBuffer(VAULT, NOTE, "the newest words");
  await writeAllNow("quit");
  expect(notesSave).not.toHaveBeenCalled();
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
  const written = saveNote(VAULT, NOTE);
  // Somebody else is here before the note has answered, and her editor goes down.
  setOffers({ turn: 4, texts: [] });
  unmount();
  refuse(new Error("no"));
  await written;
  await vi.waitFor(() => expect(untold()).toHaveLength(1));
  expect(untold()).toMatchObject([{ turn: 3, texts: [{ text: "hers" }] }]);
});

/** Open the note as an editor does, with a subscription of its own. */
function opens(text: string, subscription: string) {
  const { unmount } = renderHook(() => useNotesBody(VAULT, NOTE));
  applyBodyBatch(VAULT, NOTE, {
    kind: "reset",
    rev: `rev-${subscription}`,
    path: "n1.md",
    frontmatter: "",
    text,
    cursor: null,
  });
  const { generation } = readNoteDocument(VAULT, NOTE);
  adoptBodySubscription(VAULT, NOTE, generation, subscription);
  return unmount;
}

it("keeps what one opening of a note could not write, whatever the next one saves", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  dropNoteDocument(VAULT, NOTE);
  notesClose.mockRejectedValueOnce(new Error("no"));
  const leaves = opens("old", "sub-x");
  editBuffer(VAULT, NOTE, "old X");
  leaves();
  await vi.waitFor(() => expect(untold()).toMatchObject([{ texts: [{ text: "old X" }] }]));
  const oldXId = untold()[0].texts[0].id;
  // Opened again from what is on the disk, and changed as often as the first time.
  const again = opens("old", "sub-y");
  editBuffer(VAULT, NOTE, "old Y");
  notesSave.mockResolvedValue(written("rev-2"));
  expect(await saveNote(VAULT, NOTE)).toBe(true);
  expect(untold()).toMatchObject([{ texts: [{ id: oldXId, text: "old X" }] }]);
  expect(untold()[0].ended.some((entry) => entry.id === oldXId)).toBe(false);
  // The next words of this one are not written either: both are kept, and told apart.
  editBuffer(VAULT, NOTE, "old Y, and more");
  notesClose.mockRejectedValueOnce(new Error("no"));
  again();
  await vi.waitFor(() => expect(untold()[0].texts).toHaveLength(2));
  const [x, y] = untold()[0].texts;
  expect([x.text, y.text]).toEqual(["old X", "old Y, and more"]);
  expect(x.id).not.toBe(y.id);
});

it("says to a note that is open now nothing of an earlier opening's late save", async () => {
  dropNoteDocument(VAULT, NOTE);
  const leaves = opens("old", "sub-x");
  editBuffer(VAULT, NOTE, "old X");
  let land: (write: NoteWriteVm) => void = () => {};
  notesSave.mockReturnValueOnce(new Promise((done) => (land = done)));
  const saving = saveNote(VAULT, NOTE);
  leaves();
  opens("new", "sub-y");
  editBuffer(VAULT, NOTE, "new Y");
  land(written("rev-of-x"));
  await saving;
  expect(readNoteDocument(VAULT, NOTE)).toMatchObject({
    base: "new",
    rev: "rev-sub-y",
    text: "new Y",
    dirty: true,
  });
});

it("rescues exact failed version immediately when ordinary save fails and settles on later success (Blocker 7)", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  dropNoteDocument(VAULT, NOTE);
  const unmount = opens("base", "sub-fail");
  editBuffer(VAULT, NOTE, "important unsaved note");
  notesSave.mockRejectedValueOnce(new Error("disk full"));
  expect(await saveNote(VAULT, NOTE)).toBe(false);
  // Rescued immediately without waiting for quit or close!
  expect(untold()).toMatchObject([
    { turn: 3, texts: [expect.objectContaining({ text: "important unsaved note", version: 1 })] },
  ]);
  const rescuedId = untold()[0].texts[0].id;

  // Later save succeeds -> settles the rescued version.
  notesSave.mockResolvedValueOnce(written("rev-ok"));
  expect(await saveNote(VAULT, NOTE)).toBe(true);
  expect(untold()).toMatchObject([{ turn: 3, texts: [], ended: [{ id: rescuedId, version: 1 }] }]);
  unmount();
});

it("rescues dirty note synchronously on writeAllNow before a hung notesSave resolves (B4)", () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  dropNoteDocument(VAULT, NOTE);
  const unmount = opens("base", "sub-hung");
  editBuffer(VAULT, NOTE, "hung shutdown words");
  notesSave.mockReturnValueOnce(new Promise(() => {}));

  // Invoke writeAllNow WITHOUT awaiting: synchronous rescue runs before notesSave blocks!
  void writeAllNow();
  expect(untold()).toMatchObject([
    { turn: 3, texts: [expect.objectContaining({ text: "hung shutdown words" })] },
  ]);
  unmount();
});

it("keeps note undo back to A during pending save of B dirty and carries A on unmount before ack (B7d)", async () => {
  resetKeptTextsForTest();
  setOffers({ turn: 3, texts: [] });
  dropNoteDocument(VAULT, NOTE);
  notesClose.mockClear();
  const unmount = opens("A", "sub-undo");
  editBuffer(VAULT, NOTE, "B");

  let landB: (write: NoteWriteVm) => void = () => {};
  notesSave.mockReturnValueOnce(new Promise((done) => (landB = done)));
  const savingB = saveNote(VAULT, NOTE);
  expect(notesSave).toHaveBeenCalledWith("sub-undo", "B", "rev-sub-undo");

  // Undo note back to "A" while save of "B" is still pending!
  editBuffer(VAULT, NOTE, "A");
  expect(readNoteDocument(VAULT, NOTE).dirty).toBe(true);
  expect(untold()).toMatchObject([
    { turn: 3, ended: [], texts: [expect.objectContaining({ text: "A", version: 2 })] },
  ]);

  // Unmount before save B acks: release MUST send text="A" (NOT null!) and rescue if close fails.
  notesClose.mockRejectedValueOnce(new Error("close failed"));
  unmount();
  expect(notesClose).toHaveBeenCalledWith(
    "sub-undo",
    expect.objectContaining({ text: "A", baseRev: "rev-sub-undo" }),
  );

  // Even after save B acks late, "A" (version 2 > version 1) stays rescued!
  landB(written("rev-B"));
  await savingB;
  await vi.waitFor(() =>
    expect(untold()).toMatchObject([
      { turn: 3, ended: [], texts: [expect.objectContaining({ text: "A", version: 2 })] },
    ]),
  );
});

it("never lets a queued save from an earlier opening write a reopened opening's new words (B7e)", async () => {
  dropNoteDocument(VAULT, NOTE);
  notesSave.mockReset();
  let landFirst: (write: NoteWriteVm) => void = () => {};
  notesSave.mockReturnValueOnce(new Promise((done) => (landFirst = done)));

  // Opening 1 starts save 1 and queues save 2 behind it.
  const closeFirst = opens("base-1", "sub-open-1");
  editBuffer(VAULT, NOTE, "old words");
  const save1 = saveNote(VAULT, NOTE);
  const save2 = saveNote(VAULT, NOTE);
  expect(notesSave).toHaveBeenCalledTimes(1);

  // Close opening 1, reopen as opening 2, and type new words without asking to save them.
  closeFirst();
  const closeSecond = opens("base-2", "sub-open-2");
  editBuffer(VAULT, NOTE, "reopened words not requested to save");

  // First save resolves -> queued save2 from opening 1 MUST NOT write opening 2's words!
  landFirst(written("rev-1-done"));
  expect(await save1).toBe(true);
  expect(await save2).toBe(true);
  expect(notesSave).toHaveBeenCalledTimes(1);
  expect(readNoteDocument(VAULT, NOTE)).toMatchObject({
    text: "reopened words not requested to save",
    dirty: true,
  });
  closeSecond();
});
