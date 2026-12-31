import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import {
  ANSWERED_WITHIN_MS,
  claimText,
  STOP_ANSWERED_WITHIN_MS,
  tellBeforeClosing,
  unclaimText,
  WORDS_AFTER_MS,
  WORDS_AT_LEAST_MS,
} from "@/lib/close-report";
import {
  markChatDraftQueued,
  resetDraftWritesForTest,
  saveDraft,
  workBegan,
  workLost,
  writesWhenAsked,
} from "@/lib/draft-writes";
import * as core from "@/lib/ipc/client";
import {
  type EditReport,
  windowClaimText,
  windowEditsLook,
  windowEditsOpen,
  windowEditsTold,
  windowReportEdits,
  windowUnclaimText,
} from "@/lib/ipc/client";
import type { ClaimedTextVm } from "@/lib/ipc/gen/ClaimedTextVm";
import type { EditsWordVm } from "@/lib/ipc/gen/EditsWordVm";
import type { OpenedEditsVm } from "@/lib/ipc/gen/OpenedEditsVm";
import type { ReportEditsVm } from "@/lib/ipc/gen/ReportEditsVm";
import {
  discardDraft,
  keepDraft,
  leaveKeepingDrafts,
  takeDraft,
  useKeptDraft,
} from "@/lib/kept-drafts";
import {
  type HeldFile,
  HeldWords,
  holdFile,
  keptTextsStore,
  letGo,
  resetKeptTextsForTest,
  UNKNOWN,
  untold,
} from "@/lib/kept-texts";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { useCloseReport } from "./use-close-report";

const okReport = (report?: Pick<EditReport, "texts">): ReportEditsVm => ({
  confirmedIds: report ? report.texts.map((text) => text.id) : [],
  failed: [],
  removalError: null,
});

const toast = vi.hoisted(() => ({ error: vi.fn(), info: vi.fn(), dismiss: vi.fn() }));
vi.mock("sonner", () => ({ toast }));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowClaimText: vi.fn(),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  saveDraft: vi.fn(async () => {}),
  windowReportEdits: vi.fn(async (report: EditReport) => ({
    confirmedIds: report.texts.map((text) => text.id),
    failed: [],
    removalError: null,
  })),
  windowUnclaimText: vi.fn(async () => {}),
}));

const [ANA, BO] = [3, 4];
const send = vi.mocked(windowReportEdits);
const reports = () => send.mock.calls.map(([report]) => report);
const lastReport = () => send.mock.lastCall?.[0];
const counts = () => reports().map(({ files, drafts, kinds }) => [files, drafts, kinds]);
const file = { domain: "private", entryId: "a", nodeId: "node" };
const store = leafDraftsStore.getState();
/** The editors of files, by entry: each has its text through one value, also when it speaks late. */
const editors = new Map<string, HeldFile>();
const editor = (entryId = "a") => {
  const held = editors.get(entryId) ?? holdFile(file.domain, entryId, file.nodeId, "private");
  editors.set(entryId, held);
  return held;
};
const write = (words: string, entryId?: string) => {
  editor(entryId).wrote = true;
  editor(entryId).write(words, "");
};
const opened = (more: Partial<OpenedEditsVm> = {}): OpenedEditsVm => ({
  page: 7,
  turn: ANA,
  texts: [],
  ofNobody: false,
  strangers: false,
  unread: null,
  ...more,
});
const kept = { ...file, id: "t", version: 1, name: "a", text: "kept", baseText: "", at: 0 };
let say: (word: EditsWordVm) => void;
/** What waits is another now, or whoever is here. */
const look = (turn: number) => say({ kind: "look", turn });
/** Let everything that waits for an answer have it. */
const settle = async () => {
  for (let turn = 0; turn < 5; turn += 1) await act(() => vi.advanceTimersByTimeAsync(0));
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  resetDraftWritesForTest();
  editors.clear();
  toast.error.mockClear();
  toast.info.mockClear();
  toast.dismiss.mockClear();
  send.mockReset().mockImplementation(async (report) => okReport(report));
  vi.mocked(core.saveDraft).mockReset().mockResolvedValue(undefined);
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
  const session = { key: "session", kind: "session", text: "private" } as const;
  await act(async () => {
    editor().comments = [
      {
        id: "one",
        fileLink: "private",
        fileName: "private",
        quote: "private",
        note: "private",
        anchor: { kind: "line", line: 1 },
      },
    ];
  });
  await settle();
  await act(async () => {
    write("first");
    editor().comments = [];
  });
  await settle();
  // In one render from the file to the composer: the zero between them is told to nobody.
  let keptSession: ReturnType<typeof keepDraft> | undefined;
  await act(async () => {
    editor().discard();
    keptSession = keepDraft(session);
  });
  await settle();
  await act(async () => {
    if (keptSession) discardDraft(keptSession);
  });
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
  send.mockImplementation(
    (report) => new Promise((done) => answers.push(() => done(okReport(report)))),
  );
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => write("a"));
  await settle();
  await act(async () => write("b", "b"));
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
  await act(async () => write("w"));
  await settle();
  expect(lastReport()?.texts[0]).toMatchObject({ text: "w", version: 1 });
  const before = send.mock.calls.length;
  await act(async () => write("wo"));
  await act(() => vi.advanceTimersByTimeAsync(WORDS_AFTER_MS - 1));
  expect(send).toHaveBeenCalledTimes(before);
  await act(() => vi.advanceTimersByTimeAsync(1));
  expect(lastReport()?.texts[0].text).toBe("wo");
  for (let at = 0; at < WORDS_AT_LEAST_MS; at += 100) {
    await act(async () => write(`wo${at}`));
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
  await act(async () => write("w"));
  await settle();
  expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('"private"'), expect.anything());
  expect(toast.error).toHaveBeenCalledWith(
    expect.stringContaining("this computer's disk is full"),
    expect.anything(),
  );
  expect(keptTextsStore.getState().failure).toContain('"private"');
  expect(keptTextsStore.getState().failedDrafts).toEqual([
    expect.objectContaining({ name: "private", reason: full.message }),
  ]);
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(toast.error).toHaveBeenCalledTimes(1);
  const tried = send.mock.calls.length;
  expect(tried).toBeLessThan(20);
  // Every try has the text with it, until one succeeds.
  expect(lastReport()?.texts).toMatchObject([{ text: "w" }]);
  send.mockImplementation(async (report) => okReport(report));
  await act(() => vi.advanceTimersByTimeAsync(5_000));
  expect(send).toHaveBeenCalledTimes(tried + 1);
  expect(toast.dismiss).toHaveBeenCalled();
  expect(keptTextsStore.getState().failure).toBeNull();
  expect(keptTextsStore.getState().failedDrafts).toEqual([]);
  await act(() => vi.advanceTimersByTimeAsync(60_000));
  expect(send).toHaveBeenCalledTimes(tried + 1);
  unmount();
});

