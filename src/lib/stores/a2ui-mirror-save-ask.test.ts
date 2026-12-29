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
  { id: "root", component: "Column", children: ["status", "note"] },
  { id: "status", component: "Text", text: { "@path": "/state/status" } },
  { id: "note", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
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

    // Valid name is cleaned and returned identically.
    const first = mem.agent.saveAsk(ID, "  \u202eBefore\n\tthe\u200b review\u{202c}  ");
    expect(first).toEqual({ surface_id: ID, status: "asked" });
    expect(mirror.store.getState().surfaces[ID]?.saveAsk?.name).toBe("Before the review");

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
