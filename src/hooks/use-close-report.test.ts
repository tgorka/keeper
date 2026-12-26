import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { tellBeforeClosing, WORDS_AFTER_MS, WORDS_AT_LEAST_MS } from "@/lib/close-report";
import { saveDraft, writesWhenAsked } from "@/lib/draft-writes";
import * as core from "@/lib/ipc/client";
import {
  type EditReport,
  windowEditsLook,
  windowEditsOpen,
  windowEditsTold,
  windowReportEdits,
} from "@/lib/ipc/client";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import type { OpenedEditsVm } from "@/lib/ipc/gen/OpenedEditsVm";
import { dropDraft, keepDraft } from "@/lib/kept-drafts";
import {
  keepNote,
  keptTextsStore,
  letGo,
  noteSaved,
  resetKeptTextsForTest,
  UNKNOWN,
} from "@/lib/kept-texts";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { useCloseReport } from "./use-close-report";

const toast = vi.hoisted(() => ({ error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }));
vi.mock("sonner", () => ({ toast }));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  saveDraft: vi.fn(async () => {}),
  windowReportEdits: vi.fn(async () => {}),
  windowUnclaimText: vi.fn(async () => {}),
}));

const [ANA, BO] = [3, 4];
const send = vi.mocked(windowReportEdits);
const reports = () => send.mock.calls.map(([report]) => report);
const lastReport = () => send.mock.lastCall?.[0];
const counts = () => reports().map(({ files, drafts, kinds }) => [files, drafts, kinds]);
const file = { domain: "private", entryId: "a", nodeId: "node" };
const draft = { ...file, name: "private", baseText: "" };
const store = leafDraftsStore.getState();
const opened = (more: Partial<OpenedEditsVm> = {}): OpenedEditsVm => ({
  page: 7,
  turn: ANA,
  texts: [],
  strangers: false,
  unread: null,
  ...more,
});
const kept = { ...file, id: "t", version: 1, name: "a", text: "kept", baseText: "" };
let say: (word: EditsWordVm) => void;
/** Let everything that waits for an answer have it. */
const settle = async () => {
  for (let turn = 0; turn < 5; turn += 1) await act(() => vi.advanceTimersByTimeAsync(0));
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  toast.error.mockClear();
  toast.info.mockClear();
  toast.dismiss.mockClear();
  send.mockReset().mockResolvedValue(undefined);
  vi.mocked(windowEditsTold).mockClear();
  vi.mocked(windowEditsOpen)
    .mockReset()
    .mockImplementation(async (hears) => {
      say = hears;
      return opened();
    });
});
afterEach(async () => {
  // Also where a test failed before its own unmount: a page's report is one for all who use it.
  cleanup();
  await settle();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it("reports counts, including comments and an initial zero, without repeating one", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const session = { key: "session", text: "private" };
  await act(async () =>
    store.setComments({
      ...file,
      items: [
        {
          id: "one",
          fileLink: "private",
          fileName: "private",
          quote: "private",
          note: "private",
          anchor: { kind: "line", line: 1 },
        },
      ],
    }),
  );
  await settle();
  await act(async () => {
    store.setDraft({ ...draft, draft: "first" });
    store.clearComments(file.domain, file.entryId);
  });
  await settle();
  // In one render from the file to the composer: the zero between them is told to nobody.
  await act(async () => {
    store.clearDraft(file.domain, file.entryId);
    keepDraft(session);
  });
  await settle();
  await act(async () => dropDraft(session.key, session.text));
  await settle();
  expect(counts()).toEqual([
    [0, 0, []],
    [1, 0, ["comments"]],
    [1, 0, []],
    [0, 1, ["session"]],
    [0, 0, []],
  ]);
  expect(reports().map(({ page, seq }) => [page, seq])).toEqual([1, 2, 3, 4, 5].map((n) => [7, n]));
  unmount();
});

it("has one report under way at a time, so none overtakes another", async () => {
  const answers: (() => void)[] = [];
  send.mockImplementation(() => new Promise((done) => answers.push(done)));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => store.setDraft({ ...draft, draft: "a" }));
  await settle();
  await act(async () => store.setDraft({ ...draft, entryId: "b", draft: "b" }));
  await settle();
  expect(send).toHaveBeenCalledTimes(1);
  answers.shift()?.();
  await settle();
  // What gathered meanwhile goes together: there is never a word of the one without the other.
  expect(send).toHaveBeenCalledTimes(2);
  expect(reports()[1].texts.map(({ entryId }) => entryId)).toEqual(["a", "b"]);
  answers.shift()?.();
  await settle();
  expect(send).toHaveBeenCalledTimes(2);
  unmount();
});

