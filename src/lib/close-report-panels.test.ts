/** keeper quits or locks: what a person typed into an agent's panel is written, or the page says that it is not. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { countNow } from "@/lib/close-edits";
import { writesWhenAsked } from "@/lib/draft-writes";
import { windowReportEdits } from "@/lib/ipc/client";
import type { ReportEditsVm } from "@/lib/ipc/gen/ReportEditsVm";
import { HeldWords } from "@/lib/kept-texts";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { pageThatEnds } from "@/test/page-ends";

vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowEditsOpen: vi.fn(),
  windowEditsTold: vi.fn(),
  windowReportEdits: vi.fn(),
}));

const settle = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  resetA2uiAppForTest();
  vi.useRealTimers();
});

it.each([
  "quits",
  "locks",
] as const)("does not say that all is written where a writer answers false: keeper %s", async (ends) => {
  const page = await pageThatEnds();
  const forget = writesWhenAsked(
    () => Promise.resolve(false),
    () => [],
  );
  page[ends](4);
  await settle();
  expect(page.said(4)).toBe(false);
  forget();
  page[ends](5);
  await settle();
  expect(page.said(5)).toBe(true);
  page.stop();
});

it("counts what is typed into a panel from the key until it is kept, and no longer", async () => {
  const components = [
    { id: "root", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
  ];
  const base = createMemoryA2uiTransport();
  let lands = () => {};
  let disk = Promise.resolve();
  resetA2uiAppForTest({
    subscribe: base.transport.subscribe,
    call: async (op, input) => {
      if (op === "a2ui.typed_keep") await disk;
      return base.transport.call(op, input);
    },
  });
  startA2uiSurfaces();
  base.agent.upsert("test_form", { components });
  await settle();
  const [none, one] = [0, 1].map((drafts) => ({ files: 0, drafts }));
  expect(countNow()).toEqual(none);
  disk = new Promise((ok) => {
    lands = ok;
  });
  a2uiApp().rememberDraft("test_form", { note: "half a thought" });
  expect(countNow()).toEqual(one);
  await vi.advanceTimersByTimeAsync(3_000);
  // Its write is under way.
  expect(countNow()).toEqual(one);
  lands();
  await settle();
  expect(base.peekTyped("test_form")).toEqual({ "/draft/note": "half a thought" });
  expect(countNow()).toEqual(none);
  base.setLocked(true);
  a2uiApp().rememberDraft("test_form", { note: "half a thought more" });
  await vi.advanceTimersByTimeAsync(3_000);
  expect(countNow()).toEqual(one);
});

it("does not say that all is written when A2UI typed_keep is locked, preserving /draft in memory (HIGH 2)", async () => {
  const components = [
    { id: "root", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
  ];
  const base = createMemoryA2uiTransport();
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
  base.agent.upsert("test_form", { components });
  await settle();

  base.setLocked(true);
  a2uiApp().rememberDraft("test_form", { note: "working while locked" });
  const page = await pageThatEnds();
  page.quits(10);
  await settle();
  page.stop();

  expect(base.calls.some((c) => c.operation === "a2ui.typed_keep")).toBe(true);
  expect(a2uiApp().draft("test_form")).toEqual({ note: "working while locked" });
  expect(base.peekTyped("test_form")).toBeNull();
  expect(page.said(10)).toBe(false);
});

it("drains edits typed while the last flush is in flight before it says that all is written (HIGH 2)", async () => {
  const components = [
    { id: "root", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
  ];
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
  base.agent.upsert("test_form", { components });
  await settle();

  a2uiApp().rememberDraft("test_form", { note: "revision one" });
  const page = await pageThatEnds();
  page.quits(11);
  await settle();
  expect(page.said(11)).toBeNull();

  a2uiApp().rememberDraft("test_form", { note: "revision two" });
  releaseGate();
  await settle();
  page.stop();

  expect(page.said(11)).toBe(true);
  expect(base.peekTyped("test_form")).toEqual({ "/draft/note": "revision two" });
});

it("does not say that all is written when A2UI typed_keep hits an owner conflict (H3)", async () => {
  const components = [
    { id: "root", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
  ];
  const base = createMemoryA2uiTransport();
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
  base.agent.upsert("account_form", { components });
  await settle();

  a2uiApp().rememberDraft("account_form", { note: "Account A pending" });
  base.setOwner("account-b");

  const page = await pageThatEnds();
  page.quits(20);
  await settle();
  page.stop();

  expect(base.peekTyped("account_form")).toBeNull();
  expect(page.said(20)).toBe(false);
});

it("does not say that all is written when a queued retirement follows a conflicting typed_keep (H3)", async () => {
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
  await settle();

  const app = a2uiApp();
  app.rememberDraft("review_panel", { a: "sent", b: "must save" });
  await vi.advanceTimersByTimeAsync(2_100);
  expect(dispatched).toBe(true);

  app.emitAction("review_panel", {
    sourceComponentId: "send",
    event: "send",
    context: { a: "sent" },
  });
  await settle();
  base.releaseActions();
  await settle();
  base.setOwner("beta");

  const page = await pageThatEnds();
  page.quits(21);
  await settle();
  expect(page.said(21)).toBeNull();

  releaseKeep();
  await settle();
  page.stop();

  expect(refused).toBe(true);
  expect(page.said(21)).toBe(false);
});

it("does not say that all is written when an in-flight owner-switch hydration discards unsaved A2UI typing", async () => {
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
  base.agent.upsert("window_end_owner_read", { components: form });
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
  await settle();
  const app = a2uiApp();
  app.rememberDraft("window_end_owner_read", { a: "alpha unsaved" });
  base.setOwner("beta");
  base.agent.upsert("window_end_owner_read", { components: form });
  await settle();
  expect(app.hasPendingTyped("window_end_owner_read")).toBe(true);
  expect(reads).toBe(2);

  const page = await pageThatEnds();
  page.quits(22);
  await settle();
  expect(page.said(22)).toBeNull();
  release();
  await settle();
  page.stop();
  expect(page.said(22)).toBe(false);
});

it("does not say that all is written when a stale successful write resolves after a newer edit was discarded on owner switch", async () => {
  const form = [
    { id: "root", component: "Column", children: ["first"] },
    { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
  ];
  const base = createMemoryA2uiTransport();
  base.setOwner("alpha");
  base.agent.upsert("window_end_stale_ack", { components: form });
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
  await settle();
  const app = a2uiApp();
  app.rememberDraft("window_end_stale_ack", { a: "first" });
  const firstFlush = app.flushTyped("window_end_stale_ack");
  await settle();
  app.rememberDraft("window_end_stale_ack", { a: "second" });

  const page = await pageThatEnds();
  page.quits(23);
  await settle();
  expect(page.said(23)).toBeNull();

  base.setOwner("beta");
  base.agent.patch("window_end_stale_ack", [{ path: "/state/item", value: 1 }]);
  await settle();
  releaseKeep();
  await settle();
  await firstFlush;
  page.stop();
  expect(page.said(23)).toBe(false);
});

it("does not say that all is written when an initially clean sibling panel is edited and discarded during another panel's write (R708)", async () => {
  const form = [
    { id: "root", component: "Column", children: ["first"] },
    { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
  ];
  const base = createMemoryA2uiTransport();
  base.setOwner("alpha");
  base.agent.upsert("panel_one", { components: form });
  base.agent.upsert("panel_two", { components: form });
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
  await settle();
  const app = a2uiApp();
  app.rememberDraft("panel_one", { a: "first" });

  const page = await pageThatEnds();
  page.quits(24);
  await settle();
  expect(base.peekTyped("panel_one", "alpha")).toEqual({ "/draft/a": "first" });

  app.rememberDraft("panel_two", { a: "second" });
  base.setOwner("beta");
  base.agent.patch("panel_two", [{ path: "/state/n", value: 1 }]);
  await settle();
  releaseKeep();
  await settle();
  page.stop();

  expect(base.peekTyped("panel_two", "alpha")).toBeNull();
  expect(page.said(24)).toBe(false);
});

it("drains late A2UI edits typed while another registered writer is pending before it says that all is written (R725)", async () => {
  const form = [
    { id: "root", component: "Column", children: ["first"] },
    { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
  ];
  const base = createMemoryA2uiTransport();
  base.setOwner("alpha");
  base.agent.upsert("late_panel", { components: form });
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
  await settle();

  let releaseOther!: () => void;
  const otherGate = new Promise<void>((resolve) => {
    releaseOther = resolve;
  });
  const unregister = writesWhenAsked(
    () => otherGate,
    () => [],
  );
  const page = await pageThatEnds();
  try {
    page.quits(25);
    await settle();
    a2uiApp().rememberDraft("late_panel", { a: "late" });
    releaseOther();
    await settle();
    expect(page.said(25)).toBe(true);
    expect(base.peekTyped("late_panel")).toEqual({ "/draft/a": "late" });
  } finally {
    page.stop();
    unregister();
  }
});

it("does not say that all is written when panel text is typed and lost after the writers settled, while a note is on its way to the disk", async () => {
  const base = createMemoryA2uiTransport();
  base.agent.upsert("late_loss", {
    components: [
      { id: "root", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
    ],
  });
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
  await settle();
  const page = await pageThatEnds();
  const note = new HeldWords("note:vault", "note", () => "Note: Pier");
  const forget = writesWhenAsked(
    () => {
      note.rescue("# Pier", 1, true);
    },
    () => [],
  );
  let landed = () => {};
  vi.mocked(windowReportEdits).mockImplementationOnce(
    (report) =>
      new Promise<ReportEditsVm>((done) => {
        landed = () =>
          done({
            confirmedIds: report.texts.map((text) => text.id),
            failed: [],
            removalError: null,
          });
      }),
  );
  page.quits(26);
  await settle();
  expect(page.said(26)).toBeNull();

  // Every writer has answered by now. The agent takes the panel away with the words just typed into it.
  a2uiApp().rememberDraft("late_loss", { note: "gone with its panel" });
  base.agent.remove("late_loss");
  await settle();
  landed();
  await settle();
  expect(base.peekTyped("late_loss")).toBeNull();
  expect(page.said(26)).toBe(false);
  forget();
  page.stop();
});
