import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const logged = vi.hoisted(() => [] as { source: string; raw: unknown }[]);

vi.mock("@/lib/failure", () => ({
  logFailure: (source: string) => (raw: unknown) => {
    logged.push({ source, raw });
  },
}));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => {}),
  windowEditsOpen: vi.fn(),
  windowEditsTold: vi.fn(),
  windowReportEdits: vi.fn(),
}));

import { writeAllNow, writesWhenAsked } from "@/lib/draft-writes";
import { type HqStatusVm, hqStatusSubscribe, type PanelTargetVm } from "@/lib/ipc/client";
import { pageThatEnds } from "@/test/page-ends";
import {
  a2uiApp,
  boundedPaintLog,
  dismissA2uiSurface,
  resetA2uiAppForTest,
  startA2uiSurfaces,
} from "./a2ui-app";
import { createMemoryA2uiTransport, type MemoryA2uiTransport } from "./a2ui-memory-transport";
import {
  A2UI_HOSTED_SLOTS,
  isHostedSlot,
  JOURNEY_FINDER_AGENT_SLOT,
  JOURNEY_INSPECTOR_AGENT_SLOT,
} from "./a2ui-slots";
import type { A2uiTransport } from "./a2ui-transport";
import { accountStore, NO_ACCOUNT } from "./account";
import { panelsStore, resetPanelsStoreForTest } from "./panels";

const X: PanelTargetVm = { kind: "a2ui", surfaceId: "surface_x" };
const Y: PanelTargetVm = { kind: "a2ui", surfaceId: "surface_y" };
const FILE: PanelTargetVm = { kind: "file", profileId: "p1", relativePath: "a.md" };
const TEXT = [{ id: "root", component: "Text", text: { "@path": "/state/status" } }];
const BADGE = [{ id: "root", component: "Badge", text: { "@path": "/state/status" } }];

function panels() {
  return panelsStore.getState();
}

function shown(): (PanelTargetVm | null)[] {
  return panels().panels.map((panel) => panel.target);
}

let fake: MemoryA2uiTransport;

beforeEach(() => {
  resetPanelsStoreForTest();
  fake = createMemoryA2uiTransport();
  resetA2uiAppForTest(fake.transport);
  logged.length = 0;
});

afterEach(() => {
  resetA2uiAppForTest();
});