it("tells the words after a pause, and of a typing without one in time", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  await settle();
  expect(lastReport()?.texts[0]).toMatchObject({ text: "w", version: 1 });
  const before = send.mock.calls.length;
  await act(async () => store.setDraft({ ...draft, draft: "wo" }));
  await act(() => vi.advanceTimersByTimeAsync(WORDS_AFTER_MS - 1));
  expect(send).toHaveBeenCalledTimes(before);
  await act(() => vi.advanceTimersByTimeAsync(1));
  expect(lastReport()?.texts[0].text).toBe("wo");
  for (let at = 0; at < WORDS_AT_LEAST_MS; at += 100) {
    await act(async () => store.setDraft({ ...draft, draft: `wo${at}` }));
    await act(() => vi.advanceTimersByTimeAsync(100));
  }
  expect(send).toHaveBeenCalledTimes(before + 2);
  unmount();
});

it("says that the disk takes nothing while the person can act, and tries again", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const full = { code: "internal", message: "this computer's disk is full. Save the file." };
  send.mockRejectedValue(full);
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  await settle();
  expect(toast.error).toHaveBeenCalledWith(full.message, expect.anything());
  expect(keptTextsStore.getState().failure).toBe(full.message);
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(toast.error).toHaveBeenCalledTimes(1);
  const tried = send.mock.calls.length;
  expect(tried).toBeLessThan(20);
  // Every try has the text with it, until one succeeds.
  expect(lastReport()?.texts).toMatchObject([{ text: "w" }]);
  send.mockResolvedValue(undefined);
  await act(() => vi.advanceTimersByTimeAsync(5_000));
  expect(send).toHaveBeenCalledTimes(tried + 1);
  expect(toast.dismiss).toHaveBeenCalled();
  expect(keptTextsStore.getState().failure).toBeNull();
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(send).toHaveBeenCalledTimes(tried + 1);
  unmount();
});

it("says that it is ready only once the notes and the texts are written", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let saved = () => {};
  const forget = writesWhenAsked(() => new Promise<void>((done) => (saved = done)));
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  await settle();
  await act(async () => store.setDraft({ ...draft, draft: "the last word" }));
  let onDisk = () => {};
  send.mockImplementation(() => new Promise((done) => (onDisk = done)));
  say({ kind: "quitting", page: 7, token: 3 });
  await settle();
  // The text does not wait for the note, and the answer waits for both.
  expect(lastReport()?.texts[0].text).toBe("the last word");
  saved();
  await settle();
  expect(windowEditsTold).not.toHaveBeenCalled();
  onDisk();
  await settle();
  expect(windowEditsTold).toHaveBeenCalledWith(7, 3, true);
  forget();
  unmount();
});

it("shows what waits for the person here, and for the next one something else", async () => {
  vi.mocked(windowEditsOpen).mockImplementation(async (hears) => {
    say = hears;
    return opened({ page: 8, texts: [kept] });
  });
  const { unmount } = renderHook(useCloseReport);
  await settle();
  expect(keptTextsStore.getState().offers).toEqual([kept]);
  expect(leafDraftsStore.getState().listDrafts()).toEqual([]);
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 8, turn: BO }));
  say({ kind: "look" });
  await settle();
  expect(windowEditsLook).toHaveBeenCalledWith(8);
  expect(keptTextsStore.getState()).toMatchObject({ turn: BO, offers: [] });
  unmount();
});

it("ends a discarded text before its window closes, and waits for no Rust that is gone", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  await settle();
  let taken = () => {};
  send.mockImplementationOnce(() => new Promise((done) => (taken = done)));
  store.clearDraft(file.domain, file.entryId);
  let told = false;
  void tellBeforeClosing().then(() => {
    told = true;
  });
  await settle();
  expect(told).toBe(false);
  taken();
  await settle();
  expect(told).toBe(true);
  const last = lastReport() as EditReport;
  expect(last.ended).toMatchObject([{ version: 1 }]);
  send.mockImplementation(() => new Promise(() => {}));
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  let closes = false;
  void tellBeforeClosing(1_000).then(() => {
    closes = true;
  });
  await act(() => vi.advanceTimersByTimeAsync(1_000));
  expect(closes).toBe(true);
  unmount();
});

