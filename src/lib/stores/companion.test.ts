/**
 * The companion's conversations as a window reads them (companion E01 S6): nothing is asked while
 * the switch is off, one wait at a time, and only while somebody looks.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  wireSettingsGet: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { wireSettingsGet } from "@/lib/ipc/client";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import {
  companionMachine,
  companionPage,
  companionStatus,
  companionThread,
  linkedThread,
} from "../../../dev/companion-fixture";
import {
  AGAIN_MS,
  BETWEEN_MS,
  chooseShelf,
  companionLocalEnvironment,
  companionSaid,
  companionStore,
  companionSwitched,
  lookAtCompanion,
  organizeConversation,
  resetCompanionForTest,
  SHELF_STEP,
  STATUS_EVERY_MS,
  saveConversation,
  showMoreConversations,
  watchCompanion,
} from "./companion";

type Input = Record<string, unknown>;
const UNAVAILABLE = {
  code: "UNAVAILABLE",
  reason: "not_running",
  message: "The companion server is not running on this device.",
  retryable: true,
};

/** Every call in order, and what each operation answers. */
const calls: [string, Input][] = [];
const named = (operation: string) => calls.filter(([name]) => name === operation);
let answers: Record<string, (input: Input) => unknown> = {};
/** The waits that are open, oldest first. */
let waits: { answer(page: ThreadsPageVm): void; refuse(error: unknown): void }[] = [];

const switched = (companion: boolean, lockHolder: string | null = null) =>
  ({ companion, lockHolder }) as Awaited<ReturnType<typeof wireSettingsGet>>;
const rows = (count: number, name = "t") =>
  Array.from({ length: count }, (_, at) => companionThread(`${name}${at}`));
const one = (id: string) => companionThread(id);
const state = () => companionStore.getState();
const ids = () => state().active?.rows.map(({ id }) => id);
const later = (ms = 0) => vi.advanceTimersByTimeAsync(ms);

beforeEach(() => {
  vi.useFakeTimers();
  calls.length = 0;
  waits = [];
  answers = {
    "companion.status": () => companionStatus(null),
    "companion.threads": () => companionPage(rows(2)),
    "companion.next": () =>
      new Promise((resolve, reject) => {
        waits.push({ answer: resolve, refuse: reject });
      }),
    "companion.organize": () => ({ revision: 2 }),
    "companion.save": () => ({ saved: "keeper://d/harbor/path/a.md" }),
  };
  resetCoreClientForTest({
    call: async (operation: string, input: Input) => {
      calls.push([operation, input]);
      return answers[operation](input);
    },
  } as unknown as CoreClient);
  resetCompanionForTest();
  vi.mocked(wireSettingsGet).mockReset().mockResolvedValue(switched(true));
});

