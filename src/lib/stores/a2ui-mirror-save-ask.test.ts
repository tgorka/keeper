import { describe, expect, it, vi } from "vitest";

vi.mock("@/lib/failure", () => ({
  logFailure: () => () => undefined,
}));

import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import A2UI_LIMITS from "../../../syncular/limits.json";
import { createMemoryA2uiTransport } from "./a2ui-memory-transport";
import { createA2uiMirror } from "./a2ui-mirror";
import { A2UI_CATALOG_ID, type A2uiCalls, type A2uiTransport } from "./a2ui-transport";

const ID = "triage_form";
const COMPONENTS = [
  { id: "root", component: "Column", children: ["status", "note", "send"] },
  { id: "status", component: "Text", text: { "@path": "/state/status" } },
  { id: "note", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
  {
    id: "send",
    component: "Button",
    label: "Send",
    action: { event: { name: "send", context: { note: { "@path": "/draft/note" } } } },
  },
];

function createBatch(
  surfaceId: string,
  revision: number,
  extra: Partial<A2uiBatchVm> = {},
): A2uiBatchVm {
  return {
    surfaceId,
    revision,
    messages: [
      { version: "1.0", createSurface: { surfaceId, catalogId: A2UI_CATALOG_ID } },
      { version: "1.0", updateComponents: { surfaceId, components: COMPONENTS } },
      { version: "1.0", updateDataModel: { surfaceId, path: "/state", value: { status: "open" } } },
    ],
    ...extra,
  };
}

function manualTransport() {
  const calls: { operation: keyof A2uiCalls; input: unknown }[] = [];
  const pending: {
    operation: keyof A2uiCalls;
    resolve: (value: unknown) => void;
    reject: (error: Error) => void;
  }[] = [];
  let onBatch:
    | ((batch: A2uiBatchVm, meta?: { opening: boolean; openingId?: number }) => void)
    | null = null;
  let onOpeningComplete: ((openingId?: number) => void) | null = null;
  let onOpened: (() => void) | null = null;
  const transport: A2uiTransport = {
    call(operation, input) {
      calls.push({ operation, input });
      return new Promise((resolve, reject) => {
        pending.push({ operation, resolve: resolve as (value: unknown) => void, reject });
      });
    },
    subscribe(batchCb, openedCb, _failedCb, openingCompleteCb) {
      onBatch = batchCb;
      onOpened = openedCb ?? null;
      onOpeningComplete = openingCompleteCb ?? null;
      return () => {
        onBatch = null;
      };
    },
  };
  return {
    transport,
    calls,
    emit: (batch: A2uiBatchVm, meta?: { opening: boolean; openingId?: number }) =>
      onBatch?.(batch, meta),
    finishOpening: (openingId: number) => {
      onOpeningComplete?.(openingId);
      onOpened?.();
    },
    answer(operation: keyof A2uiCalls, value: unknown) {
      const idx = pending.findIndex((item) => item.operation === operation);
      if (idx >= 0) {
        const [item] = pending.splice(idx, 1);
        item?.resolve(value);
      }
    },
    fail(operation: keyof A2uiCalls, error: Error) {
      const idx = pending.findIndex((item) => item.operation === operation);
      if (idx >= 0) {
        const [item] = pending.splice(idx, 1);
        item?.reject(error);
      }
    },
  };
}

describe("a2ui mirror saveAsk handling (Story 3.1)", () => {
  it("applies, replaces, and clears empty-messages saveAsk batches without bumping revision or notifying listeners", () => {
    const manual = manualTransport();
    const report = vi.fn();
    const mirror = createA2uiMirror(manual.transport, { report, now: () => 1_000 });
    const listener = vi.fn();
    mirror.listen(ID, listener);

    mirror.receive(createBatch(ID, 1));
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
    expect(listener).toHaveBeenCalledTimes(1);

    // Ask arrives at unchanged revision with empty messages.
    mirror.receive({
      surfaceId: ID,
      revision: 1,
      messages: [],
      saveAsk: { seq: 1, name: "Draft A" },
    });
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 1, name: "Draft A" });
    expect(listener).toHaveBeenCalledTimes(1);

    // Second ask replaces first.
    mirror.receive({ surfaceId: ID, revision: 1, messages: [], saveAsk: { seq: 2 } });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 2 });
    expect(listener).toHaveBeenCalledTimes(1);

    // State-only patch preserves standing saveAsk.
    mirror.receive({
      surfaceId: ID,
      revision: 2,
      messages: [
        {
          version: "1.0",
          updateDataModel: { surfaceId: ID, path: "/state/status", value: "done" },
        },
      ],
    });
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(2);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 2 });
    expect(listener).toHaveBeenCalledTimes(2);

    // Clearing batch removes saveAsk without bumping revision or notifying listeners.
    mirror.receive({ surfaceId: ID, revision: 2, messages: [] });
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(2);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
    expect(listener).toHaveBeenCalledTimes(2);
    expect(report).not.toHaveBeenCalled();
  });

  it("syncs saveAsk on reconnect opening at the same revision without detaching or losing draft", () => {
    const manual = manualTransport();
    const mirror = createA2uiMirror(manual.transport, { report: vi.fn(), now: () => 1_000 });
    const listener = vi.fn();
    mirror.listen(ID, listener);
    mirror.start();

    manual.emit(createBatch(ID, 1, { turn: 5 }), { opening: true, openingId: 1 });
    manual.finishOpening(1);
    mirror.rememberDraft(ID, { note: "typed by person" });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();

    // Reconnect replays the same document at revision 1, now carrying a saveAsk.
    manual.emit(createBatch(ID, 1, { turn: 5, saveAsk: { seq: 7, name: "Snapshot" } }), {
      opening: true,
      openingId: 2,
    });
    manual.finishOpening(2);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 7, name: "Snapshot" });
    expect(mirror.draft(ID)).toEqual({ note: "typed by person" });
    // No deleteSurface/createSurface churn.
    expect(listener).toHaveBeenCalledTimes(1);

    // Reconnect again after ask cleared: clears saveAsk without detaching.
    manual.emit(createBatch(ID, 1, { turn: 5 }), { opening: true, openingId: 3 });
    manual.finishOpening(3);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
    expect(mirror.draft(ID)).toEqual({ note: "typed by person" });
  });

  it("refuses malformed or overlong saveAsk batches and resyncs when an empty batch jumps ahead", async () => {
    const manual = manualTransport();
    const report = vi.fn();
    const mirror = createA2uiMirror(manual.transport, { report, now: () => 1_000 });

    // Unknown surface on empty-messages batch.
    mirror.receive({ surfaceId: ID, revision: 1, messages: [], saveAsk: { seq: 1 } });
    expect(mirror.store.getState().errors.map((e) => e.code)).toEqual(["UNKNOWN_SURFACE"]);

    mirror.receive(createBatch(ID, 2, { saveAsk: { seq: 1, name: "Keep" } }));
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 1, name: "Keep" });

    // Stale revision is ignored.
    mirror.receive({ surfaceId: ID, revision: 1, messages: [] });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 1, name: "Keep" });

    // Malformed seq / name refused whole; standing ask untouched.
    const bad: unknown[] = ["nope", { seq: 0 }, { seq: -1 }, { seq: 1.5 }, { seq: 2, name: 123 }];
    for (const badAsk of bad) {
      mirror.receive({
        surfaceId: ID,
        revision: 2,
        messages: [],
        saveAsk: badAsk as A2uiBatchVm["saveAsk"],
      });
    }
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 1, name: "Keep" });
    expect(
      mirror.store
        .getState()
        .errors.slice(-bad.length)
        .every((e) => e.code === "BATCH_REFUSED"),
    ).toBe(true);

    // Overlong string refused with LIMIT_EXCEEDED.
    mirror.receive({
      surfaceId: ID,
      revision: 2,
      messages: [],
      saveAsk: { seq: 3, name: "x".repeat(A2UI_LIMITS.a2uiStringMaxBytes + 1) },
    });
    const errors = mirror.store.getState().errors;
    expect(errors[errors.length - 1]?.code).toBe("LIMIT_EXCEEDED");
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 1, name: "Keep" });

    // Empty batch at revision > entry.revision triggers resync (missing revision 3) and applies ask once covered.
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      messages: [],
      saveAsk: { seq: 4, name: "After gap" },
    });
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(true);
    expect(manual.calls.some((c) => c.operation === "a2ui.state_get")).toBe(true);
    manual.answer("a2ui.state_get", { surface_id: ID, revision: 3, value: { status: "resynced" } });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(false);
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(3);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 4, name: "After gap" });
  });

  it("never keeps saveAsk on an unheard (restored or synced) surface", () => {
    const manual = manualTransport();
    const mirror = createA2uiMirror(manual.transport, { report: vi.fn(), now: () => 1_000 });

    mirror.receive(createBatch(ID, 1, { unheard: true, saveAsk: { seq: 1, name: "No" } }));
    expect(mirror.store.getState().surfaces[ID]?.unheard).toBe(true);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();

    mirror.receive({
      surfaceId: ID,
      revision: 1,
      messages: [],
      saveAsk: { seq: 2, name: "Still no" },
    });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
  });
});