it("stops with the page, and is one report however often it is mounted", async () => {
  const one = renderHook(useCloseReport);
  const other = renderHook(useCloseReport);
  await settle();
  expect(windowEditsOpen).toHaveBeenCalledTimes(1);
  one.unmount();
  other.unmount();
  await settle();
  const before = send.mock.calls.length;
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  expect(send).toHaveBeenCalledTimes(before);
});

it("goes by the answer it asked for last, whichever comes last", async () => {
  const answers: ((answer: OpenedEditsVm) => void)[] = [];
  vi.mocked(windowEditsLook).mockImplementation(() => new Promise((done) => answers.push(done)));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  say({ kind: "look" });
  say({ kind: "look" });
  await settle();
  expect(answers).toHaveLength(2);
  answers[1](opened({ turn: BO }));
  await settle();
  // Ana's own, on its way since before Bo was there.
  answers[0](opened({ turn: ANA, texts: [kept] }));
  await settle();
  expect(keptTextsStore.getState()).toMatchObject({ turn: BO, offers: [], editors: 1 });
  // The counts of the page were hers: they are told anew, as his.
  expect(lastReport()).toMatchObject({ turn: BO, files: 0 });
  unmount();
});

it("tells the last turn's words as that one's, and holds none of them", async () => {
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: BO }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => store.setDraft({ ...draft, turn: ANA, draft: "hers" }));
  // A word that waits for its pause as somebody else comes is told before the editors go down.
  await act(async () => store.setDraft({ ...draft, turn: ANA, draft: "hers, on" }));
  const order: string[] = [];
  send.mockImplementation(async ({ turn, texts }) => {
    for (const { text } of texts) order.push(`${turn} ${text}, ${keptTextsStore.getState().turn}`);
  });
  say({ kind: "look" });
  await settle();
  expect(order).toEqual([`${ANA} hers, on, ${ANA}`]);
  const { id } = reports().flatMap(({ texts }) => texts)[0];
  // Her editor closes late, and says its last word.
  await act(async () => store.setDraft({ ...draft, turn: ANA, draft: "hers, and more" }));
  await settle();
  const last = { id, text: "hers, and more", version: 3 };
  expect(lastReport()).toMatchObject({ turn: ANA, texts: [last], ended: [] });
  expect(store.listDrafts()).toEqual([]);
  // The counts of his time are zero.
  const his = reports().filter(({ turn }) => turn === BO);
  expect(his[his.length - 1]).toMatchObject({ files: 0, texts: [] });
  unmount();
});

it("goes down though the last turn's words cannot be written", async () => {
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: BO }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  send.mockImplementation(() => new Promise(() => {}));
  await act(async () => store.setDraft({ ...draft, turn: ANA, draft: "hers" }));
  say({ kind: "look" });
  await act(() => vi.advanceTimersByTimeAsync(2_000));
  expect(keptTextsStore.getState().turn).toBe(BO);
  expect(store.listDrafts()).toEqual([]);
  unmount();
});

it("tells the counts again after another turn, though the same person is back with none changed", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const before = send.mock.calls.length;
  // Signed out and in again before this page heard of the first: Rust forgot what was told.
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: ANA + 2 }));
  say({ kind: "look" });
  await settle();
  expect(send.mock.calls.length).toBe(before + 1);
  expect(lastReport()).toMatchObject({ turn: ANA + 2, files: 0 });
  unmount();
});

it("says that there is a text of somebody unknown, and nothing more of it", async () => {
  vi.mocked(windowEditsOpen).mockImplementation(async (hears) => {
    say = hears;
    return opened({ strangers: true });
  });
  const { unmount } = renderHook(useCloseReport);
  await settle();
  expect(toast.info).toHaveBeenCalledTimes(1);
  expect(toast.info.mock.calls[0][0]).toContain("while nobody is signed in");
  unmount();
});