afterEach(() => {
  window.dispatchEvent(new Event("focus"));
  resetCompanionForTest();
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("the switch", () => {
  it("asks nothing of the companion while it is off", async () => {
    vi.mocked(wireSettingsGet).mockResolvedValue(switched(false));
    await lookAtCompanion();
    const stop = watchCompanion();
    await later(60_000);
    stop();
    expect(state().on).toBe(false);
    expect(calls).toEqual([]);
  });

  it("is off where keeper has no local socket, and asked again after a failure", async () => {
    vi.mocked(wireSettingsGet).mockRejectedValueOnce({
      code: "internal",
      message: "keeper is starting",
      accountId: null,
      retriable: true,
    });
    await lookAtCompanion();
    expect([state().on, calls]).toEqual([null, []]);
    vi.mocked(wireSettingsGet).mockRejectedValueOnce({
      code: "unsupported",
      message: "no",
      accountId: null,
      retriable: false,
    });
    await lookAtCompanion();
    expect([state().on, calls]).toEqual([false, []]);
  });

  it("is not taken for off while keeper is still starting, or another keeper holds it", async () => {
    vi.mocked(wireSettingsGet).mockResolvedValueOnce(switched(false, "lock_pending"));
    await lookAtCompanion();
    expect([state().on, calls]).toEqual([null, []]);
    await lookAtCompanion();
    expect(state().on).toBe(true);
    // Turned on where this window did not hear of it: coming to the map asks.
    companionSwitched(false);
    await lookAtCompanion();
    expect(state().on).toBe(true);
  });

  it("forgets what it read when it goes off, and drops an answer that comes after", async () => {
    let answer: (page: ThreadsPageVm) => void = () => {};
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    const looking = lookAtCompanion();
    await later();
    companionSwitched(false);
    answer(companionPage(rows(2)));
    await looking;
    expect(state()).toMatchObject({ on: false, status: null, active: null });
  });

  it("asks nothing more once it goes off under an open wait, whichever is heard first", async () => {
    const OFF = { ...UNAVAILABLE, reason: "off", message: "It is switched off." };
    // keeper ends the wait before this window hears of the switch.
    await lookAtCompanion();
    watchCompanion();
    await later();
    calls.length = 0;
    waits[0].refuse(OFF);
    await later(120_000);
    expect(state()).toMatchObject({ on: false, status: null, active: null });
    expect(calls).toEqual([]);

    // And this window before the wait ends.
    companionSwitched(true);
    await lookAtCompanion();
    watchCompanion();
    await later();
    calls.length = 0;
    companionSwitched(false);
    waits[1].refuse(UNAVAILABLE);
    await later(120_000);
    expect(calls).toEqual([]);
  });

  it("reads no further page once it goes off", async () => {
    let answer: (page: ThreadsPageVm) => void = () => {};
    await lookAtCompanion();
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    chooseShelf("settled");
    await later();
    calls.length = 0;
    companionSwitched(false);
    answer(companionPage(rows(1), { nextCursor: "1" }));
    await later();
    expect(calls).toEqual([]);
  });

  it("goes off here when keeper says so", async () => {
    answers["companion.status"] = () => companionStatus("off");
    await lookAtCompanion();
    expect(state()).toMatchObject({ on: false, status: null, active: null });
  });
});

describe("following", () => {
  it("waits once at a time, from the revision it has, and shows what changed", async () => {
    await lookAtCompanion();
    expect(ids()).toEqual(["t0", "t1"]);
    const stop = watchCompanion();
    await later(20_000);
    expect(named("companion.next")).toEqual([
      ["companion.next", { revision: 1, shelf: "active", limit: 200, machines: true }],
    ]);
    waits[0].answer(companionPage(rows(3), { revision: 7 }));
    await later();
    expect(ids()).toEqual(["t0", "t1", "t2"]);
    // A busy agent does not make a wait of every token.
    await later(BETWEEN_MS - 1);
    expect(named("companion.next")).toHaveLength(1);
    await later(1);
    expect(named("companion.next")[1][1]).toMatchObject({ revision: 7 });
    stop();
  });

  it("asks nothing once nobody looks, and joins the open wait when somebody does again", async () => {
    await lookAtCompanion();
    watchCompanion()();
    await later();
    const first = watchCompanion();
    await later();
    first();
    const second = watchCompanion();
    await later();
    expect(named("companion.next")).toHaveLength(1);
    second();
    waits[0].answer(companionPage(rows(1), { revision: 2 }));
    await later(120_000);
    // What it answered is kept; no other wait is begun.
    expect(ids()).toEqual(["t0"]);
    expect(named("companion.next")).toHaveLength(1);
  });

  it("keeps the last list when a wait fails, says it is not live, and asks ever more rarely", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    answers["companion.status"] = () => companionStatus("not_running");
    answers["companion.threads"] = () => Promise.reject(UNAVAILABLE);
    calls.length = 0;
    const asked = () => named("companion.threads").length;
    waits[0].refuse(UNAVAILABLE);
    await later();
    expect(state().active).toMatchObject({ live: false, rows: [{ id: "t0" }, { id: "t1" }] });
    expect(state().status?.reason).toBe("not_running");
    for (const [at, ms] of AGAIN_MS.entries()) {
      await later(ms - 1);
      expect(asked()).toBe(at);
      await later(1);
      expect(asked()).toBe(at + 1);
    }
    stop();
  });

  it("asks for the list itself after a failed wait, and says when it was last heard of", async () => {
    answers["companion.threads"] = () => companionPage(rows(2), { asOfMs: 1_000 });
    await lookAtCompanion();
    const heard = Date.now();
    const stop = watchCompanion();
    await later(5_000);
    waits[0].refuse(UNAVAILABLE);
    await later();
    // The page's own time is that of its last change, which may be long ago.
    expect(state().active).toMatchObject({ live: false, asOfMs: heard });
    calls.length = 0;
    // Nothing changed in the meantime: a wait on what is known would be a long one.
    await later(AGAIN_MS[0]);
    expect(calls.map(([name]) => name)).toEqual(["companion.threads", "companion.status"]);
    expect(state().active?.live).toBe(true);
    await later(BETWEEN_MS);
    expect(named("companion.next")).toHaveLength(1);
    stop();
  });

  it("takes the list of a keeper that started anew, whose revision is lower", async () => {
    answers["companion.threads"] = () => companionPage(rows(2), { revision: 90 });
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    waits[0].answer(companionPage(rows(1), { revision: 2 }));
    await later(BETWEEN_MS);
    expect(ids()).toEqual(["t0"]);
    expect(named("companion.next")[1][1]).toMatchObject({ revision: 2 });
    stop();
  });

  it("keeps an answer that comes while a wait is open", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    waits[0].answer(companionPage(rows(2), { revision: 2 }));
    await later();
    let answer: (page: ThreadsPageVm) => void = () => {};
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    const act = organizeConversation(one("t1"), "settle");
    // The next wait begins before that answer comes, and stays open.
    await later(BETWEEN_MS);
    expect(waits).toHaveLength(2);
    answer(companionPage(rows(1), { revision: 2 }));
    await act;
    expect(ids()).toEqual(["t0"]);
    // Nor does the wait take it back, where it answers with what was before.
    answers["companion.threads"] = () => companionPage(rows(4), { revision: 5 });
    await saveConversation(one("t0"));
    waits[1].answer(companionPage(rows(1), { revision: 4 }));
    await later();
    expect(ids()).toHaveLength(4);
    stop();
  });

  it("asks the companion's own word again when it stops or comes back", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    expect(named("companion.status")).toHaveLength(1);
    waits[0].answer(companionPage(rows(2), { revision: 2, live: false }));
    await later();
    expect(named("companion.status")).toHaveLength(2);
    stop();
  });

  it("shares one watcher across overlapping callers and does not re-read status on busy revisions", async () => {
    await lookAtCompanion();
    calls.length = 0;
    const storeUpdates = vi.fn();
    const unsub = companionStore.subscribe(storeUpdates);

    const stopA = watchCompanion();
    const stopB = watchCompanion();
    await later();
    expect(named("companion.next")).toHaveLength(1);

    // Three busy revision bumps within STATUS_EVERY_MS must not trigger companion.status,
    // and each answer must update the store only once across both subscribers.
    for (let rev = 2; rev <= 4; rev += 1) {
      const updatesBefore = storeUpdates.mock.calls.length;
      waits[waits.length - 1].answer(companionPage(rows(rev), { revision: rev }));
      await later(BETWEEN_MS);
      expect(storeUpdates.mock.calls.length - updatesBefore).toBe(1);
    }
    expect(named("companion.status")).toHaveLength(0);
    expect(named("companion.next")).toHaveLength(4);

    // Releasing one subscriber (even twice — idempotent) keeps the shared runner alive.
    stopA();
    stopA();
    waits[waits.length - 1].answer(companionPage(rows(4), { revision: 5 }));
    await later(BETWEEN_MS);
    expect(named("companion.next")).toHaveLength(5);

    // Releasing the last subscriber stops issuing further waits.
    stopB();
    waits[waits.length - 1].answer(companionPage(rows(4), { revision: 6 }));
    await later(STATUS_EVERY_MS);
    expect(named("companion.next")).toHaveLength(5);
    unsub();
  });

  it("preserves identical status and page references to avoid subscriber churn", async () => {
    await lookAtCompanion();
    const initialStatus = state().status;
    const initialActive = state().active;
    const initialRow0 = initialActive?.rows[0];
    const updates = vi.fn();
    const unsub = companionStore.subscribe(updates);

    const stop = watchCompanion();
    await later();
    // Returning an identical page after STATUS_EVERY_MS refreshes status, but identical
    // status and page data must skip store notifications and preserve references.
    await later(STATUS_EVERY_MS + 100);
    waits[0].answer(companionPage(rows(2)));
    await later();
    expect(named("companion.status")).toHaveLength(2);
    expect(state().status).toBe(initialStatus);
    expect(state().active).toBe(initialActive);
    expect(updates).not.toHaveBeenCalled();

    // Updating only row 1 keeps row 0's exact object reference.
    await later(BETWEEN_MS);
    const nextRows = rows(2);
    nextRows[1] = { ...nextRows[1], title: "Updated thread" };
    waits[1].answer(companionPage(nextRows, { revision: 2 }));
    await later();
    expect(state().active?.rows[0]).toBe(initialRow0);
    expect(state().active?.rows[1].title).toBe("Updated thread");
    expect(updates).toHaveBeenCalledTimes(1);

    stop();
    unsub();
  });

  it("pauses polling when the window blurs and refreshes immediately on focus", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    expect(named("companion.next")).toHaveLength(1);
    calls.length = 0;

    // Blur while a wait is in flight: when that wait resolves in the background,
    // no companion.status or follow-up companion.next may be issued.
    window.dispatchEvent(new Event("blur"));
    waits[0].answer(companionPage(rows(3), { revision: 2 }));
    await later(STATUS_EVERY_MS * 2);
    expect(named("companion.next")).toHaveLength(0);
    expect(named("companion.status")).toHaveLength(0);

    // Returning focus refreshes immediately without waiting out a 25s poll, then resumes.
    answers["companion.threads"] = () => companionPage(rows(4), { revision: 5 });
    window.dispatchEvent(new Event("focus"));
    await later();
    expect(named("companion.threads")).toHaveLength(1);
    expect(named("companion.status")).toHaveLength(1);
    expect(ids()).toEqual(["t0", "t1", "t2", "t3"]);
    expect(named("companion.next")).toHaveLength(1);
    expect(named("companion.next")[0][1]).toMatchObject({ revision: 5 });

    stop();
  });

  it("starts a fresh wait on focus return even while a pre-blur wait is still open", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    expect(waits).toHaveLength(1);
    calls.length = 0;

    // Blur while waits[0] (revision 1) is still unresolved, then return focus to a newer revision.
    window.dispatchEvent(new Event("blur"));
    answers["companion.threads"] = () => companionPage(rows(4), { revision: 5 });
    window.dispatchEvent(new Event("focus"));
    await later();
    expect(named("companion.threads")).toHaveLength(1);
    expect(named("companion.next")).toHaveLength(1);
    expect(named("companion.next")[0][1]).toMatchObject({ revision: 5 });

    // Resolving the old pre-blur wait must not regress active state.
    waits[0].answer(companionPage(rows(2), { revision: 1 }));
    await later();
    expect(state().active?.revision).toBe(5);
    expect(ids()).toEqual(["t0", "t1", "t2", "t3"]);

    stop();
  });

  it("refreshes a selected non-active shelf on focus return even when the last watcher stopped on blur", async () => {
    await lookAtCompanion();
    chooseShelf("settled");
    await later();
    const stop = watchCompanion();
    await later();
    calls.length = 0;

    // Simulate map-only CompanionPlace: window blurs and its useSeen effect releases the last watcher.
    window.dispatchEvent(new Event("blur"));
    stop();
    // Pre-blur wait answering in the background must neither paginate nor mutate store state.
    waits[0].answer(companionPage(rows(3), { revision: 2, nextCursor: "more" }));
    await later(5_000);
    expect(named("companion.threads")).toHaveLength(0);
    expect(state().active?.revision).toBe(1);

    // Focus returns and CompanionPlace mounts a new watcher: both active and settled shelves refresh.
    answers["companion.threads"] = (input) =>
      input.shelf === "settled"
        ? companionPage([one("settled-new")], { revision: 5 })
        : companionPage(rows(3), { revision: 5 });
    window.dispatchEvent(new Event("focus"));
    const stopAgain = watchCompanion();
    await later();
    expect(named("companion.threads").map(([, i]) => i.shelf)).toEqual(["active", "settled"]);
    expect(state().other?.page?.rows.map((r) => r.id)).toEqual(["settled-new"]);

    stopAgain();
  });

  it("drops superseded pre-blur waits even when their revision is numerically higher after daemon restart", async () => {
    answers["companion.threads"] = () => companionPage(rows(2), { revision: 90 });
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    expect(waits).toHaveLength(1);
    calls.length = 0;

    // Blur while wait[0] (rev 90) is open, daemon restarts at rev 2, and foreground refresh begins.
    window.dispatchEvent(new Event("blur"));
    let finishRefresh: (page: ThreadsPageVm) => void = () => {};
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        finishRefresh = resolve;
      });
    window.dispatchEvent(new Event("focus"));
    await later();

    // Old wait answers with higher revision 91 DURING the foreground refresh -> must be dropped.
    waits[0].answer(companionPage(rows(5), { revision: 91, nextCursor: "stale" }));
    await later();
    expect(state().active?.revision).toBe(90);

    // Foreground refresh lands at restarted revision 2 and stays authoritative.
    finishRefresh(companionPage(rows(1), { revision: 2 }));
    await later();
    expect(state().active?.revision).toBe(2);
    expect(ids()).toEqual(["t0"]);
    expect(named("companion.next")).toHaveLength(1);
    expect(named("companion.next")[0][1]).toMatchObject({ revision: 2 });

    stop();
  });

  it("enforces STATUS_EVERY_MS during an open wait and ignores stale status after Settings updates", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    calls.length = 0;

    // Status timer fires at STATUS_EVERY_MS even while companion.next stays open.
    let resolveStatus: (s: ReturnType<typeof companionStatus>) => void = () => {};
    answers["companion.status"] = () =>
      new Promise((resolve) => {
        resolveStatus = resolve;
      });
    await later(STATUS_EVERY_MS);
    expect(named("companion.status")).toHaveLength(1);

    // Authoritative Settings update arrives while that status poll is still in flight.
    companionSaid(companionStatus("not_running"));
    expect(state().status?.reason).toBe("not_running");

    // Older in-flight status poll resolves "connected" and must not overwrite Settings' newer status.
    resolveStatus(companionStatus(null));
    await later();
    expect(state().status?.reason).toBe("not_running");

    stop();
  });

  it("backs off failed periodic companion.status polls instead of spinning at 0 ms", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    calls.length = 0;

    answers["companion.status"] = () => Promise.reject(UNAVAILABLE);
    await later(STATUS_EVERY_MS);
    expect(named("companion.status")).toHaveLength(1);

    // Must wait AGAIN_MS[0] (2s) before retrying, not spin at 0ms.
    await later(AGAIN_MS[0] - 1);
    expect(named("companion.status")).toHaveLength(1);
    await later(1);
    expect(named("companion.status")).toHaveLength(2);

    // Second failure waits AGAIN_MS[1] (5s).
    await later(AGAIN_MS[1] - 1);
    expect(named("companion.status")).toHaveLength(2);
    await later(1);
    expect(named("companion.status")).toHaveLength(3);

    stop();
  });

  it("ignores rejections from a superseded long poll without marking active lost or switching off", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    expect(waits).toHaveLength(1);

    // Foreground action supersedes waits[0] via readActive().
    answers["companion.threads"] = () => companionPage(rows(3), { revision: 4, live: true });
    await saveConversation(one("t0"));
    expect(state().active?.live).toBe(true);
    expect(state().active?.revision).toBe(4);

    // Superseded waits[0] rejects with UNAVAILABLE or OFF -> fresh state must stay intact.
    waits[0].refuse({ ...UNAVAILABLE, reason: "off", message: "stale off" });
    await later();
    expect(state().on).toBe(true);
    expect(state().active?.live).toBe(true);
    expect(state().active?.revision).toBe(4);

    stop();
  });

  it("starts a fresh snapshot after repeated blur/focus while an earlier snapshot is still in flight", async () => {
    await lookAtCompanion();
    chooseShelf("settled");
    await later();
    const stop = watchCompanion();
    await later();
    calls.length = 0;

    // Blur #1 -> Focus #1 starts a snapshot that remains pending.
    window.dispatchEvent(new Event("blur"));
    const pendingThreads: Array<(p: ThreadsPageVm) => void> = [];
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        pendingThreads.push(resolve);
      });
    window.dispatchEvent(new Event("focus"));
    await later();
    expect(named("companion.threads")).toHaveLength(2);

    // Blur #2 -> Focus #2 while Focus #1's snapshot is still pending must launch a fresh generation.
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
    await later();
    expect(named("companion.threads")).toHaveLength(4);

    // Resolve Focus #2's settled shelf with newer data and Focus #1's older settled shelf afterwards.
    pendingThreads[3](companionPage([one("settled-fresh")], { revision: 9 }));
    pendingThreads[2](companionPage(rows(3), { revision: 9 }));
    pendingThreads[1](companionPage([one("settled-stale")], { revision: 4 }));
    pendingThreads[0](companionPage(rows(2), { revision: 4 }));
    await later();
    expect(state().other?.page?.rows.map((r) => r.id)).toEqual(["settled-fresh"]);
    expect(state().active?.revision).toBe(9);

    stop();
  });

  it("ignores stale rejections from a superseded foreground snapshot and detaches pre-blur status reads", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    calls.length = 0;

    // Blur #1 -> Focus #1 starts snapshot #1 and status #1 that both remain pending.
    window.dispatchEvent(new Event("blur"));
    const rejectThreads: Array<(err: unknown) => void> = [];
    const resolveThreads: Array<(p: ThreadsPageVm) => void> = [];
    const statusResolvers: Array<{
      resolve: (s: ReturnType<typeof companionStatus>) => void;
      reject: (err: unknown) => void;
    }> = [];
    answers["companion.threads"] = () =>
      new Promise((resolve, reject) => {
        resolveThreads.push(resolve);
        rejectThreads.push(reject);
      });
    answers["companion.status"] = () =>
      new Promise((resolve, reject) => {
        statusResolvers.push({ resolve, reject });
      });

    window.dispatchEvent(new Event("focus"));
    await later();
    expect(named("companion.threads")).toHaveLength(1);
    expect(named("companion.status")).toHaveLength(1);

    // Blur #2 detaches pre-blur status #1 and supersedes snapshot #1; Focus #2 starts fresh calls.
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
    await later();
    expect(named("companion.threads")).toHaveLength(2);
    expect(named("companion.status")).toHaveLength(2);

    // Snapshot #2 and status #2 succeed with live fresh state.
    resolveThreads[1](companionPage(rows(4), { revision: 12, live: true }));
    statusResolvers[1].resolve(companionStatus(null));
    await later();
    expect(state().on).toBe(true);
    expect(state().active?.live).toBe(true);
    expect(state().active?.revision).toBe(12);

    // Superseded snapshot #1 and pre-blur status #1 reject with OFF / UNAVAILABLE -> must be ignored.
    rejectThreads[0]({ ...UNAVAILABLE, reason: "off", message: "stale off" });
    statusResolvers[0].reject({ ...UNAVAILABLE, reason: "off", message: "stale status off" });
    await later();
    expect(state().on).toBe(true);
    expect(state().active?.live).toBe(true);
    expect(state().active?.revision).toBe(12);

    stop();
  });

  it("ignores a stale readActive rejection after a newer companion.next already succeeded", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();
    // Resolve first wait so loop enters rest(BETWEEN_MS) before next wait starts.
    waits[0].answer(companionPage(rows(2), { revision: 2 }));
    await later();

    // Start an action-triggered readActive() that remains pending while a newer companion.next starts.
    let rejectStaleRead: (err: unknown) => void = () => {};
    answers["companion.threads"] = () =>
      new Promise((_, reject) => {
        rejectStaleRead = reject;
      });
    const act = organizeConversation(one("t0"), "settle");
    await later(BETWEEN_MS);
    expect(waits).toHaveLength(2);

    // Newer companion.next succeeds first and advances activeShown.
    waits[1].answer(companionPage(rows(3), { revision: 6, live: true }));
    await later();
    expect(state().active?.revision).toBe(6);
    expect(state().active?.live).toBe(true);

    // Older readActive() then rejects with OFF -> must not disable companion or mark active lost.
    rejectStaleRead({ ...UNAVAILABLE, reason: "off", message: "stale read off" });
    await act;
    await later();
    expect(state().on).toBe(true);
    expect(state().active?.live).toBe(true);
    expect(state().active?.revision).toBe(6);

    stop();
  });

  it("cancels in-flight non-active shelf pagination and updates when the window blurs", async () => {
    await lookAtCompanion();
    const stop = watchCompanion();
    await later();

    // Start reading the settled shelf; keep its first page pending.
    let resolveSettledPage1: (p: ThreadsPageVm) => void = () => {};
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        resolveSettledPage1 = resolve;
      });
    chooseShelf("settled");
    await later();
    calls.length = 0;

    // Blur invalidates otherTurn: resolving page 1 with nextCursor must neither paginate nor update state.
    window.dispatchEvent(new Event("blur"));
    resolveSettledPage1(companionPage([one("settled-bg")], { revision: 3, nextCursor: "page-2" }));
    await later(5_000);
    expect(named("companion.threads")).toHaveLength(0);
    expect(state().other).toBeNull();

    stop();
  });
});