it("says that it is ready only once the notes and the texts are written", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let saved = () => {};
  const forget = writesWhenAsked(
    () => new Promise<void>((done) => (saved = done)),
    () => [],
  );
  await act(async () => write("w"));
  await settle();
  await act(async () => write("the last word"));
  let onDisk = () => {};
  send.mockImplementation(
    (report) => new Promise((done) => (onDisk = () => done(okReport(report)))),
  );
  say({ kind: "quitting", page: 7, token: 3 });
  await settle();
  // The text does not wait for the note, and the answer waits for both.
  expect(lastReport()?.texts[0].text).toBe("the last word");
  saved();
  await settle();
  expect(windowEditsTold).not.toHaveBeenCalled();
  onDisk();
  await settle();
  expect(windowEditsTold).toHaveBeenCalledWith(7, 3, true, [expect.any(String)], undefined);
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
  look(BO);
  await settle();
  expect(windowEditsLook).toHaveBeenCalledWith(8);
  expect(keptTextsStore.getState()).toMatchObject({ turn: BO, offers: [] });
  unmount();
});

it("ends a discarded text before its window closes, and waits for no Rust that is gone", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => write("w"));
  await settle();
  let taken = () => {};
  send.mockImplementationOnce(
    (report) => new Promise((done) => (taken = () => done(okReport(report)))),
  );
  editor().discard();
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
  await act(async () => write("w"));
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
  await act(async () => write("w"));
  await act(() => vi.advanceTimersByTimeAsync(10_000));
  expect(send).toHaveBeenCalledTimes(before);
});

it("goes by the answer it asked for last, whichever comes last", async () => {
  const answers: ((answer: OpenedEditsVm) => void)[] = [];
  vi.mocked(windowEditsLook).mockImplementation(() => new Promise((done) => answers.push(done)));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  look(ANA);
  look(ANA);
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

it("conceals the old turn synchronously on Look(BO) and still flushes its words under ANA (Blocker 2)", async () => {
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: BO }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => write("hers"));
  // A word that waits for its pause as somebody else comes is still sent under ANA.
  await act(async () => write("hers, on"));
  const order: string[] = [];
  send.mockImplementation(async (report) => {
    for (const { text } of report.texts) {
      order.push(`${report.turn} ${text}, ${keptTextsStore.getState().turn}`);
    }
    return okReport(report);
  });
  // Before any await or timer, Look(BO) must synchronously flip turn, bump editors, and clear drafts!
  const beforeEditors = keptTextsStore.getState().editors;
  act(() => look(BO));
  expect(keptTextsStore.getState()).toMatchObject({
    turn: BO,
    editors: beforeEditors + 1,
    offers: [],
  });
  expect(store.listDrafts()).toEqual([]);
  await settle();
  expect(order).toEqual([`${ANA} hers, on, ${BO}`]);
  const { id } = reports().flatMap(({ texts }) => texts)[0];
  // Her editor closes late, and says its last word.
  await act(async () => write("hers, and more"));
  await settle();
  const last = { id, text: "hers, and more", version: 3 };
  expect(lastReport()).toMatchObject({ turn: ANA, texts: [last], ended: [] });
  expect(store.listDrafts()).toEqual([]);
  // The counts of his time are zero.
  const his = reports().filter(({ turn }) => turn === BO);
  expect(his[his.length - 1]).toMatchObject({ files: 0, texts: [] });
  unmount();
});

it("clears a pre-answer recording draft and invalidates pending open reply on Look(BO) (Blocker 2)", async () => {
  let resolveOpen = (_: OpenedEditsVm) => {};
  vi.mocked(windowEditsOpen).mockImplementationOnce(async (hears) => {
    say = hears;
    return await new Promise<OpenedEditsVm>((done) => {
      resolveOpen = done;
    });
  });
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: BO, texts: [] }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  expect(keptTextsStore.getState().turn).toBeNull();
  // Keep a recording draft before the initial windowEditsOpen resolves.
  keepDraft({ key: "recording-note s1", kind: "note", text: "pre-answer note", device: true });
  // Look(BO) arrives while open is still pending: must synchronously advance turn, clear kept, rescue under UNKNOWN.
  act(() => look(BO));
  expect(keptTextsStore.getState()).toMatchObject({ turn: BO, editors: 1, offers: [] });
  expect(untold()).toMatchObject([
    { turn: UNKNOWN, texts: [expect.objectContaining({ text: "pre-answer note" })] },
  ]);
  // Late stale open reply for ANA must be ignored!
  resolveOpen(opened({ page: 7, turn: ANA, texts: [kept] }));
  await settle();
  expect(keptTextsStore.getState()).toMatchObject({ turn: BO, offers: [] });
  unmount();
});