it("tells of a text that is discarded or was saved after all at once", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ texts: [kept] }));
  say({ kind: "look" });
  await settle();
  const before = send.mock.calls.length;
  const why = { code: "internal", message: "keeper cannot delete the copy it kept." };
  send.mockRejectedValueOnce(why);
  act(() => letGo(kept));
  await settle();
  expect(send.mock.calls.length).toBe(before + 1);
  expect(lastReport()).toMatchObject({ ended: [], refused: [{ id: "t", version: 1 }] });
  // That it is not gone from the disk the person hears too, until it is.
  expect(toast.error).toHaveBeenCalledWith(why.message, expect.anything());
  await act(() => vi.advanceTimersByTimeAsync(1_000));
  expect(send.mock.calls.length).toBe(before + 2);
  expect(toast.dismiss).toHaveBeenCalled();
  expect(keptTextsStore.getState().failure).toBeNull();
  unmount();
});

it("keeps what is typed, and is asked again, where nothing answers at first", async () => {
  vi.mocked(windowEditsOpen).mockRejectedValueOnce(new Error("no"));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => store.setDraft({ ...draft, draft: "typed between" }));
  await settle();
  // The very next word asks again, and has its text with it.
  expect(windowEditsOpen).toHaveBeenCalledTimes(2);
  // It was typed while nobody could say whose turn it is, and stays that of nobody known.
  const [told] = reports().filter(({ texts }) => texts.length > 0);
  expect(told).toMatchObject({ turn: UNKNOWN, texts: [{ text: "typed between" }] });
  unmount();
});

it("writes and tells whatever cannot be read, and says so until it can", async () => {
  const unread = "keeper cannot read all of it.";
  vi.mocked(windowEditsOpen).mockImplementation(async (hears) => {
    say = hears;
    return opened({ unread });
  });
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ unread }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  expect(toast.error).toHaveBeenCalledWith(unread, expect.anything());
  const saved = vi.fn(async () => {});
  const forget = writesWhenAsked(saved);
  await act(async () => store.setDraft({ ...draft, draft: "typed now" }));
  say({ kind: "quitting", page: 7, token: 4 });
  await settle();
  expect(saved).toHaveBeenCalled();
  expect(lastReport()?.texts).toMatchObject([{ text: "typed now" }]);
  expect(windowEditsTold).toHaveBeenCalledWith(7, 4, true);
  // Asked for again, and read by then.
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ texts: [kept] }));
  await act(() => vi.advanceTimersByTimeAsync(5_000));
  expect(keptTextsStore.getState().offers).toEqual([kept]);
  expect(toast.dismiss).toHaveBeenCalled();
  forget();
  unmount();
});

it("says that not all is written where a write is refused, and that it waits nowhere", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  send.mockRejectedValue({ code: "internal", message: "the disk is full" });
  await act(async () => store.setDraft({ ...draft, draft: "w" }));
  say({ kind: "quitting", page: 7, token: 5 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 5, false);
  // A chat's draft that Rust refuses is no other thing.
  send.mockResolvedValue(undefined);
  await act(() => vi.advanceTimersByTimeAsync(5_000));
  const chat = vi.mocked(core.saveDraft).mockRejectedValue(new Error("no"));
  await saveDraft("a", "r", "words").catch(() => {});
  say({ kind: "quitting", page: 7, token: 6 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 6, false);
  // It was tried once more, with the same words, and is again.
  expect(chat).toHaveBeenCalledTimes(2);
  chat.mockResolvedValue(undefined);
  say({ kind: "quitting", page: 7, token: 7 });
  await settle();
  expect(chat).toHaveBeenLastCalledWith("a", "r", "words");
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 7, true);
  unmount();
});

it("keeps the words of a note that takes none as keeper ends, until it has them", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const forget = writesWhenAsked(async () =>
    keepNote(ANA, "vault", "note", "# Pier\nthe last word", 2),
  );
  say({ kind: "quitting", page: 7, token: 8 });
  await settle();
  const text = { name: "Note: Pier", text: "# Pier\nthe last word" };
  const [told] = reports().flatMap(({ texts }) => texts);
  expect(told).toMatchObject(text);
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 8, true);
  // The person stayed, and the next save went through.
  noteSaved(ANA, "vault", "note", 2);
  await settle();
  expect(lastReport()?.ended).toEqual([{ id: told.id, version: 1 }]);
  forget();
  unmount();
});