describe("the other machines", () => {
  it("asks for their conversations on the active shelf alone", async () => {
    await lookAtCompanion();
    expect(named("companion.threads")).toEqual([
      ["companion.threads", { shelf: "active", limit: 200, machines: true }],
    ]);
    calls.length = 0;
    chooseShelf("settled");
    await later();
    expect(named("companion.threads")).toEqual([
      ["companion.threads", { shelf: "settled", limit: SHELF_STEP }],
    ]);
  });

  it("keeps two of the same id on two machines, in every page, and each only once", async () => {
    const birch = companionMachine("env-birch");
    const page = (input: Input) =>
      input.cursor === undefined
        ? companionPage([one("t0"), linkedThread(birch, "t0")], {
            nextCursor: "2",
            counts: { active: 260, settled: 0, archived: 0 },
          })
        : companionPage([linkedThread(birch, "t0"), linkedThread(birch, "t1"), one("t1")]);
    answers["companion.threads"] = page;
    await lookAtCompanion();
    await showMoreConversations();
    const keys = state().active?.rows.map(({ machine, id }) => `${machine.environmentId}/${id}`);
    expect(keys).toEqual(["env-fixture/t0", "env-birch/t0", "env-birch/t1", "env-fixture/t1"]);
    expect(named("companion.threads").every(([, input]) => input.machines === true)).toBe(true);
  });

  it("does one thing with each of them at a time, not with the other machine's too", async () => {
    await lookAtCompanion();
    let done: (answer: unknown) => void = () => {};
    answers["companion.organize"] = () =>
      new Promise((resolve) => {
        done = resolve;
      });
    const settle = organizeConversation(one("t0"), "settle");
    const other = linkedThread(companionMachine("env-birch"), "t0");
    answers["companion.save"] = () => Promise.reject(UNAVAILABLE);
    await expect(saveConversation(other)).rejects.toBe(UNAVAILABLE);
    expect(named("companion.save")[0][1]).toEqual({ threadId: "t0", environmentId: "env-birch" });
    done({ revision: 2 });
    await settle;
  });

  it("takes this device's own environment from its own rows", async () => {
    const birch = companionMachine("env-birch");
    answers["companion.threads"] = () => companionPage([linkedThread(birch, "t0"), one("t1")]);
    await lookAtCompanion();
    expect(companionLocalEnvironment()).toBe("env-fixture");
  });
});