describe("the opener (E03-REQ-05, E03-REQ-08)", () => {
  it("opens nothing for a surface live before the subscription, and one panel for a live create", () => {
    fake.agent.upsert(X.surfaceId, { components: TEXT, state: { status: "open" } });
    panels().openPanel(FILE);
    const focused = panels().activeId;
    startA2uiSurfaces();
    expect(a2uiApp().store.getState().surfaces[X.surfaceId]).toBeDefined();
    expect(shown()).toEqual([FILE]);

    fake.agent.upsert(Y.surfaceId, { components: TEXT, state: { status: "new" } });
    expect(shown()).toEqual([FILE, Y]);
    expect(panels().activeId).toBe(focused);
    expect(panels().panels.map((panel) => panel.folded)).toEqual([false, false]);
  });

  it("fills a fresh keeper's one empty panel rather than appending beside it", () => {
    startA2uiSurfaces();
    fake.agent.upsert(Y.surfaceId, { components: TEXT });
    expect(shown()).toEqual([Y]);
  });

  it("keeps a closed surface in the mirror, reopens on a new definition only, never on a patch", () => {
    panels().openPanel(FILE);
    startA2uiSurfaces();
    fake.agent.upsert(Y.surfaceId, { components: TEXT, state: { status: "one" }, title: "Triage" });
    const held = panels().panels.find((panel) => panel.target?.kind === "a2ui");
    panels().closePanel(held?.id ?? "");
    expect(shown()).toEqual([FILE]);

    fake.agent.patch(Y.surfaceId, [{ path: "/state/status", value: "two" }]);
    expect(shown()).toEqual([FILE]);
    expect(a2uiApp().store.getState().surfaces[Y.surfaceId]?.state).toEqual({ status: "two" });

    // The same definition delivered again is no new definition.
    fake.agent.upsert(Y.surfaceId, { components: TEXT, title: "Triage" });
    expect(shown()).toEqual([FILE]);

    fake.agent.upsert(Y.surfaceId, { components: BADGE });
    expect(shown()).toEqual([FILE, Y]);

    panels().closeTarget(Y);
    fake.agent.upsert(Y.surfaceId, { components: BADGE, title: "Renamed" });
    expect(shown()).toEqual([FILE, Y]);
  });

  it("leaves a folded panel folded on a definition change and opens no second one", () => {
    panels().openPanel(FILE);
    startA2uiSurfaces();
    fake.agent.upsert(Y.surfaceId, { components: TEXT });
    const held = panels().panels.find((panel) => panel.target?.kind === "a2ui");
    panels().toggleFold(held?.id ?? "");
    fake.agent.upsert(Y.surfaceId, { components: BADGE });
    expect(shown()).toEqual([FILE, Y]);
    expect(panels().panels.map((panel) => panel.folded)).toEqual([false, true]);
  });

  it("opens a surface re-created after its deletion", () => {
    fake.agent.upsert(X.surfaceId, { components: TEXT });
    panels().openPanel(FILE);
    startA2uiSurfaces();
    fake.agent.remove(X.surfaceId);
    fake.agent.upsert(X.surfaceId, { components: TEXT });
    expect(shown()).toEqual([FILE, X]);
  });

  it("opens no panel for a surface in a slot the journey hosts; one for any other (RJ/AD-7)", () => {
    panels().openPanel(FILE);
    startA2uiSurfaces();
    fake.agent.upsert(X.surfaceId, {
      components: TEXT,
      catalogId: "keeper:graph/v1",
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    fake.agent.upsert("surface_z", {
      components: TEXT,
      catalogId: "keeper:graph/v1",
      slot: JOURNEY_INSPECTOR_AGENT_SLOT,
    });
    expect(shown()).toEqual([FILE]);
    expect(a2uiApp().store.getState().surfaces[X.surfaceId]?.slot).toBe(JOURNEY_FINDER_AGENT_SLOT);
    // Its definition changes in the slot: still no panel.
    fake.agent.upsert(X.surfaceId, {
      components: BADGE,
      catalogId: "keeper:graph/v1",
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    expect(shown()).toEqual([FILE]);
    // A slot no view of keeper's hosts (another device's module) opens in the strip.
    fake.agent.upsert(Y.surfaceId, { components: TEXT, slot: "notes/side/v1" });
    expect(shown()).toEqual([FILE, Y]);
    // Leaving the slot is a new definition: the surface opens in the strip.
    fake.agent.upsert(X.surfaceId, { components: BADGE, catalogId: "keeper:graph/v1" });
    expect(shown()).toEqual([FILE, Y, X]);
    expect(isHostedSlot(null)).toBe(false);
    expect(A2UI_HOSTED_SLOTS).toEqual([JOURNEY_FINDER_AGENT_SLOT, JOURNEY_INSPECTOR_AGENT_SLOT]);
  });

  it("closes the panel of a surface whose slot the journey hosts: restored at the baseline, or moved into it", () => {
    fake.agent.upsert(X.surfaceId, {
      components: TEXT,
      catalogId: "keeper:graph/v1",
      slot: JOURNEY_FINDER_AGENT_SLOT,
    });
    panels().openPanel(FILE);
    panels().presentPanel(X);
    expect(shown()).toEqual([FILE, X]);
    startA2uiSurfaces();
    expect(shown()).toEqual([FILE]);

    fake.agent.upsert(Y.surfaceId, { components: TEXT });
    expect(shown()).toEqual([FILE, Y]);
    fake.agent.upsert(Y.surfaceId, {
      components: TEXT,
      catalogId: "keeper:graph/v1",
      slot: JOURNEY_INSPECTOR_AGENT_SLOT,
    });
    expect(shown()).toEqual([FILE]);
  });

  it("starts once per document", () => {
    const subscribe = vi.spyOn(fake.transport, "subscribe");
    startA2uiSurfaces();
    startA2uiSurfaces();
    expect(subscribe).toHaveBeenCalledTimes(1);
  });
});

describe("Dismiss (E03-REQ-07)", () => {
  it("is one a2ui.surface_delete; on the answer no panel holds the surface", async () => {
    panels().openPanel(FILE);
    startA2uiSurfaces();
    fake.agent.upsert(Y.surfaceId, { components: TEXT });
    expect(shown()).toEqual([FILE, Y]);
    await expect(dismissA2uiSurface(Y.surfaceId)).resolves.toBe(true);
    expect(fake.calls).toEqual([
      { operation: "a2ui.surface_delete", input: { surface_id: Y.surfaceId } },
    ]);
    expect(shown()).toEqual([FILE]);
    expect(a2uiApp().store.getState().surfaces[Y.surfaceId]).toBeUndefined();
  });

  it("closes the panel of a surface already gone (NOT_FOUND)", async () => {
    panels().openPanel(FILE);
    panels().presentPanel(Y);
    await expect(dismissA2uiSurface(Y.surfaceId)).resolves.toBe(true);
    expect(shown()).toEqual([FILE]);
    expect(logged).toEqual([]);
  });

  it("drops a surface the store no longer holds from the mirror, so its re-creation opens again (review (Neon) 2)", async () => {
    const ghostly: A2uiTransport = {
      subscribe: fake.transport.subscribe,
      call: (operation, input) =>
        operation === "a2ui.surface_delete"
          ? Promise.reject({
              code: "NOT_FOUND",
              reason: "a2ui_unknown_surface",
              message: "gone",
              retryable: false,
            })
          : fake.transport.call(operation, input),
    };
    resetA2uiAppForTest(ghostly);
    panels().openPanel(FILE);
    startA2uiSurfaces();
    fake.agent.upsert(Y.surfaceId, { components: TEXT });
    expect(shown()).toEqual([FILE, Y]);
    // Its deleteSurface was lost (a lagging stream reopened): the mirror still holds it.
    await expect(dismissA2uiSurface(Y.surfaceId)).resolves.toBe(true);
    expect(shown()).toEqual([FILE]);
    expect(a2uiApp().store.getState().surfaces[Y.surfaceId]).toBeUndefined();
    fake.agent.remove(Y.surfaceId);
    fake.agent.upsert(Y.surfaceId, { components: TEXT });
    expect(shown()).toEqual([FILE, Y]);
  });

  it("keeps the panel and logs any other failure", async () => {
    const failing: A2uiTransport = {
      subscribe: fake.transport.subscribe,
      call: () =>
        Promise.reject({
          code: "INTERNAL",
          reason: "a2ui_internal",
          message: "x",
          retryable: false,
        }),
    };
    resetA2uiAppForTest(failing);
    panels().openPanel(FILE);
    panels().presentPanel(Y);
    await expect(dismissA2uiSurface(Y.surfaceId)).resolves.toBe(false);
    expect(shown()).toEqual([FILE, Y]);
    expect(logged.map((entry) => entry.source)).toEqual(["a2ui.dismiss"]);
  });

  it("keeps the panel and logs a NOT_FOUND that is not the store's unknown surface", async () => {
    const noModule: A2uiTransport = {
      subscribe: fake.transport.subscribe,
      call: () =>
        Promise.reject({
          code: "NOT_FOUND",
          reason: "unknown_operation",
          message: "a2ui.surface_delete",
          retryable: false,
        }),
    };
    resetA2uiAppForTest(noModule);
    panels().openPanel(FILE);
    panels().presentPanel(Y);
    await expect(dismissA2uiSurface(Y.surfaceId)).resolves.toBe(false);
    expect(shown()).toEqual([FILE, Y]);
    expect(logged.map((entry) => entry.source)).toEqual(["a2ui.dismiss"]);
  });
});

describe("the paint log (E03-REQ-23)", () => {
  it("the app mirror writes logA2uiPaint's line", () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => undefined);
    try {
      a2uiApp().reportPaint({ surfaceId: "surface_y", revision: 7, receivedAt: performance.now() });
      expect(info).toHaveBeenCalledTimes(1);
      expect(String(info.mock.calls[0]?.[0])).toMatch(
        /^a2ui\.paint surface=surface_y revision=7 ms=\d+\.\d paintedAtMs=\d+$/,
      );
    } finally {
      info.mockRestore();
    }
  });

  it("writes at most its bound in a minute", () => {
    let time = 0;
    const log = vi.fn();
    const bounded = boundedPaintLog(log, 2, () => time);
    const record = { surfaceId: "surface_y", revision: 1, ms: 1, paintedAtMs: 0 };
    bounded(record);
    bounded(record);
    bounded(record);
    expect(log).toHaveBeenCalledTimes(2);
    time = 60_000;
    bounded(record);
    expect(log).toHaveBeenCalledTimes(3);
  });
});

describe("window-end typed flush (Story 1.4, AD-18)", () => {
  const FORM = [
    { id: "root", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
  ];

  it("flushes pending debounced typing on writeAllNow and awaits durable confirmation", async () => {
    let confirmKeep!: (value: { surface_id: string; turn: number }) => void;
    let keepCalled = false;
    const base = createMemoryA2uiTransport();
    const wrapped: A2uiTransport = {
      subscribe: base.transport.subscribe,
      call(operation, input) {
        if (operation === "a2ui.typed_keep") {
          keepCalled = true;
          return new Promise((resolve) => {
            confirmKeep = resolve;
          }) as ReturnType<A2uiTransport["call"]>;
        }
        return base.transport.call(operation, input);
      },
    };
    resetA2uiAppForTest(wrapped);
    startA2uiSurfaces();
    base.agent.upsert("surface_x", { components: FORM });
    await Promise.resolve();
    await Promise.resolve();

    a2uiApp().rememberDraft("surface_x", { note: "Half typed before quit" });
    expect(keepCalled).toBe(false);

    let finished = false;
    const flushing = writeAllNow().then(() => {
      finished = true;
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(keepCalled).toBe(true);
    expect(finished).toBe(false);

    confirmKeep({ surface_id: "surface_x", turn: 1 });
    await flushing;
    expect(finished).toBe(true);
  });

  it("flushes pending typing before surface_delete when dismissed inside the 2s debounce window (HIGH 1)", async () => {
    vi.useFakeTimers();
    try {
      const base = createMemoryA2uiTransport();
      resetA2uiAppForTest(base.transport);
      startA2uiSurfaces();
      base.agent.upsert("surface_x", { components: FORM });
      await vi.advanceTimersByTimeAsync(0);

      a2uiApp().rememberDraft("surface_x", { note: "typed 150ms before dismiss" });
      await vi.advanceTimersByTimeAsync(150);

      expect(await dismissA2uiSurface("surface_x")).toBe(true);
      await vi.advanceTimersByTimeAsync(3_000);

      expect(base.calls.map((c) => c.operation)).toEqual([
        "a2ui.typed_get",
        "a2ui.typed_keep",
        "a2ui.surface_delete",
      ]);
      expect(base.calls[1]?.input).toEqual({
        surface_id: "surface_x",
        typed: { "/draft/note": "typed 150ms before dismiss" },
        turn: 1,
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("drains newer edits during dismiss flush before calling surface_delete, and defers dismiss when locked (HIGH 1)", async () => {
    vi.useFakeTimers();
    try {
      // 1. Newer edit typed while dismiss's typed_keep is in flight must also commit before surface_delete.
      const base = createMemoryA2uiTransport();
      let releaseGate!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      let gatedOnce = false;
      resetA2uiAppForTest({
        subscribe: base.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_keep" && !gatedOnce) {
            gatedOnce = true;
            await gate;
          }
          return base.transport.call(op, input);
        },
      });
      startA2uiSurfaces();
      base.agent.upsert("surface_x", { components: FORM });
      await vi.advanceTimersByTimeAsync(0);

      a2uiApp().rememberDraft("surface_x", { note: "first edit" });
      const dismissing = dismissA2uiSurface("surface_x");
      await vi.advanceTimersByTimeAsync(0);
      expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);

      a2uiApp().rememberDraft("surface_x", { note: "final edit before dismiss" });
      releaseGate();
      expect(await dismissing).toBe(true);

      const keepInputs = base.calls
        .filter((c) => c.operation === "a2ui.typed_keep")
        .map((c) => c.input);
      expect(keepInputs).toHaveLength(2);
      expect(keepInputs[1]).toEqual({
        surface_id: "surface_x",
        typed: { "/draft/note": "final edit before dismiss" },
        turn: 1,
      });
      expect(base.calls[base.calls.length - 1]?.operation).toBe("a2ui.surface_delete");

      // 2. When locked, dismiss MUST NOT call surface_delete or discard in-memory typing.
      const lockedBase = createMemoryA2uiTransport();
      resetPanelsStoreForTest();
      panels().openPanel(FILE);
      resetA2uiAppForTest(lockedBase.transport);
      startA2uiSurfaces();
      lockedBase.agent.upsert("surface_y", { components: FORM });
      await vi.advanceTimersByTimeAsync(0);
      lockedBase.setLocked(true);
      a2uiApp().rememberDraft("surface_y", { note: "DO-NOT-DISCARD-LOCKED" });
      logged.length = 0;

      expect(await dismissA2uiSurface("surface_y")).toBe(false);
      expect(lockedBase.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
      expect(a2uiApp().draft("surface_y")).toEqual({ note: "DO-NOT-DISCARD-LOCKED" });
      expect(shown()).toContainEqual(Y);
      expect(JSON.stringify(logged)).not.toContain("DO-NOT-DISCARD-LOCKED");
    } finally {
      vi.useRealTimers();
    }
  });

  it("blocks dismissA2uiSurface and writeAllNow on owner conflict (H3)", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

    // 1. Owner conflict prevents dismissal (no surface_delete called).
    {
      const base = createMemoryA2uiTransport();
      base.agent.upsert("surface_x", { components: FORM });
      resetA2uiAppForTest(base.transport);
      startA2uiSurfaces();
      await flushTick();
      a2uiApp().rememberDraft("surface_x", { note: "unsaved A" });
      base.setOwner("account-b");

      const ok = await dismissA2uiSurface("surface_x");
      expect(ok).toBe(false);
      expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
    }

    // 2. Owner conflict prevents writeAllNow confirmation.
    {
      const base = createMemoryA2uiTransport();
      base.agent.upsert("surface_x", { components: FORM });
      resetA2uiAppForTest(base.transport);
      startA2uiSurfaces();
      await flushTick();
      a2uiApp().rememberDraft("surface_x", { note: "unsaved A" });
      base.setOwner("account-b");

      expect(await writeAllNow()).toBe(false);
    }

    // 3. Queued follow-up retirement behind an in-flight conflicting typed_keep still blocks dismissA2uiSurface (H3).
    vi.useFakeTimers();
    try {
      const form = [
        { id: "root", component: "Column", children: ["first", "second", "send"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
        { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
        },
      ];
      const base = createMemoryA2uiTransport({ holdActions: true });
      base.setOwner("alpha");
      base.agent.upsert("review_panel", { components: form });
      let releaseKeep!: () => void;
      const keepGate = new Promise<void>((resolve) => {
        releaseKeep = resolve;
      });
      let refused = false;
      let dispatched = false;
      resetA2uiAppForTest({
        subscribe: base.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_keep" && !dispatched) {
            dispatched = true;
            await keepGate;
          }
          try {
            return await base.transport.call(op, input);
          } catch (err) {
            if ((err as { reason?: string }).reason === "a2ui_typed_owner_changed") {
              refused = true;
            }
            throw err;
          }
        },
      });
      startA2uiSurfaces();
      await vi.advanceTimersByTimeAsync(0);
      const app = a2uiApp();
      app.rememberDraft("review_panel", { a: "sent", b: "must save" });
      await vi.advanceTimersByTimeAsync(2_100);
      expect(dispatched).toBe(true);

      app.emitAction("review_panel", {
        sourceComponentId: "send",
        event: "send",
        context: { a: "sent" },
      });
      await vi.advanceTimersByTimeAsync(0);
      base.releaseActions();
      await vi.advanceTimersByTimeAsync(0);
      base.setOwner("beta");

      const pending = dismissA2uiSurface("review_panel");
      await vi.advanceTimersByTimeAsync(0);
      releaseKeep();
      await vi.advanceTimersByTimeAsync(0);
      const outcome = await pending;

      expect(refused).toBe(true);
      expect(outcome).toBe(false);
      expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
    } finally {
      vi.useRealTimers();
    }

    // 4. Owner mismatch detected during an in-flight hydration before dismissal blocks surface_delete.
    vi.useFakeTimers();
    try {
      const form = [
        { id: "root", component: "Column", children: ["first", "second", "send"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
        { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
        },
      ];
      const base = createMemoryA2uiTransport();
      base.setOwner("alpha");
      base.agent.upsert("dismiss_owner_read", { components: form });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let reads = 0;
      resetA2uiAppForTest({
        subscribe: base.transport.subscribe,
        call: async (op, input) => {
          const answer = await base.transport.call(op, input);
          if (op === "a2ui.typed_get" && ++reads === 2) {
            await gate;
          }
          return answer;
        },
      });
      startA2uiSurfaces();
      await vi.advanceTimersByTimeAsync(0);
      const app = a2uiApp();
      app.rememberDraft("dismiss_owner_read", { a: "alpha unsaved" });
      base.setOwner("beta");
      base.agent.upsert("dismiss_owner_read", { components: form });
      await vi.advanceTimersByTimeAsync(0);
      expect(app.hasPendingTyped("dismiss_owner_read")).toBe(true);
      expect(reads).toBe(2);

      const pending = dismissA2uiSurface("dismiss_owner_read");
      await vi.advanceTimersByTimeAsync(0);
      expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
      release();
      await vi.advanceTimersByTimeAsync(0);
      expect(await pending).toBe(false);
      expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
    } finally {
      vi.useRealTimers();
    }

    // 5. A stale successful write cannot confirm a newer discarded edit and must block dismissal.
    vi.useFakeTimers();
    try {
      const form = [
        { id: "root", component: "Column", children: ["first"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      ];
      const base = createMemoryA2uiTransport();
      base.setOwner("alpha");
      base.agent.upsert("dismiss_stale_ack", { components: form });
      let releaseKeep!: () => void;
      const keepGate = new Promise<void>((resolve) => {
        releaseKeep = resolve;
      });
      let keeps = 0;
      resetA2uiAppForTest({
        subscribe: base.transport.subscribe,
        call: async (op, input) => {
          const answer = await base.transport.call(op, input);
          if (op === "a2ui.typed_keep" && ++keeps === 1) {
            await keepGate;
          }
          return answer;
        },
      });
      startA2uiSurfaces();
      await vi.advanceTimersByTimeAsync(0);
      const app = a2uiApp();
      app.rememberDraft("dismiss_stale_ack", { a: "first" });
      const firstFlush = app.flushTyped("dismiss_stale_ack");
      await vi.advanceTimersByTimeAsync(0);
      app.rememberDraft("dismiss_stale_ack", { a: "second" });
      const dismissed = dismissA2uiSurface("dismiss_stale_ack");
      await vi.advanceTimersByTimeAsync(0);
      base.setOwner("beta");
      base.agent.patch("dismiss_stale_ack", [{ path: "/state/item", value: 1 }]);
      await vi.advanceTimersByTimeAsync(0);
      releaseKeep();
      await vi.advanceTimersByTimeAsync(0);
      await firstFlush;
      expect(await dismissed).toBe(false);
      expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
    } finally {
      vi.useRealTimers();
    }

    // 6. Dismissal or shutdown begun before edit 2 must fail if edit 2 is discarded at owner switch.
    for (const mode of ["dismiss", "shutdown"] as const) {
      vi.useFakeTimers();
      try {
        const form = [
          { id: "root", component: "Column", children: ["first"] },
          { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
        ];
        const base = createMemoryA2uiTransport();
        base.setOwner("alpha");
        base.agent.upsert("dismiss_edit2_discard", { components: form });
        let releaseKeep!: () => void;
        const keepGate = new Promise<void>((resolve) => {
          releaseKeep = resolve;
        });
        let keeps = 0;
        resetA2uiAppForTest({
          subscribe: base.transport.subscribe,
          call: async (op, input) => {
            const answer = await base.transport.call(op, input);
            if (op === "a2ui.typed_keep" && ++keeps === 1) {
              await keepGate;
            }
            return answer;
          },
        });
        startA2uiSurfaces();
        await vi.advanceTimersByTimeAsync(0);
        const app = a2uiApp();
        app.rememberDraft("dismiss_edit2_discard", { a: "first" });
        const waiter =
          mode === "dismiss" ? dismissA2uiSurface("dismiss_edit2_discard") : writeAllNow();
        await vi.advanceTimersByTimeAsync(0);
        expect(base.peekTyped("dismiss_edit2_discard", "alpha")).toEqual({ "/draft/a": "first" });
        app.rememberDraft("dismiss_edit2_discard", { a: "second" });
        base.setOwner("beta");
        base.agent.patch("dismiss_edit2_discard", [{ path: "/state/item", value: 1 }]);
        await vi.advanceTimersByTimeAsync(0);
        releaseKeep();
        await vi.advanceTimersByTimeAsync(0);
        expect(await waiter).toBe(false);
        expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
      } finally {
        vi.useRealTimers();
      }
    }
  });

  it("synchronously quarantines and revalidates idle surfaces when accountStore transitions accounts (R707)", async () => {
    const form = [
      { id: "root", component: "Column", children: ["first"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
    ];
    accountStore.setState({
      vm: {
        ...NO_ACCOUNT,
        configured: true,
        id: "org-a",
        issuerHost: "a.example.test",
        state: "ready",
        identity: { login: "alice", displayName: "Alice", email: null, roles: [] },
        revision: 1,
      },
    });
    try {
      const base = createMemoryA2uiTransport();
      base.setOwner("alpha");
      base.agent.upsert("idle_panel", { components: form });
      base.seedTyped("idle_panel", { "/draft/a": "alpha-secret" });
      resetA2uiAppForTest(base.transport);
      startA2uiSurfaces();
      await Promise.resolve();
      await Promise.resolve();
      expect(a2uiApp().draft("idle_panel")).toEqual({ a: "alpha-secret" });

      base.setOwner("beta");
      base.seedTyped("idle_panel", { "/draft/a": "beta-saved" });
      accountStore.getState().setVm({
        ...NO_ACCOUNT,
        configured: true,
        id: "org-b",
        issuerHost: "b.example.test",
        state: "ready",
        identity: { login: "bob", displayName: "Bob", email: null, roles: [] },
        revision: 2,
      });
      // Synchronously hidden before revalidation settles.
      expect(a2uiApp().draft("idle_panel")).toBeUndefined();
      await Promise.resolve();
      await Promise.resolve();
      expect(a2uiApp().draft("idle_panel")).toEqual({ a: "beta-saved" });
    } finally {
      accountStore.setState({ vm: NO_ACCOUNT });
    }
  });

  it("hides idle drafts on pairing/device removal changes without org-account changes (R811)", async () => {
    const status: HqStatusVm = {
      server: "https://hq.example.test",
      phase: "paired",
      device: { name: "desktop", clientId: "dev-1" },
      databases: [],
      devices: [],
      waitingHere: 0,
      sentence: "",
      offer: null,
      signIn: { state: "unavailable", namePending: false, sentence: null },
    };
    const listeners = new Set<(next: HqStatusVm) => void>();
    vi.mocked(hqStatusSubscribe).mockImplementation(async (cb) => {
      listeners.add(cb);
      cb(status);
      return "hq-sub-1";
    });
    const base = createMemoryA2uiTransport();
    base.setOwner("paired-alpha");
    base.agent.upsert("paired_panel", { components: FORM });
    base.seedTyped("paired_panel", { "/draft/note": "paired-secret" });
    resetA2uiAppForTest(base.transport);
    startA2uiSurfaces();
    await Promise.resolve();
    await Promise.resolve();
    expect(a2uiApp().draft("paired_panel")).toEqual({ note: "paired-secret" });

    // Device removed without changing optional org accountStore.
    base.setOwner("local");
    for (const listener of listeners) {
      listener({ ...status, phase: "removed", device: null });
    }
    expect(a2uiApp().draft("paired_panel")).toBeUndefined();
    await Promise.resolve();
    await Promise.resolve();
    expect(a2uiApp().draft("paired_panel")).toBeUndefined();

    // Re-pairing to a new server/clientId also revalidates idle drafts.
    base.seedTyped("paired_panel", { "/draft/note": "local-draft" });
    for (const listener of listeners) {
      listener({ ...status, phase: "notPaired", device: null });
    }
    await Promise.resolve();
    await Promise.resolve();
    expect(a2uiApp().draft("paired_panel")).toEqual({ note: "local-draft" });

    base.setOwner("paired-beta");
    for (const listener of listeners) {
      listener({ ...status, phase: "paired", device: { name: "desktop", clientId: "dev-2" } });
    }
    expect(a2uiApp().draft("paired_panel")).toBeUndefined();
    await Promise.resolve();
    await Promise.resolve();
    expect(a2uiApp().draft("paired_panel")).toBeUndefined();
  });

  it("keeps what is typed before it is known who is signed in, and saves it for them once it is", async () => {
    vi.useFakeTimers();
    try {
      const status: HqStatusVm = {
        server: "https://hq.example.test",
        phase: "notPaired",
        device: null,
        databases: [],
        devices: [],
        waitingHere: 0,
        sentence: "",
        offer: null,
        signIn: { state: "unavailable", namePending: false, sentence: null },
        holder: { kind: "failed" },
      };
      let deliver!: (vm: HqStatusVm) => void;
      vi.mocked(hqStatusSubscribe).mockImplementation(async (cb) => {
        deliver = cb;
        cb(status);
        return "hq-holder-sub";
      });
      const base = createMemoryA2uiTransport();
      base.seedTyped("early_panel", { "/draft/note": "of nobody" }, "local");
      base.seedTyped("early_panel", { "/draft/other": "of ana, before" }, "ana");
      base.setOwnerUnknownYet();
      base.agent.upsert("early_panel", { components: FORM });
      resetA2uiAppForTest(base.transport);
      startA2uiSurfaces();
      const page = await pageThatEnds();
      a2uiApp().rememberDraft("early_panel", { note: "typed at once" });
      await vi.advanceTimersByTimeAsync(6_000);
      // It stays under the person's eyes, is nobody's on the disk, and a quit says so.
      expect(a2uiApp().draft("early_panel")).toEqual({ note: "typed at once" });
      for (const owner of ["local", "ana"]) {
        expect(base.peekTyped("early_panel", owner)?.["/draft/note"]).not.toBe("typed at once");
      }
      page.quits(41);
      await vi.advanceTimersByTimeAsync(0);
      expect(page.said(41)).toBe(false);

      // The same phase, server and device: only whose it is was read at last. A save that comes before
      // the window hears of it does not go over what ana had.
      base.setOwner("ana");
      a2uiApp().rememberDraft("early_panel", { note: "typed at once" });
      await vi.advanceTimersByTimeAsync(2_100);
      expect(base.peekTyped("early_panel", "ana")).toEqual({ "/draft/other": "of ana, before" });
      deliver({
        ...status,
        holder: {
          kind: "person",
          server: "https://hq.example.test",
          actorId: "ana",
          clientId: "ana.1",
        },
      });
      await vi.advanceTimersByTimeAsync(2_100);
      expect(a2uiApp().draft("early_panel")).toEqual({
        note: "typed at once",
        other: "of ana, before",
      });
      expect(base.peekTyped("early_panel", "ana")).toEqual({
        "/draft/note": "typed at once",
        "/draft/other": "of ana, before",
      });
      expect(base.peekTyped("early_panel", "local")).toEqual({ "/draft/note": "of nobody" });
      page.quits(42);
      await vi.advanceTimersByTimeAsync(0);
      expect(page.said(42)).toBe(true);
      page.stop();
    } finally {
      vi.useRealTimers();
    }
  });

  it("lets a person dismiss a panel they typed into while it is not known who is signed in, and not under a lock", async () => {
    const base = createMemoryA2uiTransport();
    base.setOwnerUnknownYet();
    base.agent.upsert("no_store", { components: FORM });
    base.agent.upsert("shut", { components: FORM });
    resetA2uiAppForTest(base.transport);
    startA2uiSurfaces();
    await Promise.resolve();
    await Promise.resolve();
    a2uiApp().rememberDraft("no_store", { note: "words" });
    expect(await dismissA2uiSurface("no_store")).toBe(true);
    expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(true);

    // Known and saved once; a lock after that is a lock.
    base.setOwner("ana");
    a2uiApp().invalidateAccount();
    await Promise.resolve();
    await Promise.resolve();
    a2uiApp().rememberDraft("shut", { note: "saved" });
    expect(await a2uiApp().flushTyped("shut")).toBe(true);
    a2uiApp().rememberDraft("shut", { note: "words" });
    base.setLocked(true);
    expect(await dismissA2uiSurface("shut")).toBe(false);
    expect(a2uiApp().draft("shut")).toEqual({ note: "words" });
  });

  it("revalidates hidden scoped intents on unbound dismiss and does not say that all is written when unscoped edits are discarded (R806, R818)", async () => {
    vi.useFakeTimers();
    try {
      // 1. R818: temporary unbinding + same-owner invalidateAccount + dismiss persists new text.
      const base = createMemoryA2uiTransport();
      base.setOwner("alpha");
      base.agent.upsert("unbound_dismiss", { components: FORM });
      base.seedTyped("unbound_dismiss", { "/draft/note": "old" });
      resetA2uiAppForTest(base.transport);
      startA2uiSurfaces();
      await vi.advanceTimersByTimeAsync(0);

      a2uiApp().rememberDraft("unbound_dismiss", { note: "new" });
      base.agent.upsert("unbound_dismiss", {
        components: [{ id: "root", component: "Text", text: "unbound" }],
      });
      await vi.advanceTimersByTimeAsync(0);
      a2uiApp().invalidateAccount();
      await vi.advanceTimersByTimeAsync(0);

      const dismissed = await dismissA2uiSurface("unbound_dismiss");
      expect(dismissed).toBe(true);
      expect(base.calls.find((c) => c.operation === "a2ui.typed_keep")?.input).toMatchObject({
        typed: { "/draft/note": "new" },
      });

      // 2. R806: shutdown while an unscoped locked edit is discarded must not say that all is written.
      const lockedBase = createMemoryA2uiTransport();
      lockedBase.setOwner("alpha");
      lockedBase.agent.upsert("locked_shutdown", { components: FORM });
      lockedBase.setLocked(true);
      resetA2uiAppForTest(lockedBase.transport);
      startA2uiSurfaces();
      await vi.advanceTimersByTimeAsync(0);

      let releaseOther!: () => void;
      const otherGate = new Promise<void>((resolve) => {
        releaseOther = resolve;
      });
      const unregisterOther = writesWhenAsked(
        () => otherGate,
        () => [],
      );
      const page = await pageThatEnds();
      try {
        page.quits(12);
        await vi.advanceTimersByTimeAsync(0);
        a2uiApp().rememberDraft("locked_shutdown", { note: "late-unscoped" });
        expect(a2uiApp().hasPendingTyped("locked_shutdown")).toBe(true);
        lockedBase.agent.patch("locked_shutdown", [{ path: "/state/item", value: 1 }]);
        await vi.advanceTimersByTimeAsync(0);
        releaseOther();
        await vi.advanceTimersByTimeAsync(0);
        expect(lockedBase.peekTyped("locked_shutdown")).toBeNull();
        expect(page.said(12)).toBe(false);
      } finally {
        page.stop();
        unregisterOther();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("revalidates already-started panels on delayed first HQ status, preserves newer edits when dismiss/shutdown joins an old failed save, and blocks shutdown ack on live deletion (R901, R905, R916)", async () => {
    vi.useFakeTimers();
    try {
      const status: HqStatusVm = {
        server: "https://hq.example.test",
        phase: "paired",
        device: { name: "desktop", clientId: "dev-1" },
        databases: [],
        devices: [],
        waitingHere: 0,
        sentence: "",
        offer: null,
        signIn: { state: "unavailable", namePending: false, sentence: null },
      };

      // 1. R905: delayed first hqStatusSubscribe callback after mirror startup revalidates panels,
      //    while subsequent identical snapshots remain no-ops.
      {
        let deliver!: (vm: HqStatusVm) => void;
        let releaseSub!: () => void;
        const subGate = new Promise<void>((resolve) => {
          releaseSub = resolve;
        });
        vi.mocked(hqStatusSubscribe).mockImplementation(async (cb) => {
          deliver = cb;
          await subGate;
          return "hq-delayed-sub";
        });
        const base = createMemoryA2uiTransport();
        base.setOwner("A");
        base.agent.upsert("delayed_status_panel", { components: FORM });
        base.seedTyped("delayed_status_panel", { "/draft/note": "A-only" });
        let reads = 0;
        const tracked: A2uiTransport = {
          subscribe: base.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.typed_get") {
              reads += 1;
            }
            return base.transport.call(op, input);
          },
        };
        resetA2uiAppForTest(tracked);
        startA2uiSurfaces();
        await vi.advanceTimersByTimeAsync(0);
        expect(a2uiApp().draft("delayed_status_panel")).toEqual({ note: "A-only" });
        expect(reads).toBe(1);

        base.setOwner("B");
        const nextStatus: HqStatusVm = {
          ...status,
          device: { name: "desktop", clientId: "dev-2" },
        };
        deliver(nextStatus);
        releaseSub();
        await vi.advanceTimersByTimeAsync(0);
        expect(a2uiApp().draft("delayed_status_panel")).toBeUndefined();
        expect(reads).toBe(2);

        // Identical subsequent snapshots remain no-ops.
        deliver({ ...nextStatus, waitingHere: 1 });
        deliver({ ...nextStatus });
        await vi.advanceTimersByTimeAsync(0);
        expect(reads).toBe(2);
      }

      // 2. R901 (dismiss & shutdown): joining an older failed save withholds dismissal,
      //    and the word that all is written, while draining/scheduling the newer edit without stranding it.
      for (const join of ["dismiss", "shutdown"] as const) {
        vi.mocked(hqStatusSubscribe).mockImplementation(async () => "hq-r901-sub");
        let releaseFail!: () => void;
        const failGate = new Promise<void>((resolve) => {
          releaseFail = resolve;
        });
        const base = createMemoryA2uiTransport();
        base.setOwner("A");
        base.agent.upsert("r901_panel", { components: FORM });
        let writes = 0;
        const wrapped: A2uiTransport = {
          subscribe: base.transport.subscribe,
          call: async (op, input) => {
            const wn = op === "a2ui.typed_keep" ? ++writes : 0;
            const ans = await base.transport.call(op, input);
            if (wn === 1) {
              await failGate;
              throw new Error("lost first reply");
            }
            return ans;
          },
        };
        resetA2uiAppForTest(wrapped);
        startA2uiSurfaces();
        await vi.advanceTimersByTimeAsync(0);

        a2uiApp().rememberDraft("r901_panel", { note: "one" });
        await vi.advanceTimersByTimeAsync(2_100);
        expect(base.peekTyped("r901_panel")).toEqual({ "/draft/note": "one" });
        a2uiApp().rememberDraft("r901_panel", { note: "two" });

        const page = await pageThatEnds();
        try {
          const joined = join === "dismiss" ? dismissA2uiSurface("r901_panel") : page.quits(18);
          await vi.advanceTimersByTimeAsync(0);
          releaseFail();
          await vi.advanceTimersByTimeAsync(0);
          if (join === "dismiss") {
            expect(await joined).toBe(false);
            expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
          } else {
            expect(page.said(18)).toBe(false);
          }
          expect(a2uiApp().draft("r901_panel")).toEqual({ note: "two" });
          await vi.advanceTimersByTimeAsync(6_000);
          expect(base.peekTyped("r901_panel")).toEqual({ "/draft/note": "two" });
          expect(writes).toBe(2);
          expect(a2uiApp().hasPendingTyped("r901_panel")).toBe(false);
        } finally {
          page.stop();
        }
      }

      // 3. R916: shutdown writer cannot confirm a late locked edit lost to live deletion.
      {
        const base = createMemoryA2uiTransport();
        base.setOwner("A");
        base.agent.upsert("r916_panel", { components: FORM });
        base.setLocked(true);
        resetA2uiAppForTest(base.transport);
        startA2uiSurfaces();
        await vi.advanceTimersByTimeAsync(0);

        let releaseOther!: () => void;
        const otherGate = new Promise<void>((resolve) => {
          releaseOther = resolve;
        });
        const unregisterOther = writesWhenAsked(
          () => otherGate,
          () => [],
        );
        const page = await pageThatEnds();
        try {
          page.quits(20);
          await vi.advanceTimersByTimeAsync(0);
          a2uiApp().rememberDraft("r916_panel", { note: "late-before-delete" });
          base.agent.remove("r916_panel");
          await vi.advanceTimersByTimeAsync(0);
          releaseOther();
          await vi.advanceTimersByTimeAsync(0);
          expect(base.peekTyped("r916_panel")).toBeNull();
          expect(page.said(20)).toBe(false);
        } finally {
          page.stop();
          unregisterOther();
        }
      }
    } finally {
      vi.useRealTimers();
    }
  });
});