it("bumps editors on pre-answer Look(99) and never attributes mounted editor drafts to turn 99 (B2)", async () => {
  vi.mocked(windowEditsOpen).mockImplementationOnce(async (hears) => {
    say = hears;
    return await new Promise<OpenedEditsVm>(() => {});
  });
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: 99, texts: [] }));
  const report = renderHook(useCloseReport);
  await settle();
  expect(keptTextsStore.getState().turn).toBeNull();
  const initialEditors = keptTextsStore.getState().editors;

  // Mount BOTH session and node editors (as in SessionView / NodeHeader) that hold text until unmount.
  let sessionTyped = "";
  let nodeTyped = "";
  const mounted = renderHook(() => {
    const bindSession = useKeptDraft(() =>
      sessionTyped === ""
        ? null
        : { key: "session-pre-answer", kind: "session", text: sessionTyped },
    );
    const bindNode = useKeptDraft(() =>
      nodeTyped === "" ? null : { key: "node-pre-answer", kind: "node", text: nodeTyped },
    );
    return { bindSession, bindNode };
  });
  // User types before initial open resolves, binding both editors synchronously.
  sessionTyped = "pre-answer session text";
  nodeTyped = "pre-answer node edit";
  act(() => {
    mounted.result.current.bindSession();
    mounted.result.current.bindNode();
  });

  // Look(99) arrives BEFORE unmount: editors generation MUST bump immediately and BOTH pre-answer
  // drafts MUST survive under UNKNOWN (never dropped and never attributed to turn 99)!
  act(() => look(99));
  expect(keptTextsStore.getState().turn).toBe(99);
  expect(keptTextsStore.getState().editors).toBe(initialEditors + 1);
  expect(untold().find((u) => u.turn === UNKNOWN)?.texts).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ text: "pre-answer session text" }),
      expect.objectContaining({ text: "pre-answer node edit" }),
    ]),
  );

  // Even if leaveKeepingDrafts unmounts those editors afterwards, words stay under UNKNOWN, never 99!
  act(() => leaveKeepingDrafts(() => mounted.unmount()));
  expect(takeDraft("session-pre-answer")).toBeNull();
  expect(takeDraft("node-pre-answer")).toBeNull();
  expect(untold().filter((u) => u.turn === 99)).toEqual([]);
  report.unmount();
});

it("forces an editors bump on pre-answer Look(99) and preserves unbound mounted drafts under UNKNOWN (B2)", async () => {
  vi.mocked(windowEditsOpen).mockImplementationOnce(async (hears) => {
    say = hears;
    return await new Promise<OpenedEditsVm>(() => {});
  });
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: 99, texts: [] }));
  const report = renderHook(useCloseReport);
  await settle();
  expect(keptTextsStore.getState().turn).toBeNull();
  const initialEditors = keptTextsStore.getState().editors;

  // Mount an editor without calling bind(): Look(99) arriving before open MUST still bump editors
  // and rescue the mounted pre-answer draft under UNKNOWN!
  let typed = "unbound pre-answer text";
  const mounted = renderHook(() => {
    useKeptDraft(() =>
      typed === "" ? null : { key: "unbound-pre-answer", kind: "session", text: typed },
    );
  });
  act(() => look(99));
  expect(keptTextsStore.getState().turn).toBe(99);
  expect(keptTextsStore.getState().editors).toBe(initialEditors + 1);
  expect(untold().find((u) => u.turn === UNKNOWN)?.texts).toContainEqual(
    expect.objectContaining({ text: "unbound pre-answer text" }),
  );
  act(() => leaveKeepingDrafts(() => mounted.unmount()));
  expect(takeDraft("unbound-pre-answer")).toBeNull();
  expect(untold().filter((u) => u.turn === 99)).toEqual([]);
  typed = "";
  report.unmount();
});

it("deduplicates overlapping claim requests across mounts and passes claimToken to unclaim (B3)", async () => {
  vi.mocked(windowClaimText).mockReset();
  vi.mocked(windowUnclaimText).mockClear();
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let resolveClaim = (_: ClaimedTextVm | null) => {};
  vi.mocked(windowClaimText).mockReturnValueOnce(new Promise((done) => (resolveClaim = done)));

  // Two overlapping mounts request the exact same offer before Rust answers.
  const first = claimText(kept, ANA);
  const second = claimText(kept, ANA);
  await settle();
  expect(windowClaimText).toHaveBeenCalledTimes(1);

  resolveClaim({ claimToken: 42, text: kept });
  await settle();
  // First caller is superseded (receives null -> never sends a stale unclaim); second owns token 42!
  expect(await first).toBeNull();
  expect(await second).toEqual({ claimToken: 42, text: kept });
  expect(windowUnclaimText).not.toHaveBeenCalled();

  await unclaimText(kept, ANA, 42);
  expect(windowUnclaimText).toHaveBeenCalledWith(7, ANA, kept.id, 42);
  unmount();
});

it("cleans up a rejected claim without emitting an unhandledRejection (Minor #12)", async () => {
  vi.mocked(windowClaimText).mockReset();
  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => unhandled.push(reason);
  process.on("unhandledRejection", onUnhandled);
  const { unmount } = renderHook(useCloseReport);
  try {
    await settle();
    vi.mocked(windowClaimText).mockRejectedValueOnce(new Error("claim ipc failed"));
    await expect(claimText(kept, ANA)).rejects.toThrow("claim ipc failed");
    await settle();
    expect(unhandled).toEqual([]);
    // Entry was cleaned up so a subsequent retry issues a fresh IPC call.
    vi.mocked(windowClaimText).mockResolvedValueOnce({ claimToken: 99, text: kept });
    expect(await claimText(kept, ANA)).toEqual({ claimToken: 99, text: kept });
    expect(windowClaimText).toHaveBeenCalledTimes(2);
  } finally {
    process.off("unhandledRejection", onUnhandled);
    unmount();
  }
});

it("submits synchronously rescued dirty notes on Quitting within one shared deadline even when save hangs (B4)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const noteHeld = new HeldWords("note:v1", "n1", () => "Note: hung");
  // Simulate a dirty note writer whose save hangs forever, rescuing synchronously before its await.
  const forget = writesWhenAsked(
    async () => {
      noteHeld.rescue("hung note words", 1, true, "old");
      await new Promise<void>(() => {});
    },
    () => [],
  );

  say({ kind: "quitting", page: 7, token: 15 });
  // Within 50 ms (nowhere near 3 s), the dirty note has ALREADY been submitted to Rust!
  await act(() => vi.advanceTimersByTimeAsync(50));
  expect(
    reports().some((r) => r.texts.some((t) => t.text === "hung note words" && t.entryId === "n1")),
  ).toBe(true);
  expect(untold()).toEqual([]);

  // The entire stop finishes within the single shared STOP_ANSWERED_WITHIN_MS (2 s) budget!
  await act(() => vi.advanceTimersByTimeAsync(STOP_ANSWERED_WITHIN_MS));
  expect(windowEditsTold).toHaveBeenCalledWith(7, 15, false, [expect.any(String)], undefined);
  forget();
  unmount();
});

