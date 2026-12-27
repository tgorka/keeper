/** keeper ends: what waits in a page is written, and what nobody saved is handed over where nobody is asked. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DraftWriteUnconfirmedError, writesWhenAsked } from "@/lib/draft-writes";
import { windowEndFollow, windowEndKeep, windowEndSaid } from "@/lib/ipc/client";
import type { EndingVm } from "@/lib/ipc/gen/EndingVm";
import { followEnd } from "@/lib/last-words";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";

vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  windowEndFollow: vi.fn(),
  windowEndKeep: vi.fn(async () => {}),
  windowEndSaid: vi.fn(async () => {}),
}));

let say: (word: EndingVm) => void;
const settle = () => vi.advanceTimersByTimeAsync(0);
const draft = { domain: "alpha", entryId: "e", nodeId: "n", name: "a.md", baseText: "before" };

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  resetLeafDraftsForTest();
  vi.mocked(windowEndFollow).mockImplementation(async (hears) => {
    say = hears;
    return 7;
  });
});
afterEach(() => {
  resetA2uiAppForTest();
  vi.useRealTimers();
});

it("says that it is done once all is written, and a slow note keeps no text from the disk", async () => {
  const stop = followEnd();
  let saved = () => {};
  const forget = writesWhenAsked(() => new Promise<void>((done) => (saved = done)));
  const { setDraft } = leafDraftsStore.getState();
  setDraft({ ...draft, draft: "mine" });
  setDraft({ ...draft, entryId: "live", draft: "theirs", others: true });
  say({ page: 7, token: 1, keep: true });
  await settle();
  // What others wrote live is in the file's own document.
  const { name, domain, entryId, nodeId, baseText } = draft;
  const mine = { domain, entryId, nodeId, name, baseText, text: "mine" };
  expect(windowEndKeep).toHaveBeenCalledWith(7, 1, [mine]);
  expect(windowEndSaid).not.toHaveBeenCalled();
  saved();
  await settle();
  expect(windowEndSaid).toHaveBeenCalledWith(7, 1);
  forget();
  stop();
});

it("hands nothing over where a person is asked, and is done where a write fails", async () => {
  const stop = followEnd();
  const forget = writesWhenAsked(() => Promise.reject(new Error("no")));
  leafDraftsStore.getState().setDraft({ ...draft, draft: "mine" });
  say({ page: 7, token: 2, keep: false });
  await settle();
  expect(windowEndKeep).not.toHaveBeenCalled();
  expect(windowEndSaid).toHaveBeenCalledWith(7, 2);
  forget();
  stop();
  say({ page: 7, token: 3, keep: true });
  await settle();
  expect(windowEndSaid).toHaveBeenCalledTimes(1);
});

it("asks to be told again where nothing answered", async () => {
  vi.mocked(windowEndFollow).mockRejectedValueOnce(new Error("no"));
  const stop = followEnd();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(windowEndFollow).toHaveBeenCalledTimes(2);
  stop();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(windowEndFollow).toHaveBeenCalledTimes(2);
});

it("does not acknowledge window_end when a writer reports an unconfirmed outcome (HIGH 2)", async () => {
  const stop = followEnd();
  const forgetFalse = writesWhenAsked(() => Promise.resolve(false));
  say({ page: 7, token: 4, keep: true });
  await settle();
  expect(windowEndSaid).not.toHaveBeenCalled();
  forgetFalse();

  const forgetErr = writesWhenAsked(() => Promise.reject(new DraftWriteUnconfirmedError()));
  say({ page: 7, token: 5, keep: true });
  await settle();
  expect(windowEndSaid).not.toHaveBeenCalled();
  forgetErr();
  stop();
});

it("does not acknowledge window_end when A2UI typed_keep is locked, preserving /draft in memory (HIGH 2)", async () => {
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
  const stop = followEnd();
  say({ page: 7, token: 10, keep: true });
  await settle();
  stop();

  expect(base.calls.some((c) => c.operation === "a2ui.typed_keep")).toBe(true);
  expect(a2uiApp().draft("test_form")).toEqual({ note: "working while locked" });
  expect(base.peekTyped("test_form")).toBeNull();
  expect(windowEndSaid).not.toHaveBeenCalled();
});

it("drains edits typed while window_end flush is in flight before calling windowEndSaid (HIGH 2)", async () => {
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
  const stop = followEnd();
  say({ page: 7, token: 11, keep: true });
  await settle();
  expect(windowEndSaid).not.toHaveBeenCalled();

  a2uiApp().rememberDraft("test_form", { note: "revision two" });
  releaseGate();
  await settle();
  stop();

  expect(windowEndSaid).toHaveBeenCalledWith(7, 11);
  expect(base.peekTyped("test_form")).toEqual({ "/draft/note": "revision two" });
});

it("does not acknowledge window_end when A2UI typed_keep hits an owner conflict (H3)", async () => {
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

  const stop = followEnd();
  say({ page: 7, token: 20, keep: true });
  await settle();
  stop();

  expect(base.peekTyped("account_form")).toBeNull();
  expect(windowEndSaid).not.toHaveBeenCalled();
});

it("does not acknowledge window_end when a queued retirement follows a conflicting typed_keep (H3)", async () => {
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

  const stop = followEnd();
  say({ page: 7, token: 21, keep: false });
  await settle();
  expect(windowEndSaid).not.toHaveBeenCalled();

  releaseKeep();
  await settle();
  stop();

  expect(refused).toBe(true);
  expect(windowEndSaid).not.toHaveBeenCalled();
});

it("withholds windowEndSaid when an in-flight owner-switch hydration discards unsaved A2UI typing", async () => {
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

  const stop = followEnd();
  say({ page: 7, token: 22, keep: false });
  await settle();
  expect(windowEndSaid).not.toHaveBeenCalled();
  release();
  await settle();
  stop();
  expect(windowEndSaid).not.toHaveBeenCalled();
});

it("withholds windowEndSaid when a stale successful write resolves after a newer edit was discarded on owner switch", async () => {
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

  const stop = followEnd();
  say({ page: 7, token: 23, keep: false });
  await settle();
  expect(windowEndSaid).not.toHaveBeenCalled();

  base.setOwner("beta");
  base.agent.patch("window_end_stale_ack", [{ path: "/state/item", value: 1 }]);
  await settle();
  releaseKeep();
  await settle();
  await firstFlush;
  stop();
  expect(windowEndSaid).not.toHaveBeenCalled();
});

it("withholds windowEndSaid when an initially clean sibling panel is edited and discarded during another panel's write (R708)", async () => {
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

  const stop = followEnd();
  say({ page: 7, token: 24, keep: false });
  await settle();
  expect(base.peekTyped("panel_one", "alpha")).toEqual({ "/draft/a": "first" });

  app.rememberDraft("panel_two", { a: "second" });
  base.setOwner("beta");
  base.agent.patch("panel_two", [{ path: "/state/n", value: 1 }]);
  await settle();
  releaseKeep();
  await settle();
  stop();

  expect(base.peekTyped("panel_two", "alpha")).toBeNull();
  expect(windowEndSaid).not.toHaveBeenCalled();
});

it("drains late A2UI edits typed while another registered writer is pending before calling windowEndSaid (R725)", async () => {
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
  const unregister = writesWhenAsked(() => otherGate);
  const stop = followEnd();
  try {
    say({ page: 7, token: 25, keep: false });
    await settle();
    a2uiApp().rememberDraft("late_panel", { a: "late" });
    releaseOther();
    await settle();
    expect(windowEndSaid).toHaveBeenCalledWith(7, 25);
    expect(base.peekTyped("late_panel")).toEqual({ "/draft/a": "late" });
  } finally {
    stop();
    unregister();
  }
});
