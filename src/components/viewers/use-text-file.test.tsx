/**
 * The loader and the save rule (Story 45.6, FR-179, AD-89).
 *
 * `renderHook` is used here, and DW-172 is the reason it needs a word of
 * justification: mounting a hook proves nothing about whether any surface
 * mounts it. What makes it the right tool *here* is that this hook has no
 * rendering to be wrong about — its whole contract is a state machine over two
 * IPC calls — and the mounting question is answered on the other side of the
 * seam, by 45.4's suite, which mounts the component that calls it.
 *
 * What is deliberately NOT mocked is the decision itself. Every "keeper
 * declines to act" branch below asserts the `console.info` line as well as the
 * absence of a write, because a save that quietly does nothing is the failure
 * DW-162 names and an assertion on `syncWriteEntry` alone cannot tell "declined
 * for a reason" from "forgot to call it".
 */
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TextFileVm } from "@/lib/ipc/client";

const syncReadText = vi.fn<(id: string, subpath: string) => Promise<TextFileVm>>();
const syncWriteEntry = vi.fn<(id: string, subpath: string, content: string) => Promise<void>>();

vi.mock("@/lib/ipc/client", () => ({
  syncReadText: (id: string, subpath: string) => syncReadText(id, subpath),
  syncWriteEntry: (id: string, subpath: string, content: string) =>
    syncWriteEntry(id, subpath, content),
}));

import { keepDraft, leaveKeepingDrafts } from "@/lib/kept-drafts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { CHANGED_MEANWHILE, useTextFile } from "./use-text-file";

/** An ordinary, editable text file. */
function opened(text: string, overrides: Partial<TextFileVm> = {}): TextFileVm {
  return {
    text,
    sizeBytes: text.length,
    sizeLabel: `${text.length} bytes`,
    oversize: false,
    binary: false,
    detail: null,
    ...overrides,
  };
}

/** Everything written to `console.info` during the current test, in order. */
let logged: string[] = [];