it("bounds multi-turn shutdown reports by one shared STOP_ANSWERED_WITHIN_MS deadline (B4)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  // Create untold work across two turns (ANA and BO) while reports hang.
  send.mockImplementation(() => new Promise(() => {}));
  await act(async () => write("ana turn words"));
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: BO }));
  act(() => look(BO));
  editors.clear();
  await act(async () => write("bo turn words"));

  say({ kind: "quitting", page: 7, token: 16 });
  // Must complete within ONE shared 2 s deadline, NOT 2 * 2 s = 4 s!
  await act(() => vi.advanceTimersByTimeAsync(STOP_ANSWERED_WITHIN_MS + 50));
  expect(windowEditsTold).toHaveBeenCalledWith(
    7,
    16,
    false,
    undefined,
    [expect.objectContaining({ name: "private" })],
    BO,
  );
  unmount();
});

it("flushes earlier turn Ana v2 in parallel on Quitting even when active turn Bo hangs (B4)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  // Ana v1 report hangs in background.
  send.mockImplementationOnce(() => new Promise(() => {}));
  await act(async () => write("ana v1"));
  await settle();
  // Ana types v2, then Bo arrives via Look(BO) and edits while Bo's report IPC hangs forever.
  await act(async () => write("ana v2"));
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: BO }));
  act(() => look(BO));
  editors.clear();
  await act(async () => write("bo v1"));

  // During shutdown, Bo's report hangs while Ana's IPC succeeds immediately.
  send.mockImplementation(async (report) => {
    if (report.turn === BO) return await new Promise<ReportEditsVm>(() => {});
    return okReport(report);
  });
  say({ kind: "quitting", page: 7, token: 17 });
  // Ana v2 MUST be sent immediately in parallel without being starved by hung Bo!
  await act(() => vi.advanceTimersByTimeAsync(50));
  expect(
    reports().some(
      (r) => r.turn === ANA && r.texts.some((t) => t.text === "ana v2" && t.version === 2),
    ),
  ).toBe(true);
  expect(untold().filter((u) => u.turn === ANA)).toEqual([]);

  // Entire stop still finishes within the single shared 2 s deadline.
  await act(() => vi.advanceTimersByTimeAsync(STOP_ANSWERED_WITHIN_MS));
  expect(windowEditsTold).toHaveBeenCalledWith(
    7,
    17,
    false,
    undefined,
    [expect.objectContaining({ name: "private" })],
    BO,
  );
  unmount();
});

it("flushes latest words immediately on shutdown within 3 s even when an earlier report hangs (Blocker 4a)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  // First report hangs forever (lost reply).
  send.mockImplementationOnce(() => new Promise(() => {}));
  await act(async () => write("one"));
  await settle();
  // User types newer words right after, then SIGTERM / Quitting arrives 1.7 s later.
  await act(() => vi.advanceTimersByTimeAsync(200));
  await act(async () => write("one two"));
  await act(() => vi.advanceTimersByTimeAsync(1_500));
  // Shutdown send succeeds immediately when Rust receives it.
  send.mockImplementation(async (report) => okReport(report));
  say({ kind: "quitting", page: 7, token: 9 });
  // Advance only 100 ms (well inside Rust's 3 s stop budget, NOT waiting for the 5 s timeout!).
  await act(() => vi.advanceTimersByTimeAsync(100));
  await settle();
  expect(windowEditsTold).toHaveBeenCalledWith(7, 9, true, [expect.any(String)], undefined);
  expect(reports().some((r) => r.texts.some((t) => t.text === "one two" && t.version === 2))).toBe(
    true,
  );
  expect(untold()).toEqual([]);
  unmount();
});

it("keeps Look refresh independent of retry backoff on full disk with a loose text (Blocker 4b)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: ANA, texts: [] }));
  const full = { code: "internal", message: "this computer's disk is full" };
  send.mockRejectedValue(full);
  const loose = new HeldWords("note:v", "n1", () => "Note: loose");
  await act(async () => loose.rescue("stuck on full disk", 1, false));
  await settle();
  const afterFirst = send.mock.calls.length;
  // Simulate repeated Look broadcasts on the same turn while backoff is active.
  for (let i = 0; i < 5; i += 1) {
    act(() => look(ANA));
    await settle();
  }
  // Look refreshed offers without cancelling backoff or triggering extra immediate report retries!
  expect(send.mock.calls.length).toBe(afterFirst);
  // Backoff retry still fires on its own schedule (250 ms for first retry, then 5 000 ms).
  await act(() => vi.advanceTimersByTimeAsync(250));
  expect(send.mock.calls.length).toBe(afterFirst + 1);
  await act(() => vi.advanceTimersByTimeAsync(2_000));
  expect(send.mock.calls.length).toBe(afterFirst + 1);
  unmount();
});

it("goes down though the last turn's words cannot be written", async () => {
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: BO }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  send.mockImplementation(() => new Promise(() => {}));
  await act(async () => write("hers"));
  look(BO);
  await act(() => vi.advanceTimersByTimeAsync(2_000));
  expect(keptTextsStore.getState().turn).toBe(BO);
  expect(store.listDrafts()).toEqual([]);
  // That report is never answered. What he types is told all the same, and hers once more: Rust takes the
  // same id and version twice as it takes them once.
  const [{ id, version }] = reports().flatMap(({ texts }) => texts);
  send.mockImplementation(async (report) => okReport(report));
  editors.clear();
  await act(async () => write("his"));
  await act(() => vi.advanceTimersByTimeAsync(ANSWERED_WITHIN_MS));
  const after = reports().slice(-3);
  expect(after).toContainEqual(
    expect.objectContaining({ turn: BO, texts: [expect.objectContaining({ text: "his" })] }),
  );
  expect(after.find(({ turn }) => turn === ANA)?.texts).toMatchObject([{ id, version }]);
  expect(untold()).toEqual([]);
  unmount();
});