describe("empty-messages saveAsk batches never touch draft, revision, renderer, or a waiting click", () => {
  const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

  async function setupTypedWithWaitingClick() {
    const manual = manualTransport();
    const onTypedLost = vi.fn();
    const report = vi.fn();
    const mirror = createA2uiMirror(manual.transport, {
      report,
      onTypedLost,
      now: () => 1_000,
    });
    const listener = vi.fn();
    const hydrated = vi.fn();
    mirror.listen(ID, listener);
    mirror.onDraftHydrated(ID, hydrated);
    mirror.start();

    // Open at revision 1 with known turn 5 and hydrate typed text into stage="read".
    manual.emit(createBatch(ID, 1, { turn: 5 }), { opening: true, openingId: 1 });
    manual.finishOpening(1);
    manual.answer("a2ui.typed_get", { surface_id: ID, typed: {}, turn: 5 });
    await flush();
    expect(listener).toHaveBeenCalledTimes(1);
    hydrated.mockClear();

    // Person types unsent text and clicks a draft-bound button (waits on confirmation `a2ui.typed_get`).
    mirror.rememberDraft(ID, { note: "typed text" });
    expect(mirror.draft(ID)).toEqual({ note: "typed text" });
    expect(
      mirror.emitAction(ID, {
        sourceComponentId: "send",
        event: "send",
        context: { note: "typed text" },
      }),
    ).toBe(true);
    const pendingActionId = mirror.store.getState().surfaces[ID]?.pendingActionId;
    expect(pendingActionId).not.toBeNull();
    expect(manual.calls.filter((c) => c.operation === "a2ui.typed_get")).toHaveLength(2);

    const finishClick = async () => {
      manual.answer("a2ui.typed_get", { surface_id: ID, typed: {}, turn: 5 });
      await flush();
      const emitCalls = manual.calls.filter((c) => c.operation === "a2ui.action_emit");
      expect(emitCalls).toHaveLength(1);
      expect((emitCalls[0]?.input as { action_id: string; turn: number }).action_id).toBe(
        pendingActionId,
      );
      expect((emitCalls[0]?.input as { turn: number }).turn).toBe(5);
      manual.answer("a2ui.action_emit", { action_id: pendingActionId, at_ms: 2_000 });
      await flush();
      expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull();
      expect(mirror.store.getState().errors.filter((e) => e.code === "ACTION_FAILED")).toHaveLength(
        0,
      );
    };

    return { manual, mirror, listener, hydrated, onTypedLost, pendingActionId, finishClick };
  }

  it("live empty batch at unchanged revision leaves draft, revision, renderer, and waiting click untouched", async () => {
    const { mirror, listener, hydrated, onTypedLost, pendingActionId, finishClick } =
      await setupTypedWithWaitingClick();

    mirror.receive({
      surfaceId: ID,
      revision: 1,
      messages: [],
      saveAsk: { seq: 1, name: "Live ask" },
    });
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 1, name: "Live ask" });
    expect(mirror.draft(ID)).toEqual({ note: "typed text" });
    expect(hydrated).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBe(pendingActionId);

    mirror.rememberDraft(ID, { note: "typed text + more" });
    await finishClick();
    expect(mirror.draft(ID)).toEqual({ note: "typed text + more" });
    expect(onTypedLost).not.toHaveBeenCalled();
  });

  it("empty batch during opening (same or older revision) leaves draft, revision, renderer, and waiting click untouched", async () => {
    const { manual, mirror, listener, hydrated, onTypedLost, pendingActionId, finishClick } =
      await setupTypedWithWaitingClick();

    // Advance surface to revision 2 so we can test both same-revision and older-revision empty batches on opening.
    mirror.receive({
      surfaceId: ID,
      revision: 2,
      turn: 5,
      messages: [
        {
          version: "1.0",
          updateDataModel: { surfaceId: ID, path: "/state/status", value: "r2" },
        },
      ],
    });
    expect(listener).toHaveBeenCalledTimes(2);

    // Opening replays an empty saveAsk batch at the same revision (no turn field), then a stale older one.
    manual.emit(
      { surfaceId: ID, revision: 2, messages: [], saveAsk: { seq: 2, name: "On opening" } },
      { opening: true, openingId: 2 },
    );
    manual.emit(
      { surfaceId: ID, revision: 1, messages: [], saveAsk: { seq: 1, name: "Stale" } },
      { opening: true, openingId: 2 },
    );
    manual.finishOpening(2);

    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(2);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 2, name: "On opening" });
    expect(mirror.draft(ID)).toEqual({ note: "typed text" });
    expect(hydrated).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledTimes(2);
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBe(pendingActionId);

    mirror.rememberDraft(ID, { note: "typed during opening" });
    await finishClick();
    expect(mirror.draft(ID)).toEqual({ note: "typed during opening" });
    expect(onTypedLost).not.toHaveBeenCalled();
  });

  it("empty batch arriving during a revision gap (resyncing with buffer) never hides draft, loses keystrokes, or drops a waiting click", async () => {
    const { manual, mirror, listener, hydrated, onTypedLost, pendingActionId, finishClick } =
      await setupTypedWithWaitingClick();

    // Gap: revision 3 patch arrives while at revision 1 (same turn 5 -> resyncing: true).
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      turn: 5,
      messages: [
        {
          version: "1.0",
          updateDataModel: { surfaceId: ID, path: "/state/status", value: "gap" },
        },
      ],
    });
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(true);
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
    expect(listener).toHaveBeenCalledTimes(1);

    // Empty saveAsk batch arrives mid-resync at rev 3 (no turn field) and also one at rev 1.
    mirror.receive({
      surfaceId: ID,
      revision: 1,
      messages: [],
      saveAsk: { seq: 1, name: "Earlier buffered" },
    });
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      messages: [],
      saveAsk: { seq: 2, name: "Mid-gap ask" },
    });

    // Draft MUST still be visible, revision still 1, renderer untouched, waiting click intact.
    expect(mirror.draft(ID)).toEqual({ note: "typed text" });
    expect(hydrated).not.toHaveBeenCalled();
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
    expect(listener).toHaveBeenCalledTimes(1);
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBe(pendingActionId);

    // Person keeps typing during the resync: keystrokes MUST NOT be lost.
    mirror.rememberDraft(ID, { note: "typed text + mid-gap" });
    expect(mirror.draft(ID)).toEqual({ note: "typed text + mid-gap" });

    // Resync completes with revision 3: saveAsk applies, draft and waiting click survive.
    manual.answer("a2ui.state_get", { surface_id: ID, revision: 3, value: { status: "gap" } });
    await flush();
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(false);
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(3);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 2, name: "Mid-gap ask" });
    expect(mirror.draft(ID)).toEqual({ note: "typed text + mid-gap" });
    expect(onTypedLost).not.toHaveBeenCalled();

    await finishClick();
    expect(mirror.draft(ID)).toEqual({ note: "typed text + mid-gap" });
    expect(onTypedLost).not.toHaveBeenCalled();
  });

  it("empty batch ahead by one (missed patch) triggers resync without hiding draft, losing keystrokes, or dropping a waiting click", async () => {
    const { manual, mirror, listener, hydrated, onTypedLost, pendingActionId, finishClick } =
      await setupTypedWithWaitingClick();

    // Patch at revision 2 was dropped; empty saveAsk batch arrives at revision 2 (no turn field).
    mirror.receive({
      surfaceId: ID,
      revision: 2,
      messages: [],
      saveAsk: { seq: 3, name: "Ahead by one" },
    });
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(true);
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
    expect(mirror.draft(ID)).toEqual({ note: "typed text" });
    expect(hydrated).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBe(pendingActionId);

    // Person types while resync is in flight.
    mirror.rememberDraft(ID, { note: "typed while ahead-by-one" });
    expect(mirror.draft(ID)).toEqual({ note: "typed while ahead-by-one" });

    manual.answer("a2ui.state_get", {
      surface_id: ID,
      revision: 2,
      value: { status: "caught-up" },
    });
    await flush();
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(false);
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(2);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 3, name: "Ahead by one" });
    expect(mirror.draft(ID)).toEqual({ note: "typed while ahead-by-one" });
    expect(onTypedLost).not.toHaveBeenCalled();

    await finishClick();
    expect(mirror.draft(ID)).toEqual({ note: "typed while ahead-by-one" });
    expect(onTypedLost).not.toHaveBeenCalled();
  });

  it("failed resync triggered or joined by an empty batch leaves draft, revision, renderer, and waiting click untouched", async () => {
    const { manual, mirror, listener, hydrated, onTypedLost, pendingActionId, finishClick } =
      await setupTypedWithWaitingClick();

    mirror.receive({
      surfaceId: ID,
      revision: 2,
      messages: [],
      saveAsk: { seq: 4, name: "During failed resync" },
    });
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(true);
    mirror.rememberDraft(ID, { note: "typed before resync fails" });

    manual.fail("a2ui.state_get", new Error("network down"));
    await flush();

    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(false);
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(1);
    expect(mirror.draft(ID)).toEqual({ note: "typed before resync fails" });
    expect(hydrated).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBe(pendingActionId);
    expect(onTypedLost).not.toHaveBeenCalled();

    await finishClick();
    expect(mirror.draft(ID)).toEqual({ note: "typed before resync fails" });
    expect(onTypedLost).not.toHaveBeenCalled();
  });

  it("resyncFailed keeps the last buffered empty saveAsk batch for the next resync", async () => {
    const manual = manualTransport();
    const mirror = createA2uiMirror(manual.transport, { report: vi.fn(), now: () => 1_000 });
    mirror.start();

    manual.emit(createBatch(ID, 1, { turn: 5 }), { opening: true, openingId: 1 });
    manual.finishOpening(1);
    manual.answer("a2ui.typed_get", { surface_id: ID, typed: {}, turn: 5 });
    await flush();

    // First resync buffers two empty asks, then fails.
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      turn: 5,
      messages: [
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state/status", value: "r3" } },
      ],
    });
    mirror.receive({
      surfaceId: ID,
      revision: 3,
      messages: [],
      saveAsk: { seq: 1, name: "First" },
    });
    mirror.receive({ surfaceId: ID, revision: 3, messages: [], saveAsk: { seq: 2, name: "Last" } });
    manual.fail("a2ui.state_get", new Error("temporary outage"));
    await flush();
    expect(mirror.store.getState().surfaces[ID]?.resyncing).toBe(false);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();

    // Next gap triggers another resync that succeeds: the last buffered ask applies!
    mirror.receive({
      surfaceId: ID,
      revision: 4,
      turn: 5,
      messages: [
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state/status", value: "r4" } },
      ],
    });
    manual.answer("a2ui.state_get", { surface_id: ID, revision: 4, value: { status: "r4" } });
    await flush();
    expect(mirror.store.getState().surfaces[ID]?.revision).toBe(4);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 2, name: "Last" });

    // A clear buffered during a failed resync also survives and clears on the next resync.
    mirror.receive({
      surfaceId: ID,
      revision: 6,
      turn: 5,
      messages: [
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state/status", value: "r6" } },
      ],
    });
    mirror.receive({ surfaceId: ID, revision: 6, messages: [] });
    manual.fail("a2ui.state_get", new Error("second outage"));
    await flush();
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual({ seq: 2, name: "Last" });

    mirror.receive({
      surfaceId: ID,
      revision: 7,
      turn: 5,
      messages: [
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state/status", value: "r7" } },
      ],
    });
    manual.answer("a2ui.state_get", { surface_id: ID, revision: 7, value: { status: "r7" } });
    await flush();
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
  });
});