describe("shelves", () => {
  const shelf = (total: number) => (input: Input) => {
    const { cursor = "0", limit } = input as { cursor?: string; limit: number };
    if (input.shelf === "active") return companionPage(rows(1));
    const from = Number(cursor);
    // The first page of a shelf may be shorter than what was asked for.
    const end = Math.min(total, from + (from === 0 ? Math.min(limit, 20) : limit));
    return companionPage(rows(total, "s").slice(from, end), {
      nextCursor: end < total ? String(end) : null,
      counts: { active: 1, settled: total, archived: 0 },
    });
  };

  it("reads a chosen shelf in pages, more of it on a press, and again when the list moved", async () => {
    answers["companion.threads"] = shelf(120);
    await lookAtCompanion();
    chooseShelf("settled");
    expect(state()).toMatchObject({ shelf: "settled", other: null });
    await later();
    expect(state().other?.page?.rows).toHaveLength(SHELF_STEP);
    await showMoreConversations();
    expect(state().other?.page?.rows).toHaveLength(2 * SHELF_STEP);
    expect(new Set(state().other?.page?.rows.map(({ id }) => id)).size).toBe(2 * SHELF_STEP);

    const stop = watchCompanion();
    await later();
    answers["companion.threads"] = shelf(119);
    waits[0].answer(companionPage(rows(2), { revision: 2 }));
    await later();
    expect(state().other?.page).toMatchObject({ counts: { settled: 119 } });
    expect(state().other?.page?.rows).toHaveLength(2 * SHELF_STEP);
    stop();
  });

  it("keeps the rows it has when a further page, or the shelf itself, cannot be read again", async () => {
    answers["companion.threads"] = (input) => {
      if (input.cursor !== undefined) return Promise.reject(UNAVAILABLE);
      return shelf(120)(input);
    };
    await lookAtCompanion();
    chooseShelf("settled");
    await later();
    expect(state().other?.page?.rows).toHaveLength(20);
    expect(state().other?.failed).toBe(UNAVAILABLE.message);
    expect(await showMoreConversations()).toBe(UNAVAILABLE.message);
    answers["companion.threads"] = () => Promise.reject(UNAVAILABLE);
    await organizeConversation(one("s1"), "unsettle");
    expect(state().other).toMatchObject({ failed: UNAVAILABLE.message });
    expect(state().other?.page?.rows).toHaveLength(20);
  });

  it("counts the archive only once keeper read it", async () => {
    const counts = { active: 1, settled: 0, archived: 0 };
    answers["companion.threads"] = ({ shelf }) =>
      companionPage(rows(1), {
        counts: { ...counts, archived: shelf === "archived" ? 41 : 0 },
      });
    await lookAtCompanion();
    expect(state().archived).toBeNull();
    chooseShelf("archived");
    await later();
    expect(state().archived).toBe(41);
    chooseShelf("active");
    await lookAtCompanion();
    expect(state().archived).toBe(41);
  });

  it("reads no further page of a shelf the person left", async () => {
    await lookAtCompanion();
    const open: ((page: ThreadsPageVm) => void)[] = [];
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        open.push(resolve);
      });
    chooseShelf("settled");
    await later();
    chooseShelf("archived");
    await later();
    calls.length = 0;
    open[0](companionPage(rows(1), { nextCursor: "1" }));
    await later();
    expect(calls).toEqual([]);
  });

  it("says why a shelf could not be read, and forgets the answer of one left meanwhile", async () => {
    await lookAtCompanion();
    answers["companion.threads"] = () => Promise.reject(UNAVAILABLE);
    chooseShelf("archived");
    await later();
    expect(state().other).toEqual({ shelf: "archived", page: null, failed: UNAVAILABLE.message });

    let answer: (page: ThreadsPageVm) => void = () => {};
    answers["companion.threads"] = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    chooseShelf("settled");
    await later();
    chooseShelf("active");
    answer(companionPage(rows(1)));
    await later();
    expect(state()).toMatchObject({ shelf: "active", other: null });
  });
});