it.each([
  ["is refused", () => Promise.reject(new Error("no"))],
  ["is never answered", () => new Promise<never>(() => {})],
])("takes the last person's editors down at once where the look %s, and looks again", async (_, answer) => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => write("hers"));
  await settle();
  vi.mocked(windowEditsLook).mockClear().mockImplementation(answer);
  look(BO);
  await settle();
  expect(keptTextsStore.getState()).toMatchObject({ turn: BO, editors: 1, offers: [] });
  expect(store.listDrafts()).toEqual([]);
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: BO, texts: [kept] }));
  await act(() => vi.advanceTimersByTimeAsync(2 * ANSWERED_WITHIN_MS));
  expect(keptTextsStore.getState().offers).toEqual([kept]);
  unmount();
});

it("goes on without an opening that is never answered, and by the newest number it hears of", async () => {
  let late = (_: OpenedEditsVm) => {};
  vi.mocked(windowEditsLook)
    .mockReset()
    .mockResolvedValue(opened({ page: 9 }));
  vi.mocked(windowEditsOpen)
    .mockReturnValueOnce(new Promise((done) => (late = done)))
    .mockImplementation(async (hears) => {
      say = hears;
      return opened({ page: 9 });
    });
  const { unmount } = renderHook(useCloseReport);
  await settle();
  await act(async () => write("typed while nothing answers"));
  await act(() => vi.advanceTimersByTimeAsync(ANSWERED_WITHIN_MS + 500));
  // The words are told, and as nobody's: whose turn it was, nobody could say.
  const told = reports().find(({ texts }) => texts.length > 0);
  expect(told).toMatchObject({ page: 9, turn: UNKNOWN });
  // The first one answers after all: that page is no more.
  late(opened({ page: 7, turn: ANA, texts: [kept] }));
  await settle();
  expect(keptTextsStore.getState().offers).toEqual([]);
  editors.clear();
  await act(async () => write("on"));
  await settle();
  expect(lastReport()).toMatchObject({ page: 9, turn: ANA, texts: [{ text: "on" }] });
  unmount();
});

it("tells everybody else's words though those of one turn are refused", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const no = { code: "internal", message: "no" };
  send.mockRejectedValue(no);
  // Three people, and the disk takes nothing for as long as the first two are here.
  await act(async () => write("hers"));
  for (const [turn, words] of [
    [BO, "his"],
    [BO + 1, "theirs"],
  ] as const) {
    vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn }));
    look(turn);
    await settle();
    editors.clear();
    await act(async () => write(words));
    await settle();
  }
  expect(untold()).toHaveLength(3);
  // Then all but the first one's.
  send.mockImplementation(async (report) => {
    if (report.turn === ANA && report.texts.length > 0) throw no;
    return okReport(report);
  });
  await act(() => vi.advanceTimersByTimeAsync(ANSWERED_WITHIN_MS));
  expect(untold()).toMatchObject([{ turn: ANA, texts: [{ text: "hers" }] }]);
  unmount();
});

it("takes no report's late answer for that of newer words", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let late = () => {};
  send.mockImplementationOnce(
    (report) => new Promise((done) => (late = () => done(okReport(report)))),
  );
  await act(async () => write("one"));
  await act(() => vi.advanceTimersByTimeAsync(100));
  send.mockRejectedValue({ code: "internal", message: "the disk is full" });
  await act(async () => write("one two"));
  await act(() => vi.advanceTimersByTimeAsync(ANSWERED_WITHIN_MS));
  late();
  await settle();
  expect(untold()).toMatchObject([{ turn: ANA, texts: [{ text: "one two", version: 2 }] }]);
  send.mockImplementation(async (report) => okReport(report));
  await act(() => vi.advanceTimersByTimeAsync(ANSWERED_WITHIN_MS));
  expect(untold()).toEqual([]);
  unmount();
});