describe("memory transport saveAsk strictness (mirrors Rust)", () => {
  it("validates surface id, ownership, and proposed name; holds Not now across delete+recreate; caps Not now at 256", async () => {
    const mem = createMemoryA2uiTransport();
    const mirror = createA2uiMirror(mem.transport, { report: vi.fn() });
    mirror.start();

    expect(() => mem.agent.saveAsk("BAD-ID")).toThrow(/INVALID_ARGUMENT/);
    expect(() => mem.agent.saveAsk(ID)).toThrow(/NOT_FOUND/);

    mem.agent.upsert(ID, { components: COMPONENTS, state: { status: "live" } });

    // Invalid names refused with a2ui_save_ask_name.
    for (const invalid of [
      "",
      "   ",
      "\u200b\u202e",
      "../..",
      "---",
      "\u{275b}\u{275c}",
      "\u{1f676}\u{1f677}",
      "\u{fe41}\u{fe42}",
      "\u{2e42}",
      "\u{02b9}",
      "a".repeat(61),
      "\u{1f426}".repeat(57),
    ]) {
      let caught: { reason?: string } | null = null;
      try {
        mem.agent.saveAsk(ID, invalid);
      } catch (error) {
        caught = error as { reason?: string };
      }
      expect(caught?.reason, JSON.stringify(invalid)).toBe("a2ui_save_ask_name");
    }

    // Valid name is cleaned and returned identically; repeating the same name emits nothing new.
    const first = mem.agent.saveAsk(ID, "  \u202eBefore\n\tthe\u200b review\u{202c}  ");
    expect(first).toEqual({ surface_id: ID, status: "asked" });
    const firstAsk = mirror.store.getState().surfaces[ID]?.saveAsk;
    expect(firstAsk?.name).toBe("Before the review");
    const repeat = mem.agent.saveAsk(ID, "Before the review");
    expect(repeat).toEqual(first);
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toEqual(firstAsk);

    // `a2ui.state_keep` clears standing ask and allows a later one.
    await mem.transport.call("a2ui.state_keep", { surface_id: ID });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
    mem.agent.saveAsk(ID, "Second");
    expect(mirror.store.getState().surfaces[ID]?.saveAsk?.name).toBe("Second");

    // `a2ui.save_ask_clear` with `not_now: false` clears standing ask and allows a later one.
    await mem.transport.call("a2ui.save_ask_clear", { surface_id: ID, not_now: false });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
    mem.agent.saveAsk(ID, "Third");
    expect(mirror.store.getState().surfaces[ID]?.saveAsk?.name).toBe("Third");

    // `a2ui.save_ask_clear` with `not_now: true` suppresses across patch, redraw, and delete+recreate,
    // returning the exact same answer bytes.
    await mem.transport.call("a2ui.save_ask_clear", { surface_id: ID, not_now: true });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();
    mem.agent.patch(ID, [{ path: "/state/status", value: "patched" }]);
    expect(JSON.stringify(mem.agent.saveAsk(ID, "Nag 1"))).toBe(JSON.stringify(first));
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();

    mem.agent.remove(ID);
    mem.agent.upsert(ID, { components: COMPONENTS, state: { status: "recreated" } });
    expect(JSON.stringify(mem.agent.saveAsk(ID, "Nag 2"))).toBe(JSON.stringify(first));
    expect(mirror.store.getState().surfaces[ID]?.saveAsk).toBeNull();

    // Adopted (unheard) surface cannot ask.
    mem.agent.upsert("other_panel", { components: COMPONENTS, state: { status: "live" } });
    mem.agent.adopt("other_panel");
    expect(() => mem.agent.saveAsk("other_panel", "Nope")).toThrow(/NOT_FOUND/);

    // Bounded Not now cap (256): evicts oldest after 256 others are muted.
    for (let i = 0; i < 256; i += 1) {
      await mem.transport.call("a2ui.save_ask_clear", {
        surface_id: `cap_${String(i).padStart(4, "0")}`,
        not_now: true,
      });
    }
    // Original `ID` was evicted once 256 newer ids filled the cap.
    mem.agent.saveAsk(ID, "After eviction");
    expect(mirror.store.getState().surfaces[ID]?.saveAsk?.name).toBe("After eviction");
  });
});