beforeEach(() => {
  vi.clearAllMocks();
  syncWriteEntry.mockResolvedValue();
  logged = [];
  vi.spyOn(console, "info").mockImplementation((...args: unknown[]) => {
    logged.push(args.map(String).join(" "));
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

/** The reasons keeper gave for not saving, in order. */
function declines(): string[] {
  return logged.filter((line) => line.includes("not saving"));
}

async function mounted(profileId: string | null = "p1", subpath = "notes/a.md") {
  const hook = renderHook(() => useTextFile({ profileId, subpath }));
  await waitFor(() => expect(hook.result.current.loading).toBe(false));
  return hook;
}

describe("useTextFile, left with unsaved text", () => {
  const typed = async (text: string, subpath?: string) => {
    const hook = await mounted("p1", subpath);
    act(() => hook.result.current.setContent(text));
    return hook;
  };

  it("has it again, unsaved, when a link took the person away and they come back", async () => {
    syncReadText.mockResolvedValue(opened("on disk"));
    const { unmount } = await typed("on disk, and more");
    leaveKeepingDrafts(unmount);

    const other = await mounted("p1", "notes/b.md");
    expect(other.result.current.content).toBe("on disk");
    const { result } = await mounted();
    expect(result.current.content).toBe("on disk, and more");
    expect(result.current.dirty).toBe(true);
    await act(() => result.current.save());
    expect(syncWriteEntry).toHaveBeenCalledWith("p1", "notes/a.md", "on disk, and more");
    // Saved, and so the disk's from here on.
    syncReadText.mockResolvedValue(opened("on disk, and more"));
    expect((await mounted()).result.current.dirty).toBe(false);
  });

  /** A read that is answered when the test says. */
  const deferred = () => {
    let answer: (vm: TextFileVm) => void = () => {};
    syncReadText.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)));
    return (text: string) => act(async () => answer(opened(text)));
  };

  it("never takes one file's text for another's, left while the other still opens", async () => {
    syncReadText.mockResolvedValue(opened("A on disk"));
    const at = (subpath: string) => ({ profileId: "p1", subpath });
    const hook = renderHook(useTextFile, { initialProps: at("a.md") });
    await waitFor(() => expect(hook.result.current.loading).toBe(false));
    act(() => hook.result.current.setContent("A, and more"));
    const land = deferred();
    hook.rerender(at("b.md"));
    leaveKeepingDrafts(hook.unmount);

    syncReadText.mockResolvedValue(opened("B on disk"));
    const { result } = await mounted("p1", "b.md");
    expect([result.current.content, result.current.dirty]).toEqual(["B on disk", false]);
    await land("B on disk");
  });

  it("is never saved into another file that still opens", async () => {
    syncReadText.mockResolvedValue(opened("A on disk"));
    const at = (subpath: string) => ({ profileId: "p1", subpath });
    const hook = renderHook(useTextFile, { initialProps: at("a.md") });
    await waitFor(() => expect(hook.result.current.loading).toBe(false));
    act(() => hook.result.current.setContent("A, and more"));
    const land = deferred();
    hook.rerender(at("b.md"));
    expect(await act(() => hook.result.current.save())).toBe(false);
    expect(await act(() => hook.result.current.save(true))).toBe(false);
    expect(syncWriteEntry).not.toHaveBeenCalled();
    expect(declines().join()).toContain("not saving b.md — it has not finished opening.");
    await land("B on disk");
    act(() => hook.result.current.setContent("B, and more"));
    expect(await act(() => hook.result.current.save())).toBe(true);
    expect(syncWriteEntry).toHaveBeenCalledWith("p1", "b.md", "B, and more");
  });

  it.each([
    ["landed", null],
    ["failed", { code: "internal", message: "merope is not attached.", retriable: false }],
  ])("is not touched by a save of the file before that %s late", async (_, failure) => {
    syncReadText.mockImplementation(async (_id, subpath) => opened(`${subpath} on disk`));
    const at = (subpath: string) => ({ profileId: "p1", subpath });
    const hook = renderHook(useTextFile, { initialProps: at("a.md") });
    const { result } = hook;
    await waitFor(() => expect(result.current.loading).toBe(false));
    act(() => result.current.setContent("the same words"));
    let settle = () => {};
    syncWriteEntry.mockReturnValueOnce(
      new Promise((resolve, reject) => {
        settle = () => (failure === null ? resolve() : reject(failure));
      }),
    );
    act(() => void result.current.save());
    hook.rerender(at("b.md"));
    await waitFor(() => expect(result.current.content).toBe("b.md on disk"));
    act(() => result.current.setContent("the same words"));
    await act(async () => settle());
    expect(result.current.persisted).toBe("b.md on disk");
    expect([result.current.dirty, result.current.error]).toEqual([true, null]);
    // And its own draft is B's, over what B was.
    leaveKeepingDrafts(hook.unmount);
    const back = await mounted("p1", "b.md");
    expect([back.result.current.content, back.result.current.error]).toEqual([
      "the same words",
      null,
    ]);
  });

  it("still says that the file changed after a second time away, until it is saved", async () => {
    syncReadText.mockResolvedValue(opened("on disk"));
    leaveKeepingDrafts((await typed("mine")).unmount);
    syncReadText.mockResolvedValue(opened("theirs"));
    const first = await mounted();
    // The first save only says so; it does not make their text what mine was written over.
    await act(() => first.result.current.save());
    leaveKeepingDrafts(first.unmount);
    const { result, unmount } = await mounted();
    expect([result.current.content, result.current.error]).toEqual(["mine", CHANGED_MEANWHILE]);
    expect(await act(() => result.current.save())).toBe(false);
    expect(syncWriteEntry).not.toHaveBeenCalled();
    expect(await act(() => result.current.save())).toBe(true);
    // Saved: from here on it is written over its own text.
    act(() => result.current.setContent("mine, and more"));
    leaveKeepingDrafts(unmount);
    syncReadText.mockResolvedValue(opened("mine"));
    const back = await mounted();
    expect([back.result.current.content, back.result.current.error]).toEqual([
      "mine, and more",
      null,
    ]);
  });

  it("is not used up by a read whose reader is gone", async () => {
    syncReadText.mockResolvedValue(opened("on disk"));
    leaveKeepingDrafts((await typed("on disk, and more")).unmount);
    const land = deferred();
    renderHook(() => useTextFile({ profileId: "p1", subpath: "notes/a.md" })).unmount();
    await land("on disk");
    expect((await mounted()).result.current.content).toBe("on disk, and more");
  });

  it("is shown as unsaved over a file that changed meanwhile, and says so before it is saved", async () => {
    syncReadText.mockResolvedValue(opened("on disk"));
    leaveKeepingDrafts((await typed("mine")).unmount);
    syncReadText.mockResolvedValue(opened("theirs"));
    const { result } = await mounted();
    expect([result.current.content, result.current.persisted]).toEqual(["mine", "theirs"]);
    expect(result.current.error).toBe(CHANGED_MEANWHILE);
    let written = await act(() => result.current.save());
    expect(written).toBe(false);
    expect(syncWriteEntry).not.toHaveBeenCalled();
    written = await act(() => result.current.save());
    expect(written).toBe(true);
    expect(syncWriteEntry).toHaveBeenCalledWith("p1", "notes/a.md", "mine");
    expect(result.current.error).toBeNull();
  });

  it("is not kept once the write that was on its way landed", async () => {
    syncReadText.mockResolvedValue(opened("on disk"));
    const hook = await typed("saved on the way");
    let land = () => {};
    syncWriteEntry.mockReturnValueOnce(new Promise((resolve) => (land = resolve)));
    act(() => void hook.result.current.save());
    leaveKeepingDrafts(hook.unmount);
    await act(async () => land());
    syncReadText.mockResolvedValue(opened("someone wrote after that"));
    const { result } = await mounted();
    expect([result.current.dirty, result.current.error]).toEqual([false, null]);
  });

  it("reads the file anew when the person closed it, or had saved it", async () => {
    syncReadText.mockResolvedValue(opened("on disk"));
    (await typed("never mind")).unmount();
    expect((await mounted()).result.current.content).toBe("on disk");
    leaveKeepingDrafts((await mounted("p1", "clean.md")).unmount);
    expect((await mounted("p1", "clean.md")).result.current.dirty).toBe(false);
  });
});

describe("useTextFile, opening", () => {
  it("hands back the file's text byte for byte", async () => {
    // Every shape a careless loader normalises: CRLF, a hard tab, and no
    // trailing newline.
    const body = "a\tb\r\nsecond\r\nno trailing newline";
    syncReadText.mockResolvedValue(opened(body));

    const { result } = await mounted();

    expect(result.current.content).toBe(body);
    expect(result.current.dirty).toBe(false);
    expect(result.current.error).toBeNull();
  });

  it("reads through the profile id and the listing's own subpath, never a path", async () => {
    syncReadText.mockResolvedValue(opened("x"));

    await mounted("p7", "deep/nested/file.toml");

    expect(syncReadText).toHaveBeenCalledWith("p7", "deep/nested/file.toml");
  });

  it("says a file outside every profile cannot be opened here, rather than hanging", async () => {
    const { result } = await mounted(null, "elsewhere.txt");

    expect(syncReadText).not.toHaveBeenCalled();
    expect(result.current.loading).toBe(false);
    // The WHOLE sentence, not a phrase inside it. `unreachable` short-circuits
    // before any command exists, and the source's own read is a rejecting stub
    // whose message also mentions a synced folder — so a `toContain` here
    // passes with the short-circuit removed, and the reader silently loses the
    // half that tells them what to do instead.
    expect(result.current.error).toBe(
      "This file is not inside a synced folder, so keeper cannot open or save it here. Use Open With to read it.",
    );
  });

  it("surfaces Rust's own sentence when the read is refused", async () => {
    syncReadText.mockRejectedValue({
      code: "internal",
      message: "merope is not attached.",
      retriable: false,
    });

    const { result } = await mounted();

    expect(result.current.error).toBe("merope is not attached.");
    expect(result.current.content).toBe("");
  });

  it("treats an oversize file as opened, not as an error", async () => {
    // It opened fine. It simply cannot be edited, and the banner reads `detail`
    // off the VM. Reporting it as an error would put a failure message over a
    // file the user can perfectly well read.
    syncReadText.mockResolvedValue(
      opened("prefix", { oversize: true, sizeLabel: "4.0 MB", detail: "This file is 4.0 MB…" }),
    );

    const { result } = await mounted();

    expect(result.current.error).toBeNull();
    expect(result.current.vm?.oversize).toBe(true);
    expect(result.current.content).toBe("prefix");
  });

  it("reports a binary file as an error and holds no text for it", async () => {
    syncReadText.mockResolvedValue({
      text: null,
      sizeBytes: 8,
      sizeLabel: "8 bytes",
      oversize: false,
      binary: true,
      detail: "This file is not text — it contains bytes no editor can show. It is 8 bytes.",
    });

    const { result } = await mounted();

    expect(result.current.content).toBe("");
    expect(result.current.error).toContain("not text");
  });
});

describe("useTextFile, saving", () => {
  it("writes exactly what was typed, including a trailing newline", async () => {
    syncReadText.mockResolvedValue(opened("one\n"));
    const { result } = await mounted();

    act(() => result.current.setContent("one\ntwo\n"));
    await act(async () => {
      await result.current.save();
    });

    expect(syncWriteEntry).toHaveBeenCalledWith("p1", "notes/a.md", "one\ntwo\n");
  });

  it("writes exactly what was typed when the trailing newline was removed", async () => {
    // The other side of the same coin, and the one a `.trim()` anywhere in the
    // path would break silently.
    syncReadText.mockResolvedValue(opened("one\n"));
    const { result } = await mounted();

    act(() => result.current.setContent("one"));
    await act(async () => {
      await result.current.save();
    });

    expect(syncWriteEntry).toHaveBeenCalledWith("p1", "notes/a.md", "one");
  });

  it("is clean again after a save, and dirty again after the next edit", async () => {
    syncReadText.mockResolvedValue(opened("a"));
    const { result } = await mounted();

    act(() => result.current.setContent("ab"));
    expect(result.current.dirty).toBe(true);
    await act(async () => {
      await result.current.save();
    });
    expect(result.current.dirty).toBe(false);

    act(() => result.current.setContent("abc"));

    expect(result.current.dirty).toBe(true);
  });

  it("is clean when an edit is typed and typed back", async () => {
    syncReadText.mockResolvedValue(opened("a"));
    const { result } = await mounted();

    act(() => result.current.setContent("ab"));
    act(() => result.current.setContent("a"));

    expect(result.current.dirty).toBe(false);
  });

  it("keeps the buffer and stays dirty when the write is refused", async () => {
    syncReadText.mockResolvedValue(opened("a"));
    syncWriteEntry.mockRejectedValue({
      code: "internal",
      message: "keeper could not write notes/a.md: the volume is read-only.",
      retriable: false,
    });
    const { result } = await mounted();

    act(() => result.current.setContent("typed and precious"));
    await act(async () => {
      await result.current.save();
    });

    // Never rolled back. Losing what someone typed is worse than showing text
    // the disk does not have yet.
    expect(result.current.content).toBe("typed and precious");
    expect(result.current.dirty).toBe(true);
    expect(result.current.error).toContain("the volume is read-only");
  });
});

describe("useTextFile, declining to save", () => {
  it("declines, out loud, when nothing changed", async () => {
    syncReadText.mockResolvedValue(opened("a"));
    const { result } = await mounted();

    await act(async () => {
      await result.current.save();
    });

    expect(syncWriteEntry).not.toHaveBeenCalled();
    expect(declines()).toHaveLength(1);
    expect(declines()[0]).toContain("nothing changed");
  });

  it("declines, out loud, for an oversize file, and names its size", async () => {
    // The one that would lose data: the buffer is a one-megabyte prefix, and
    // writing it would delete everything past it.
    syncReadText.mockResolvedValue(
      opened("prefix", { oversize: true, sizeLabel: "4.0 MB", detail: "…" }),
    );
    const { result } = await mounted();

    act(() => result.current.setContent("prefix edited"));
    await act(async () => {
      await result.current.save();
    });

    expect(syncWriteEntry).not.toHaveBeenCalled();
    expect(declines()[0]).toContain("4.0 MB");
    expect(declines()[0]).toContain("truncate");
  });

  it("declines, out loud, for a binary file", async () => {
    syncReadText.mockResolvedValue({
      text: null,
      sizeBytes: 4,
      sizeLabel: "4 bytes",
      oversize: false,
      binary: true,
      detail: "not text",
    });
    const { result } = await mounted();

    act(() => result.current.setContent("hello"));
    await act(async () => {
      await result.current.save();
    });

    expect(syncWriteEntry).not.toHaveBeenCalled();
    expect(declines()[0]).toContain("not text");
  });

  it("declines, out loud, with no profile to write into", async () => {
    const { result } = await mounted(null, "elsewhere.txt");

    act(() => result.current.setContent("hello"));
    await act(async () => {
      await result.current.save();
    });

    expect(syncWriteEntry).not.toHaveBeenCalled();
    expect(declines()[0]).toContain("not inside a synced folder");
  });

  it("names the file in every decline, so a log line identifies its subject", async () => {
    syncReadText.mockResolvedValue(opened("a"));
    const { result } = await mounted("p1", "deep/config.toml");

    await act(async () => {
      await result.current.save();
    });

    expect(declines()[0]).toContain("deep/config.toml");
  });
});

describe("useTextFile, reloading", () => {
  it("replaces the buffer with what is now on disk", async () => {
    // 45.4's CSV rendered view writes a cell straight to disk through
    // `notes_csv_set_cell`, so this hook's buffer is stale afterwards and there
    // is no new text to hand back — only a reason to re-read.
    syncReadText.mockResolvedValueOnce(opened("a,b\n1,2\n"));
    const { result } = await mounted("p1", "t.csv");
    syncReadText.mockResolvedValueOnce(opened("a,b\n1,9\n"));

    await act(async () => {
      await result.current.reload();
    });

    expect(result.current.content).toBe("a,b\n1,9\n");
    expect(result.current.dirty).toBe(false);
  });

  it("discards a local edit rather than merging it", async () => {
    // Deliberate and worth pinning: `reload` is called when something else has
    // changed the file, and a three-way merge here would be a second, silent
    // conflict resolver beside the one the notes path already has.
    syncReadText.mockResolvedValueOnce(opened("original"));
    const { result } = await mounted();
    act(() => result.current.setContent("mine"));
    syncReadText.mockResolvedValueOnce(opened("theirs"));

    await act(async () => {
      await result.current.reload();
    });

    expect(result.current.content).toBe("theirs");
  });

  it("lets a late read for the previous file lose to the current one", async () => {
    // Two reads in flight, the first slower. Without a generation check the
    // stale answer lands last and the pane shows the wrong file's text.
    let releaseFirst: (vm: TextFileVm) => void = () => {};
    syncReadText.mockImplementationOnce(
      async () =>
        await new Promise<TextFileVm>((resolve) => {
          releaseFirst = resolve;
        }),
    );
    const hook = renderHook(({ subpath }) => useTextFile({ profileId: "p1", subpath }), {
      initialProps: { subpath: "first.txt" },
    });

    syncReadText.mockResolvedValueOnce(opened("second file"));
    hook.rerender({ subpath: "second.txt" });
    await waitFor(() => expect(hook.result.current.content).toBe("second file"));
    await act(async () => {
      releaseFirst(opened("first file"));
      await Promise.resolve();
    });

    expect(hook.result.current.content).toBe("second file");
  });

  it("persists edits of an embedded/text file on an owned recovery value and settles saved version (Blocker 7)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("a,b\n1,2\n"));
    let finishSave: () => void = () => {};
    syncWriteEntry.mockImplementationOnce(() => new Promise<void>((done) => (finishSave = done)));

    const { result, unmount } = await mounted("vault-1", "data/table.csv");
    act(() => result.current.setContent("a,b\n1,9\n"));
    expect(untold()).toMatchObject([
      {
        turn: 3,
        texts: [
          expect.objectContaining({
            domain: "file:vault-1",
            entryId: "data/table.csv",
            text: "a,b\n1,9\n",
            version: 1,
          }),
        ],
      },
    ]);
    const id = untold()[0].texts[0].id;

    // Start saving v1, then type v2 while save is in flight: v1 save must NOT clear v2!
    let savePromise: Promise<boolean> = Promise.resolve(false);
    act(() => {
      savePromise = result.current.save();
    });
    act(() => result.current.setContent("a,b\n1,99\n"));
    await act(async () => {
      finishSave();
      await savePromise;
    });
    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        texts: [expect.objectContaining({ id, text: "a,b\n1,99\n", version: 2 })],
      },
    ]);

    // Saving v2 settles it cleanly.
    syncWriteEntry.mockResolvedValueOnce(undefined);
    await act(async () => {
      expect(await result.current.save()).toBe(true);
    });
    expect(untold()).toMatchObject([{ turn: 3, texts: [], ended: [{ id, version: 2 }] }]);

    // Unmounting while dirty loosens the text so it is offered for recovery.
    act(() => result.current.setContent("a,b\n1,777\n"));
    unmount();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        loose: [expect.any(String)],
        texts: [expect.objectContaining({ text: "a,b\n1,777\n" })],
      },
    ]);
  });

  it("keeps undo back to old base A during pending save of B dirty and recoverable on unmount (B7b)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let finishSaveB = () => {};
    syncWriteEntry.mockImplementationOnce(() => new Promise<void>((done) => (finishSaveB = done)));

    const { result, unmount } = await mounted("vault-1", "undo.txt");
    act(() => result.current.setContent("B"));
    let saveB: Promise<boolean> = Promise.resolve(false);
    act(() => {
      saveB = result.current.save();
    });
    await waitFor(() => expect(syncWriteEntry).toHaveBeenCalledWith("vault-1", "undo.txt", "B"));

    // Undo back to old base "A" while IPC save of "B" is still pending!
    act(() => result.current.setContent("A"));
    expect(result.current.dirty).toBe(true);
    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        texts: [expect.objectContaining({ text: "A", version: 2 })],
      },
    ]);

    // Save B lands -> persisted is now "B", final "A" stays dirty and kept!
    await act(async () => {
      finishSaveB();
      await saveB;
    });
    expect(result.current.persisted).toBe("B");
    expect(result.current.content).toBe("A");
    expect(result.current.dirty).toBe(true);
    expect(untold()).toMatchObject([
      { turn: 3, ended: [], texts: [expect.objectContaining({ text: "A" })] },
    ]);

    // Unmount loosens "A" so it survives cleanly.
    unmount();
    expect(untold()).toMatchObject([
      {
        turn: 3,
        loose: [expect.any(String)],
        texts: [expect.objectContaining({ text: "A" })],
      },
    ]);

    // Also verify unmount BEFORE save B resolves keeps undone "A" even after B acks late!
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let finishLateB = () => {};
    syncWriteEntry.mockImplementationOnce(() => new Promise<void>((done) => (finishLateB = done)));
    const second = await mounted("vault-1", "undo-before-ack.txt");
    act(() => second.result.current.setContent("B"));
    let lateSaveB: Promise<boolean> = Promise.resolve(false);
    act(() => {
      lateSaveB = second.result.current.save();
    });
    act(() => second.result.current.setContent("A"));
    second.unmount();
    await act(async () => {
      finishLateB();
      await lateSaveB;
    });
    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        loose: [expect.any(String)],
        texts: [expect.objectContaining({ text: "A", version: 2 })],
      },
    ]);
  });

  it("serializes overlapping saves in order (B7b)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let finishFirst = () => {};
    syncWriteEntry
      .mockImplementationOnce(() => new Promise<void>((done) => (finishFirst = done)))
      .mockResolvedValueOnce(undefined);

    const { result } = await mounted("vault-1", "serial.txt");
    act(() => result.current.setContent("B"));
    let p1: Promise<boolean> = Promise.resolve(false);
    let p2: Promise<boolean> = Promise.resolve(false);
    act(() => {
      p1 = result.current.save();
    });
    await waitFor(() => expect(syncWriteEntry).toHaveBeenCalledTimes(1));
    act(() => {
      result.current.setContent("C");
      p2 = result.current.save();
    });
    expect(syncWriteEntry).toHaveBeenCalledTimes(1);

    await act(async () => {
      finishFirst();
      expect(await p1).toBe(true);
      expect(await p2).toBe(true);
    });
    expect(syncWriteEntry.mock.calls).toEqual([
      ["vault-1", "serial.txt", "B"],
      ["vault-1", "serial.txt", "C"],
    ]);
  });

  it("keeps words from two same-tick reopens over one kept draft independent (B7c)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    const key = JSON.stringify(["file", "p1", "shared.txt"]);
    keepDraft({ key, kind: "file", text: "kept-draft", base: "disk", name: "shared.txt" });

    let resolve1: (vm: TextFileVm) => void = () => {};
    let resolve2: (vm: TextFileVm) => void = () => {};
    syncReadText
      .mockImplementationOnce(() => new Promise((done) => (resolve1 = done)))
      .mockImplementationOnce(() => new Promise((done) => (resolve2 = done)));

    const first = renderHook(() => useTextFile({ profileId: "p1", subpath: "shared.txt" }));
    const second = renderHook(() => useTextFile({ profileId: "p1", subpath: "shared.txt" }));

    await act(async () => {
      resolve1(opened("disk"));
      resolve2(opened("disk"));
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(first.result.current.loading).toBe(false);
      expect(second.result.current.loading).toBe(false);
    });

    // Both editors type in the same turn: they MUST own distinct HeldWords so neither drops the other!
    act(() => first.result.current.setContent("one"));
    act(() => second.result.current.setContent("two"));

    const savedTexts = untold()[0]?.texts ?? [];
    expect(savedTexts.map((t) => t.text).sort()).toEqual(["one", "two"]);
    expect(new Set(savedTexts.map((t) => t.id)).size).toBe(2);
    first.unmount();
    second.unmount();
  });

  it("loosens the dirty predecessor holder on reload instead of orphaning it (Important #7)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("original"));
    const { result } = await mounted("vault-1", "embed.md");
    act(() => result.current.setContent("dirty before reload"));
    const prevId = untold()[0].texts[0].id;
    expect(keptTextsStore.getState().offers).toEqual([]);

    // Outside write triggers reload: previous dirty holder MUST be loosened (offered for recovery).
    syncReadText.mockResolvedValueOnce(opened("outside update"));
    await act(async () => {
      await result.current.reload();
    });

    expect(result.current.content).toBe("outside update");
    expect(untold()[0]?.loose).toContain(prevId);
    expect(keptTextsStore.getState().offers).toContainEqual(
      expect.objectContaining({ id: prevId, text: "dirty before reload" }),
    );
  });

  it("does not let clean save(true) for A settle a subsequent edit B (B7)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let finishSaveA = () => {};
    syncWriteEntry.mockImplementationOnce(() => new Promise<void>((done) => (finishSaveA = done)));

    const { result, unmount } = await mounted("vault-1", "clean-retry.txt");
    expect(result.current.dirty).toBe(false);

    // Retry clean publish `save(true)` for A (version 0), then type B (version 1) and unmount.
    let saveA: Promise<boolean> = Promise.resolve(false);
    act(() => {
      saveA = result.current.save(true);
    });
    await waitFor(() =>
      expect(syncWriteEntry).toHaveBeenCalledWith("vault-1", "clean-retry.txt", "A"),
    );
    act(() => result.current.setContent("B"));
    unmount();

    // Clean A save resolves: MUST NOT settle/delete user edit B (version 1)!
    await act(async () => {
      finishSaveA();
      expect(await saveA).toBe(true);
    });
    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        texts: [expect.objectContaining({ text: "B", version: 1 })],
      },
    ]);
  });

  it("does not let a hung save on an earlier file block saving a newly opened file (Important #3)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText
      .mockResolvedValueOnce(opened("file 1 base"))
      .mockResolvedValueOnce(opened("file 2 base"));
    // First file's save hangs forever; second file's save succeeds immediately.
    syncWriteEntry.mockImplementation(async (_profile, subpath) => {
      if (subpath === "hung.txt") return await new Promise<void>(() => {});
    });

    const hook = renderHook(({ subpath }) => useTextFile({ profileId: "p1", subpath }), {
      initialProps: { subpath: "hung.txt" },
    });
    await waitFor(() => expect(hook.result.current.loading).toBe(false));
    act(() => hook.result.current.setContent("file 1 edit"));
    act(() => {
      void hook.result.current.save();
    });
    await waitFor(() =>
      expect(syncWriteEntry).toHaveBeenCalledWith("p1", "hung.txt", "file 1 edit"),
    );

    // Switch to a new file and save: MUST succeed immediately without blocking on `hung.txt`!
    hook.rerender({ subpath: "fresh.txt" });
    await waitFor(() => expect(hook.result.current.content).toBe("file 2 base"));
    act(() => hook.result.current.setContent("file 2 edit"));
    await act(async () => {
      expect(await hook.result.current.save()).toBe(true);
    });
    expect(syncWriteEntry).toHaveBeenCalledWith("p1", "fresh.txt", "file 2 edit");
    expect(hook.result.current.dirty).toBe(false);
    hook.unmount();
  });

  it("writes the exact snapshot requested at save() time and leaves later typing dirty (Important #5)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let finishB = () => {};
    syncWriteEntry
      .mockImplementationOnce(() => new Promise<void>((done) => (finishB = done)))
      .mockResolvedValueOnce(undefined);

    const { result, unmount } = await mounted("vault-1", "snapshot.txt");
    act(() => result.current.setContent("B"));
    let saveB: Promise<boolean> = Promise.resolve(false);
    act(() => {
      saveB = result.current.save();
    });
    await waitFor(() =>
      expect(syncWriteEntry).toHaveBeenCalledWith("vault-1", "snapshot.txt", "B"),
    );

    // While save B is in flight: type C, request save C, then type unrequested D before B finishes!
    let saveC: Promise<boolean> = Promise.resolve(false);
    act(() => {
      result.current.setContent("C");
      saveC = result.current.save();
    });
    act(() => result.current.setContent("D"));

    await act(async () => {
      finishB();
      expect(await saveB).toBe(true);
      expect(await saveC).toBe(true);
    });

    // Queued save MUST have written C (NOT unrequested D!), leaving D dirty and rescued!
    expect(syncWriteEntry.mock.calls).toEqual([
      ["vault-1", "snapshot.txt", "B"],
      ["vault-1", "snapshot.txt", "C"],
    ]);
    expect(result.current.persisted).toBe("C");
    expect(result.current.content).toBe("D");
    expect(result.current.dirty).toBe(true);
    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        texts: [expect.objectContaining({ text: "D", version: 3 })],
      },
    ]);
    unmount();
  });

  it("does not let a failed save settle an undo to A before a queued save of C finishes (B7 queue count)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let rejectB = (_err: unknown) => {};
    let resolveC = () => {};
    syncWriteEntry
      .mockImplementationOnce(
        () =>
          new Promise<void>((_done, fail) => {
            rejectB = fail;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<void>((done) => {
            resolveC = done;
          }),
      );

    const { result, unmount } = await mounted("vault-1", "queue-fail-then-succeed.txt");
    // 1. Edit B (v1) and start save B.
    act(() => result.current.setContent("B"));
    let saveB: Promise<boolean> = Promise.resolve(false);
    act(() => {
      saveB = result.current.save();
    });
    await waitFor(() =>
      expect(syncWriteEntry).toHaveBeenCalledWith("vault-1", "queue-fail-then-succeed.txt", "B"),
    );

    // 2. Edit C (v2) and queue save C behind B.
    let saveC: Promise<boolean> = Promise.resolve(false);
    act(() => {
      result.current.setContent("C");
      saveC = result.current.save();
    });

    // 3. Undo back to A (v3) while B is in flight and C is queued.
    act(() => result.current.setContent("A"));

    // 4. Reject B: C is still queued, so B's finally MUST NOT settle v3!
    await act(async () => {
      rejectB({ code: "internal", message: "transient write failure", retriable: true });
      expect(await saveB).toBe(false);
    });
    await waitFor(() =>
      expect(syncWriteEntry).toHaveBeenCalledWith("vault-1", "queue-fail-then-succeed.txt", "C"),
    );

    // 5. Accept C: persisted is now C while buffer is A -> dirty A (v3) MUST survive unmount!
    await act(async () => {
      resolveC();
      expect(await saveC).toBe(true);
    });
    expect(result.current.persisted).toBe("C");
    expect(result.current.content).toBe("A");
    expect(result.current.dirty).toBe(true);
    unmount();

    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        texts: [expect.objectContaining({ text: "A", version: 3 })],
      },
    ]);
  });

  it("settles a clean buffer undone back to A when a clean save(true) succeeds (B7 ghost recovery)", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    syncReadText.mockResolvedValueOnce(opened("A"));
    let resolveA = () => {};
    syncWriteEntry.mockImplementationOnce(
      () =>
        new Promise<void>((done) => {
          resolveA = done;
        }),
    );

    const { result, unmount } = await mounted("vault-1", "clean-retry-undo.txt");
    expect(result.current.dirty).toBe(false);

    // Start clean retry `save(true)` on A (v0), type B (v1), undo back to A (v2).
    let saveA: Promise<boolean> = Promise.resolve(false);
    act(() => {
      saveA = result.current.save(true);
    });
    await waitFor(() =>
      expect(syncWriteEntry).toHaveBeenCalledWith("vault-1", "clean-retry-undo.txt", "A"),
    );
    act(() => result.current.setContent("B"));
    act(() => result.current.setContent("A"));

    // Clean `save(true)` succeeds: queue drains to 0 with buffer === persisted ("A") -> settle v2!
    await act(async () => {
      resolveA();
      expect(await saveA).toBe(true);
    });
    expect(result.current.dirty).toBe(false);
    unmount();

    // No ghost recovery copy left in untold().texts!
    const allTexts = untold().flatMap((u) => u.texts);
    expect(allTexts).toEqual([]);
  });

  it("does not let a declined save while switching files settle the previous file's undone draft", async () => {
    resetKeptTextsForTest();
    setOffers({ turn: 3, texts: [] });
    let finishReadFile2: (vm: TextFileVm) => void = () => {};
    syncReadText.mockResolvedValueOnce(opened("A")).mockImplementationOnce(
      () =>
        new Promise<TextFileVm>((resolve) => {
          finishReadFile2 = resolve;
        }),
    );
    let resolveSaveB = () => {};
    syncWriteEntry.mockImplementationOnce(
      () =>
        new Promise<void>((done) => {
          resolveSaveB = done;
        }),
    );

    const hook = renderHook(({ subpath }) => useTextFile({ profileId: "p1", subpath }), {
      initialProps: { subpath: "first.txt" },
    });
    await waitFor(() => expect(hook.result.current.loading).toBe(false));

    // 1. Open file A, start save B (v1), undo back to A (v2) while B is still pending.
    act(() => hook.result.current.setContent("B"));
    let saveB: Promise<boolean> = Promise.resolve(false);
    act(() => {
      saveB = hook.result.current.save();
    });
    await waitFor(() => expect(syncWriteEntry).toHaveBeenCalledWith("p1", "first.txt", "B"));
    act(() => hook.result.current.setContent("A"));

    // 2. Switch to another file and call save() while it is still loading (`loading` / mismatched `loadedKey`).
    hook.rerender({ subpath: "second.txt" });
    expect(hook.result.current.loading).toBe(true);
    await act(async () => {
      expect(await hook.result.current.save()).toBe(false);
    });
    expect(declines().join()).toContain("not saving second.txt — it has not finished opening.");

    // 3. Pending save B resolves late -> previous file's undone A (v2) MUST still be in recovery!
    await act(async () => {
      resolveSaveB();
      expect(await saveB).toBe(true);
    });
    expect(untold()).toMatchObject([
      {
        turn: 3,
        ended: [],
        texts: [expect.objectContaining({ text: "A", version: 2 })],
      },
    ]);

    await act(async () => {
      finishReadFile2(opened("second base"));
    });
    hook.unmount();
  });
});