it("tells the counts again after another turn, though the same person is back with none changed", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const before = send.mock.calls.length;
  // Signed out and in again before this page heard of the first: Rust forgot what was told.
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ turn: ANA + 2 }));
  look(ANA + 2);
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
  look(ANA);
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
  await act(async () => write("typed between"));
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
  const forget = writesWhenAsked(saved, () => []);
  await act(async () => write("typed now"));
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
  await act(async () => write("w"));
  say({ kind: "quitting", page: 7, token: 5 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(
    7,
    5,
    false,
    undefined,
    [expect.objectContaining({ name: "private", reason: "the disk is full" })],
    ANA,
  );
  // A chat's draft that Rust refuses is no other thing.
  send.mockImplementation(async (report) => okReport(report));
  await act(() => vi.advanceTimersByTimeAsync(5_000));
  const chat = vi.mocked(core.saveDraft).mockRejectedValue(new Error("no"));
  await saveDraft("a", "r", "words").catch(() => {});
  say({ kind: "quitting", page: 7, token: 6 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(
    7,
    6,
    false,
    undefined,
    [expect.objectContaining({ id: "chat:a\u0000r", name: "Chat draft (r)", reason: "no" })],
    ANA,
  );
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
  const note = new HeldWords("note:vault", "note", () => "Note: Pier");
  const forget = writesWhenAsked(
    async () => note.rescue("# Pier\nthe last word", 2, true),
    () => [],
  );
  say({ kind: "quitting", page: 7, token: 8 });
  await settle();
  const text = { name: "Note: Pier", text: "# Pier\nthe last word" };
  const [told] = reports().flatMap(({ texts }) => texts);
  expect(told).toMatchObject(text);
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 8, true, [told.id], undefined);
  // The person stayed, and the next save went through.
  note.saved(2);
  await settle();
  expect(lastReport()?.ended).toEqual([{ id: told.id, version: 2 }]);
  forget();
  unmount();
});

it.each([
  "quitting",
  "locking",
] as const)("%s: does not say that all is written where one that was asked says no", async (kind) => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let answer: unknown = false;
  const forget = writesWhenAsked(
    async () => {
      if (answer instanceof Error) throw answer;
      return answer;
    },
    () => [],
  );
  say({ kind, page: 7, token: 31 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 31, false);
  answer = new Error("the disk is full");
  say({ kind, page: 7, token: 32 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 32, false);
  answer = true;
  say({ kind, page: 7, token: 33 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 33, true);
  forget();
  unmount();
});

it("flushes with reason 'lock' on EditsWordVm::Locking and confirms or names failed drafts (E01-REQ-23, E01-REQ-24)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const reasons: string[] = [];
  const note = new HeldWords("note:vault", "n-lock", () => "Note: Lock Draft");
  const forget = writesWhenAsked(
    (reason) => {
      reasons.push(reason);
      note.rescue("typed right before lock", 1, true, "old");
    },
    () => [],
  );

  // Case 1: Lock succeeds and confirms via windowEditsTold with confirmedIds.
  say({ kind: "locking", page: 7, token: 21 });
  await settle();
  expect(reasons).toEqual(["lock"]);
  const confirmedText = reports()
    .flatMap((r) => r.texts)
    .find((t) => t.name === "Note: Lock Draft");
  expect(confirmedText).toBeDefined();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 21, true, [confirmedText?.id], undefined);

  // Case 2: Disk full during lock names the exact failed draft and never confirms.
  note.rescue("second edit on full disk", 2, true, "old");
  send.mockImplementation(async (report) => ({
    confirmedIds: [],
    failed: report.texts.map((t) => ({
      id: t.id,
      name: t.name,
      reason: "this computer's disk is full",
    })),
    removalError: null,
  }));
  say({ kind: "locking", page: 7, token: 22 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(
    7,
    22,
    false,
    undefined,
    [
      expect.objectContaining({
        id: confirmedText?.id,
        name: "Note: Lock Draft",
        reason: "this computer's disk is full",
      }),
    ],
    ANA,
  );
  expect(keptTextsStore.getState().failedDrafts).toEqual([
    expect.objectContaining({
      name: "Note: Lock Draft",
      reason: "this computer's disk is full",
    }),
  ]);
  expect(untold()).toMatchObject([
    { turn: ANA, texts: [expect.objectContaining({ text: "second edit on full disk" })] },
  ]);
  forget();
  unmount();
});

it("confirms good drafts and keeps + names the failed draft on partial ENOSPC failure (E01-REQ-24)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const good = new HeldWords("note:v", "good-id", () => "Good Note");
  const bad = new HeldWords("note:v", "bad-id", () => "Full-Disk Note");
  send.mockImplementation(async (report) => ({
    confirmedIds: report.texts.filter((t) => t.name === "Good Note").map((t) => t.id),
    failed: report.texts
      .filter((t) => t.name === "Full-Disk Note")
      .map((t) => ({
        id: t.id,
        name: t.name,
        reason: "this computer's disk is full",
      })),
    removalError: null,
  }));

  await act(async () => {
    good.rescue("saved cleanly", 1, true);
    bad.rescue("stays in memory", 1, true);
  });
  await settle();

  // Good Note is confirmed (removed from untold); Full-Disk Note stays in memory and is named!
  expect(untold()).toMatchObject([
    {
      turn: ANA,
      texts: [expect.objectContaining({ name: "Full-Disk Note", text: "stays in memory" })],
    },
  ]);
  expect(keptTextsStore.getState().failedDrafts).toEqual([
    expect.objectContaining({ name: "Full-Disk Note", reason: "this computer's disk is full" }),
  ]);
  expect(keptTextsStore.getState().failure).toContain('"Full-Disk Note"');

  // Once space returns, retry confirms Full-Disk Note and clears failedDrafts.
  send.mockImplementation(async (report) => okReport(report));
  await act(() => vi.advanceTimersByTimeAsync(1_000));
  expect(untold()).toEqual([]);
  expect(keptTextsStore.getState().failedDrafts).toEqual([]);
  expect(keptTextsStore.getState().failure).toBeNull();
  unmount();
});

it("clears failedDrafts on turn switch and rejects late old-turn failures without leaking titles (Bloker 5)", async () => {
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: BO }));
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let rejectAna = (_err: unknown) => {};
  send.mockImplementationOnce(
    () =>
      new Promise<ReportEditsVm>((_, reject) => {
        rejectAna = reject;
      }),
  );
  const anaSecret = new HeldWords("note:v", "ana-note", () => "Ana private note title");
  await act(async () => anaSecret.rescue("ana private body", 1, true));
  await settle();

  // Also fail an immediate write first so Ana sees her own failure banner before switching.
  send.mockRejectedValue({ code: "internal", message: "disk full" });
  const anaChat = vi.mocked(core.saveDraft).mockRejectedValue(new Error("chat disk full"));
  await saveDraft("a", "r-ana", "ana secret chat", "Chat: Ana Private").catch(() => {});
  expect(keptTextsStore.getState().failedDrafts).toEqual(
    expect.arrayContaining([expect.objectContaining({ name: "Chat: Ana Private" })]),
  );

  // Switch to Bo: failures AND the infinite-duration Sonner toast MUST clear immediately, and
  // Ana's late rejection + retries MUST NOT leak!
  toast.error.mockClear();
  toast.dismiss.mockClear();
  act(() => look(BO));
  expect(keptTextsStore.getState().turn).toBe(BO);
  expect(keptTextsStore.getState().failedDrafts).toEqual([]);
  expect(keptTextsStore.getState().failure).toBeNull();
  expect(toast.dismiss).toHaveBeenCalledWith("kept-text");

  // Ana's late IPC failure arrives after turn switch, and retry timer fires.
  rejectAna({ code: "internal", message: "disk full" });
  await act(() => vi.advanceTimersByTimeAsync(6_000));
  expect(keptTextsStore.getState().failedDrafts).toEqual([]);
  expect(keptTextsStore.getState().failure).toBeNull();
  expect(toast.error).not.toHaveBeenCalled();

  // On Bo's lock, all is false (Ana still untold) yet Ana's titles NEVER appear in Bo's failed list!
  say({ kind: "locking", page: 7, token: 30 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 30, false);
  anaChat.mockResolvedValue(undefined);
  unmount();
});