describe("what the person does", () => {
  it("sends the change, then shows both shelves as they now are", async () => {
    await lookAtCompanion();
    chooseShelf("settled");
    await later();
    calls.length = 0;
    answers["companion.threads"] = ({ shelf }) =>
      companionPage(shelf === "active" ? rows(1) : rows(3, "s"), { revision: 2 });
    await organizeConversation(one("t1"), "settle");
    // Named with its machine: keeper refuses one that is on another.
    const here = { environmentId: "env-fixture" };
    expect(calls[0]).toEqual(["companion.organize", { ...here, threadId: "t1", change: "settle" }]);
    expect(ids()).toEqual(["t0"]);
    expect(state().other?.page?.rows).toHaveLength(3);
    await saveConversation(one("t0"));
    expect(named("companion.save")).toEqual([["companion.save", { ...here, threadId: "t0" }]]);
  });

  it("does not show the old rows as they are now when they cannot be read after an act", async () => {
    await lookAtCompanion();
    answers["companion.threads"] = () => Promise.reject(UNAVAILABLE);
    await organizeConversation(one("t1"), "settle");
    expect(ids()).toEqual(["t0", "t1"]);
    expect(state().active?.live).toBe(false);
  });

  it("does one thing with a conversation at a time", async () => {
    await lookAtCompanion();
    let done: (answer: unknown) => void = () => {};
    answers["companion.organize"] = () =>
      new Promise((resolve) => {
        done = resolve;
      });
    const settle = organizeConversation(one("t0"), "settle");
    expect(state().acting).toEqual(["env-fixture/t0"]);
    expect(await organizeConversation(one("t0"), "archive")).toMatch(/is being changed/);
    expect(await saveConversation(one("t0"))).toMatch(/is being changed/);
    // Another conversation waits for nobody.
    expect(await saveConversation(one("t1"))).toBeNull();
    expect(named("companion.organize")).toHaveLength(1);
    done({ revision: 2 });
    expect(await settle).toBeNull();
    expect(state().acting).toEqual([]);
    answers["companion.organize"] = () => Promise.reject(UNAVAILABLE);
    await expect(organizeConversation(one("t0"), "archive")).rejects.toBe(UNAVAILABLE);
    // One that was refused leaves it free.
    expect(state().acting).toEqual([]);
  });

  it("hands on what refused it, and moves nothing", async () => {
    await lookAtCompanion();
    const refusal = { code: "REFUSED", reason: "companion_refused", message: "It is running." };
    answers["companion.organize"] = () => Promise.reject(refusal);
    await expect(organizeConversation(one("t1"), "settle")).rejects.toBe(refusal);
    expect(ids()).toEqual(["t0", "t1"]);
  });
});
