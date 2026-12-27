import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const logged = vi.hoisted(() => [] as { source: string; raw: unknown }[]);

vi.mock("@/lib/failure", () => ({
  logFailure: (source: string) => (raw: unknown) => {
    logged.push({ source, raw });
  },
}));

import { writeAllNow } from "@/lib/draft-writes";
import type { PanelTargetVm } from "@/lib/ipc/client";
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
});