it("re-checks mounted useKeptDraft editors after async IPC so mid-flush edits are never missed (Bloker 7)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let typed = "first version";
  let version = 1;
  const words = new HeldWords("session", "sess-mid-ipc", () => "Agent session: Live");
  const mounted = renderHook(() => {
    useKeptDraft(() => ({
      key: "sess-mid-ipc",
      kind: "session",
      text: typed,
      name: "Agent session: Live",
      words,
      version,
    }));
  });

  // First flush IPC pauses while the user types a newer version into the mounted editor!
  let resolveFirst = () => {};
  send.mockImplementationOnce(
    (report) =>
      new Promise<ReportEditsVm>((done) => {
        resolveFirst = () => done(okReport(report));
      }),
  );

  say({ kind: "locking", page: 7, token: 31 });
  await settle();
  expect(lastReport()?.texts).toMatchObject([{ text: "first version", version: 1 }]);
  expect(windowEditsTold).not.toHaveBeenCalled();

  // User types while IPC is still in flight.
  typed = "second version typed mid-ipc";
  version = 2;
  resolveFirst();
  await settle();

  // Flush MUST detect the mid-IPC edit, rescue it, flush v2, and only then ACK `all = true`!
  expect(
    reports().some((r) =>
      r.texts.some((t) => t.text === "second version typed mid-ipc" && t.version === 2),
    ),
  ).toBe(true);
  expect(untold()).toEqual([]);
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 31, true, [expect.any(String)], undefined);
  mounted.unmount();
  unmount();
});

it("distinguishes two failed drafts sharing the same name by id in windowEditsTold (Bloker 8)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const one = new HeldWords("note:v", "id-one", () => "Untitled");
  const two = new HeldWords("note:v", "id-two", () => "Untitled");
  send.mockImplementation(async (report) => ({
    confirmedIds: [],
    failed: report.texts.map((t) => ({
      id: t.id,
      name: t.name,
      reason: "this computer's disk is full",
    })),
    removalError: null,
  }));
  await act(async () => {
    one.rescue("first untitled", 1, true);
    two.rescue("second untitled", 1, true);
  });
  await settle();
  expect(keptTextsStore.getState().failedDrafts).toHaveLength(2);
  const [firstFailed, secondFailed] = keptTextsStore.getState().failedDrafts;
  expect(firstFailed.id).not.toBe(secondFailed.id);
  expect(firstFailed.name).toBe("Untitled");
  expect(secondFailed.name).toBe("Untitled");

  say({ kind: "locking", page: 7, token: 32 });
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(
    7,
    32,
    false,
    undefined,
    [
      expect.objectContaining({ id: firstFailed.id, name: "Untitled" }),
      expect.objectContaining({ id: secondFailed.id, name: "Untitled" }),
    ],
    ANA,
  );
  unmount();
});

it("surfaces failed chat draft writes in the shared failedDrafts alert and clears on recovery (Important 4)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  const chat = vi.mocked(core.saveDraft).mockRejectedValueOnce(new Error("ENOSPC"));
  await saveDraft("a", "r-general", "hello room", "Chat: General").catch(() => {});
  expect(keptTextsStore.getState().failedDrafts).toEqual([
    { id: "chat:a\u0000r-general", name: "Chat: General", reason: "ENOSPC" },
  ]);
  expect(keptTextsStore.getState().failure).toContain('"Chat: General"');

  chat.mockResolvedValueOnce(undefined);
  await saveDraft("a", "r-general", "hello room", "Chat: General");
  expect(keptTextsStore.getState().failedDrafts).toEqual([]);
  expect(keptTextsStore.getState().failure).toBeNull();
  unmount();
});

it("does not publish an earlier turn's failure collected before a turn switch in a multi-turn report (R2 Bloker 4)", async () => {
  // Keep `windowEditsLook` returning ANA until we explicitly switch to BO so an automatic
  // `lookLater(0)` refresh after UNKNOWN resolves cannot flip the turn prematurely.
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: ANA }));
  // Seed an earlier UNKNOWN-turn draft before opening on ANA so `one()` iterates TWO turns
  // in a single run: ANA (sorted first, fails while ANA is active) and UNKNOWN (pauses across Look(BO)).
  const pre = new HeldWords("note:v", "unknown-slow", () => "Pre-answer");
  pre.rescue("pre-answer text", 1, true);
  let resolveUnknown = () => {};
  send.mockImplementation((report) => {
    if (report.turn === ANA && report.texts.length > 0) {
      return Promise.reject({ code: "internal", message: "disk full" });
    }
    if (report.turn === UNKNOWN && report.texts.length > 0) {
      return new Promise<ReportEditsVm>((done) => {
        resolveUnknown = () => done(okReport(report));
      });
    }
    return Promise.resolve(okReport(report));
  });

  const { unmount } = renderHook(useCloseReport);
  await settle();
  // First `one()` is now paused on UNKNOWN; complete it after adding ANA's failing text so the
  // next `one()` runs BOTH turns in one loop: ANA fails immediately while active, then UNKNOWN pauses.
  const anaNote = new HeldWords("note:v", "ana-slow", () => "Ana Secret In Multi-Turn");
  await act(async () => {
    anaNote.rescue("ana private", 1, true);
    // Advance UNKNOWN to v2 so UNKNOWN stays in `untold()` for the next `one()` pass alongside ANA.
    pre.rescue("pre-answer text v2", 2, true);
  });
  resolveUnknown();
  await settle();

  // Verify we are STILL on ANA while `one()` has failed ANA and is paused awaiting UNKNOWN v2.
  expect(keptTextsStore.getState().turn).toBe(ANA);
  // Switch to BO BEFORE UNKNOWN resolves: toast must dismiss unconditionally, and resolving UNKNOWN
  // must NOT publish ANA's captured failure into BO's store or toast!
  vi.mocked(windowEditsLook).mockResolvedValue(opened({ page: 7, turn: BO }));
  toast.error.mockClear();
  toast.dismiss.mockClear();
  act(() => look(BO));
  expect(keptTextsStore.getState().turn).toBe(BO);
  expect(toast.dismiss).toHaveBeenCalledWith("kept-text");

  resolveUnknown();
  await settle();
  expect(keptTextsStore.getState().failedDrafts).toEqual([]);
  expect(keptTextsStore.getState().failure).toBeNull();
  expect(toast.error).not.toHaveBeenCalled();
  unmount();
});

it("re-flushes debounced chat edits queued mid-IPC before confirming all = true (R2 Uwaga 3)", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let queuedChat: string | null = null;
  const forget = writesWhenAsked(
    () => {
      if (queuedChat === null) return;
      const body = queuedChat;
      queuedChat = null;
      return saveDraft("a", "r-live", body, "Chat: Live");
    },
    () => [],
  );

  // Settle initial write first so the follow-up edit stays in the debounce window (untold)
  // and `locking` genuinely hits our paused `send` mock.
  await act(async () => write("initial note"));
  await settle();
  await act(async () => write("note words"));
  let resolveNote = () => {};
  send.mockImplementationOnce(
    (report) =>
      new Promise<ReportEditsVm>((done) => {
        resolveNote = () => done(okReport(report));
      }),
  );

  say({ kind: "locking", page: 7, token: 33 });
  await settle();
  expect(windowEditsTold).not.toHaveBeenCalled();

  // User types in a chat composer while IPC is in flight (`scheduleDraftSave` queues + marks revision).
  queuedChat = "typed in chat mid-ipc";
  markChatDraftQueued();
  resolveNote();
  await settle();

  // Flush MUST detect the mid-IPC queued chat edit, run `writeAllNow` again, and save it before ACK!
  expect(vi.mocked(core.saveDraft)).toHaveBeenCalledWith("a", "r-live", "typed in chat mid-ipc");
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 33, true, [expect.any(String)], undefined);
  forget();
  unmount();
});

it.each([
  true,
  false,
])("asks a writer again whose work began while a note was on its way: %s", async (kept) => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  let answer = true;
  const writer = vi.fn(async () => answer);
  const forget = writesWhenAsked(writer, () => []);
  // Told by now, so that the next words are on their way when keeper asks.
  await act(async () => write("initial note"));
  await settle();
  await act(async () => write("note words"));
  let resolveNote = () => {};
  send.mockImplementationOnce(
    (report) =>
      new Promise<ReportEditsVm>((done) => {
        resolveNote = () => done(okReport(report));
      }),
  );
  say({ kind: "quitting", page: 7, token: 41 });
  await settle();
  expect(writer).toHaveBeenCalledTimes(1);
  expect(windowEditsTold).not.toHaveBeenCalled();
  // Somebody writes on a page meanwhile.
  answer = kept;
  workBegan();
  resolveNote();
  await settle();
  expect(writer).toHaveBeenCalledTimes(2);
  expect(vi.mocked(windowEditsTold).mock.lastCall?.slice(0, 3)).toEqual([7, 41, kept]);
  forget();
  unmount();
});

it("does not say that all is written where something came to nothing meanwhile, and does the next time", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();
  // It failed before anybody asked: the person was told then.
  workLost();
  await act(async () => write("initial note"));
  await settle();
  await act(async () => write("note words"));
  let resolveNote = () => {};
  send.mockImplementationOnce(
    (report) =>
      new Promise<ReportEditsVm>((done) => {
        resolveNote = () => done(okReport(report));
      }),
  );
  const forget = writesWhenAsked(
    async () => true,
    () => [],
  );
  say({ kind: "locking", page: 7, token: 51 });
  await settle();
  // Begun and lost between two questions: whoever is asked again has nothing left to tell of it.
  workBegan();
  workLost();
  resolveNote();
  await settle();
  expect(vi.mocked(windowEditsTold).mock.lastCall?.slice(0, 3)).toEqual([7, 51, false]);
  say({ kind: "locking", page: 7, token: 52 });
  await settle();
  expect(vi.mocked(windowEditsTold).mock.lastCall?.slice(0, 3)).toEqual([7, 52, true]);
  forget();
  unmount();
});

it("does not confirm all = true when a chat edit B is queued while lock flushes chat A", async () => {
  const { unmount } = renderHook(useCloseReport);
  await settle();

  let queuedChat: string | null = "chat A";
  const forget = writesWhenAsked(
    () => {
      if (queuedChat === null) return;
      const body = queuedChat;
      queuedChat = null;
      return saveDraft("a", "r-race", body, "Chat: Race");
    },
    () => [],
  );

  let resolveA = () => {};
  let resolveB = () => {};
  vi.mocked(core.saveDraft)
    .mockImplementationOnce(
      () =>
        new Promise<void>((done) => {
          resolveA = done;
        }),
    )
    .mockImplementationOnce(
      () =>
        new Promise<void>((done) => {
          resolveB = done;
        }),
    );

  // Lock starts flushing debounced chat draft A; A's IPC stays in flight.
  say({ kind: "locking", page: 7, token: 34 });
  await settle();
  expect(vi.mocked(core.saveDraft)).toHaveBeenCalledTimes(1);
  expect(vi.mocked(core.saveDraft)).toHaveBeenCalledWith("a", "r-race", "chat A");
  expect(windowEditsTold).not.toHaveBeenCalled();

  // While A's IPC is still in flight, the user types B (debounced, not yet flushed).
  queuedChat = "chat B";
  markChatDraftQueued();

  // A finishes BEFORE B's debounce fires: lock MUST re-flush B instead of acknowledging all = true!
  resolveA();
  await settle();
  expect(vi.mocked(core.saveDraft)).toHaveBeenCalledTimes(2);
  expect(vi.mocked(core.saveDraft)).toHaveBeenLastCalledWith("a", "r-race", "chat B");
  expect(windowEditsTold).not.toHaveBeenCalled();

  // Once B finishes on disk, lock confirms all = true.
  resolveB();
  await settle();
  expect(windowEditsTold).toHaveBeenLastCalledWith(7, 34, true);

  forget();
  unmount();
});
