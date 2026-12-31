/**
 * One request at a time for a panel's typed text (Story 1.6): what waits, what is forgotten, and what the
 * random sessions (`typed-random.test.ts`) and the review rounds of Story 1.4 found, as named cases.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { type A2uiMirror, createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import type { A2uiCalls, A2uiTransport } from "@/lib/stores/a2ui-transport";
import { unsentOf } from "./unsent";

const ID = "typed_form";
const READ = "a2ui.typed_get";
const SAVE = "a2ui.typed_keep";
const SEND = "a2ui.action_emit";

const form = (secret = false): Record<string, unknown>[] => [
  { id: "root", component: "Column", children: ["first", "second", "send"] },
  {
    id: "first",
    component: "TextField",
    label: "First",
    ...(secret ? { secret: true } : {}),
    value: { "@path": "/draft/a" },
  },
  { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
  {
    id: "send",
    component: "Button",
    label: "Send",
    action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
  },
];
const NO_FIELDS = [{ id: "root", component: "Text", text: "Nothing to fill in" }];
const click = (a: string) => ({ sourceComponentId: "send", event: "send", context: { a } });
const tick = () => vi.advanceTimersByTimeAsync(0);

function gate() {
  let release!: () => void;
  const wait = new Promise<void>((go) => {
    release = go;
  });
  return { release, wait };
}

type Moment = (operation: keyof A2uiCalls, panel: string, nth: number) => Promise<void> | undefined;
const mirrors: A2uiMirror[] = [];

/** A mirror over the stand-in store; `before` holds a call back, `after` its answer. */
async function setup(
  at: { panels?: string[]; disk?: Record<string, unknown>; before?: Moment; after?: Moment } = {},
) {
  const store = createMemoryA2uiTransport();
  store.setOwner("ana");
  for (const panel of at.panels ?? [ID]) {
    store.agent.upsert(panel, { components: form() });
    if (at.disk !== undefined) store.seedTyped(panel, at.disk);
  }
  const counts = new Map<string, number>();
  /** What was asked, in order, of one panel. */
  const asked: string[] = [];
  let [open, most] = [0, 0];
  const transport: A2uiTransport = {
    subscribe: store.transport.subscribe,
    async call(operation, input) {
      const panel = (input as { surface_id: string }).surface_id;
      const nth = (counts.get(operation + panel) ?? 0) + 1;
      counts.set(operation + panel, nth);
      asked.push(operation);
      const isTyped = operation === READ || operation === SAVE;
      open += isTyped ? 1 : 0;
      most = Math.max(most, open);
      try {
        await at.before?.(operation, panel, nth);
        return await store.transport.call(operation, input);
      } finally {
        await at.after?.(operation, panel, nth);
        open -= isTyped ? 1 : 0;
      }
    },
  };
  const onTypedLost = vi.fn();
  const report = vi.fn();
  const mirror = createA2uiMirror(transport, { report, onPaint: () => undefined, onTypedLost });
  mirrors.push(mirror);
  mirror.start();
  await tick();
  return { store, mirror, asked, onTypedLost, report, most: () => most };
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  for (const mirror of mirrors.splice(0)) mirror.dispose();
  vi.useRealTimers();
});

it("asks one thing at a time, and carries out only the newest of what came meanwhile", async () => {
  const slow = gate();
  const { store, mirror, asked, most } = await setup({
    before: (operation, _panel, nth) => (operation === SAVE && nth === 1 ? slow.wait : undefined),
  });
  mirror.rememberDraft(ID, { a: "one" });
  const saved = mirror.flushTyped(ID);
  await tick();
  // A click, two redraws and three edits, while the save does not come back.
  expect(mirror.emitAction(ID, click("one"))).toBe(true);
  store.agent.upsert(ID, { components: form() });
  store.agent.upsert(ID, { components: form() });
  for (const b of ["x", "xy", "xyz"]) mirror.rememberDraft(ID, { a: "one", b });
  await vi.advanceTimersByTimeAsync(9_000);
  expect(asked).toEqual([READ, SAVE]);

  slow.release();
  await tick();
  expect(await saved).toBe(true);
  // One read answers both redraws and the click. One save has the newest text, and the last one lets go
  // of what was sent.
  expect(asked).toEqual([READ, SAVE, READ, SEND, SAVE, SAVE]);
  expect(most()).toBe(1);
  expect(store.peekTyped(ID)).toEqual({ "/draft/b": "xyz" });
});

it("a field that becomes secret while its save is under way is not sent once more", async () => {
  const slow = gate();
  const { store, mirror } = await setup({
    before(operation, _panel, nth) {
      if (operation === SAVE && nth === 1) return slow.wait;
      // The read that follows the new definition is lost, so nothing cleans up after the save.
      if (operation === READ && nth === 2) return Promise.reject(new Error("lost"));
    },
  });
  mirror.rememberDraft(ID, { a: "was public", b: "stays" });
  const saved = mirror.flushTyped(ID);
  store.agent.upsert(ID, { components: form(true) });
  expect(mirror.draft(ID)).toEqual({ b: "stays" });
  slow.release();
  await saved;
  await tick();
  expect(mirror.draft(ID)).toEqual({ b: "stays" });
  mirror.rememberDraft(ID, { a: "now secret", b: "goes on" });
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(store.peekTyped(ID)).toEqual({ "/draft/b": "goes on" });
  const saves = store.calls.filter(({ operation }) => operation === SAVE);
  expect(saves.map(({ input }) => (input as { typed: unknown }).typed)).toEqual([
    { "/draft/a": "was public", "/draft/b": "stays" },
    { "/draft/b": "goes on" },
  ]);
  expect(mirror.draft(ID)).toEqual({ a: "now secret", b: "goes on" });
});

it("words typed while nobody was known leave the screen when another person may have come", async () => {
  const { store, mirror, onTypedLost } = await setup();
  store.setLocked(true);
  store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
  await tick();
  mirror.rememberDraft(ID, { a: "behind the lock" });
  expect(mirror.draft(ID)).toEqual({ a: "behind the lock" });
  expect(onTypedLost).not.toHaveBeenCalled();
  store.setOwner("ben");
  mirror.invalidateAccount();
  expect(mirror.draft(ID)).toBeUndefined();
  expect(onTypedLost).toHaveBeenCalled();
});

it("a turn nobody has seen puts every other panel in doubt, also where the answer itself was in doubt", async () => {
  const third = gate();
  const { store, mirror } = await setup({
    panels: ["panel_one", "panel_two"],
    before: (operation, panel, nth) =>
      operation === READ && panel === "panel_one" && nth === 2 ? third.wait : undefined,
  });
  for (const who of ["ben", "ana"]) {
    for (const panel of ["panel_one", "panel_two"])
      store.seedTyped(panel, { "/draft/a": who }, who);
  }
  store.setOwner("ben");
  mirror.invalidateAccount();
  await tick();
  expect(mirror.draft("panel_two")).toEqual({ a: "ben" });
  // Ana is back before panel_one was asked, and nobody says so but its answer.
  store.setOwner("ana");
  third.release();
  await tick();
  expect(mirror.draft("panel_one")).toEqual({ a: "ana" });
  expect(mirror.draft("panel_two")).toEqual({ a: "ana" });
});

it("a turn that follows a refused one puts every other panel in doubt too", async () => {
  const slow = gate();
  const { store, mirror } = await setup({
    panels: ["panel_one", "panel_two"],
    before: (operation, panel, nth) =>
      operation === READ && panel === "panel_one" && nth === 2 ? slow.wait : undefined,
  });
  for (const who of ["ben", "ana"]) {
    for (const panel of ["panel_one", "panel_two"])
      store.seedTyped(panel, { "/draft/a": who }, who);
  }
  mirror.rememberDraft("panel_one", { b: "of the first ana" });
  store.setOwner("ben");
  expect(await mirror.flushTyped("panel_one")).toBe(false);
  await tick();
  expect(mirror.draft("panel_two")).toEqual({ a: "ben" });
  store.setOwner("ana");
  slow.release();
  await tick();
  expect(mirror.draft("panel_one")).toEqual({ a: "ana" });
  expect(mirror.draft("panel_two")).toEqual({ a: "ana" });
});

it("the late answer to a forgotten question still says that keeper is locked, or that another is there", async () => {
  for (const locked of [true, false]) {
    const first = gate();
    const { store, mirror } = await setup({
      disk: { "/draft/a": "of ana" },
      before: (operation, _panel, nth) =>
        operation === READ && nth === 2 ? first.wait : undefined,
    });
    // The first question is forgotten for a second one, which is answered at once.
    mirror.invalidateAccount();
    mirror.invalidateAccount();
    await tick();
    expect(mirror.draft(ID)).toEqual({ a: "of ana" });
    store.setOwner("ben");
    store.seedTyped(ID, { "/draft/a": "of ben" }, "ben");
    store.setLocked(locked);
    first.release();
    await tick();
    expect(mirror.draft(ID)).toEqual(locked ? undefined : { a: "of ben" });
  }
});

it("a panel without fields that is asked for its person comes to rest", async () => {
  const { store, mirror, asked } = await setup({ disk: { "/draft/b": "kept" } });
  // An edit that changes nothing on the disk, and then no field to show it in.
  mirror.rememberDraft(ID, { a: "", b: "kept" });
  store.agent.upsert(ID, { components: NO_FIELDS });
  store.setLocked(true);
  store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
  await tick();
  store.setLocked(false);
  mirror.invalidateAccount();
  expect(await mirror.flushTyped(ID)).toBe(true);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(asked.length).toBeLessThan(8);
  store.agent.upsert(ID, { components: form() });
  await tick();
  expect(mirror.draft(ID)).toEqual({ b: "kept" });
});

it("text comes back after a read that failed, with the next flush", async () => {
  let failing = false;
  const { store, mirror, report } = await setup({
    before: (operation) =>
      failing && operation === READ ? Promise.reject(new Error("the store hiccups")) : undefined,
  });
  mirror.rememberDraft(ID, { a: "typed" });
  failing = true;
  mirror.invalidateAccount();
  await tick();
  expect(mirror.draft(ID)).toBeUndefined();
  expect(report).toHaveBeenCalledWith("a2ui.typed_get_failed", expect.any(Error));
  expect(await mirror.flushTyped(ID)).toBe(false);
  failing = false;
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(mirror.draft(ID)).toEqual({ a: "typed" });
  expect(store.peekTyped(ID)).toEqual({ "/draft/a": "typed" });
});

it("a click that waits for a save goes once the same person is confirmed, and never for another", async () => {
  for (const back of ["ana", "ben"]) {
    const slow = gate();
    const { store, mirror } = await setup({
      before: (operation, _panel, nth) => (operation === SAVE && nth === 1 ? slow.wait : undefined),
    });
    unsentOf(mirror);
    mirror.rememberDraft(ID, { a: "sent" });
    void mirror.flushTyped(ID);
    expect(mirror.emitAction(ID, click("sent"))).toBe(true);
    store.setLocked(true);
    store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
    await tick();
    expect(store.actions).toHaveLength(0);
    store.setOwner(back);
    store.setLocked(false);
    store.agent.patch(ID, [{ path: "/state/n", value: 2 }]);
    await tick();
    expect(store.actions.map(({ context }) => context)).toEqual(
      back === "ana" ? [{ a: "sent" }] : [],
    );
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull();
    // Another person did not press on what stands there now: stays silent.
    expect(mirror.store.getState().errors).toEqual([]);
    expect(unsentOf(mirror).getState()[ID]).toBeUndefined();
    // The save that was forgotten lands only now.
    slow.release();
    await tick();
    expect(await mirror.flushTyped(ID)).toBe(true);
    expect(store.peekTyped(ID, back)).toBeNull();
  }
});

it("a click waits ten seconds for what is before it, and then the button is free and the text stays", async () => {
  const slow = gate();
  const { store, mirror } = await setup({
    before: (operation, _panel, nth) => (operation === SAVE && nth === 1 ? slow.wait : undefined),
  });
  const pending = () => mirror.store.getState().surfaces[ID]?.pendingActionId;
  mirror.rememberDraft(ID, { a: "sent" });
  void mirror.flushTyped(ID);
  expect(mirror.emitAction(ID, click("sent"))).toBe(true);
  await vi.advanceTimersByTimeAsync(9_999);
  expect(pending()).toEqual(expect.any(String));
  await vi.advanceTimersByTimeAsync(1);
  expect(pending()).toBeNull();
  expect(mirror.store.getState().errors.map(({ code }) => code)).toEqual(["ACTION_FAILED"]);
  // The save comes back after all: the old press is not sent, the text stays, and another press goes.
  slow.release();
  await tick();
  expect(store.actions).toHaveLength(0);
  expect(mirror.draft(ID)).toEqual({ a: "sent" });
  expect(mirror.emitAction(ID, click("sent"))).toBe(true);
  await vi.advanceTimersByTimeAsync(20_000);
  expect(store.actions).toHaveLength(1);
  expect(mirror.store.getState().errors).toHaveLength(1);
});

it("a click is not sent where the button says something else by the time it could go, and says so", async () => {
  for (const label of ["Send", "Delete everything"]) {
    const slow = gate();
    const { store, mirror } = await setup({
      before: (operation, _panel, nth) => (operation === SAVE && nth === 1 ? slow.wait : undefined),
    });
    unsentOf(mirror);
    mirror.rememberDraft(ID, { a: "sent" });
    void mirror.flushTyped(ID);
    expect(mirror.emitAction(ID, click("sent"))).toBe(true);
    const components = form().map((part) => (part.id === "send" ? { ...part, label } : part));
    store.agent.upsert(ID, { components });
    slow.release();
    await tick();
    expect(store.actions).toHaveLength(label === "Send" ? 1 : 0);
    expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull();
    expect(mirror.store.getState().errors.map(({ code }) => code)).toEqual(
      label === "Send" ? [] : ["ACTION_FAILED"],
    );
    expect(unsentOf(mirror).getState()[ID]).toEqual(
      label === "Send" ? undefined : expect.any(Number),
    );
  }
});

it("a typed click on a panel Rust no longer holds is said where the panel still stands", async () => {
  const { store, mirror } = await setup();
  unsentOf(mirror);
  mirror.rememberDraft(ID, { a: "sent" });
  store.dropNextBatch();
  store.agent.remove(ID);
  expect(mirror.store.getState().surfaces[ID]).toBeDefined();
  expect(mirror.emitAction(ID, click("sent"))).toBe(true);
  await tick();
  expect(store.actions).toHaveLength(0);
  expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull();
  expect(mirror.store.getState().errors.map(({ code }) => code)).toEqual(["ACTION_FAILED"]);
  expect(unsentOf(mirror).getState()[ID]).toBeGreaterThan(0);
});

it("a typed click let go under a lock stays silent", async () => {
  const { store, mirror } = await setup();
  unsentOf(mirror);
  mirror.rememberDraft(ID, { a: "sent" });
  store.setLocked(true);
  expect(mirror.emitAction(ID, click("sent"))).toBe(true);
  await tick();
  expect(store.actions).toHaveLength(0);
  expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull();
  expect(mirror.store.getState().errors).toEqual([]);
  expect(unsentOf(mirror).getState()[ID]).toBeUndefined();
});

it("a click that is refused for its turn takes the former person's words off the screen", async () => {
  let sent = () => {};
  const { store, mirror } = await setup({
    disk: { "/draft/a": "of ana" },
    before(operation) {
      if (operation === SEND) sent();
      return undefined;
    },
  });
  // The text was read once more for the click, and then another person came: only the refusal says so.
  sent = () => {
    store.setOwner("ben");
    store.seedTyped(ID, { "/draft/a": "of ben" }, "ben");
  };
  mirror.emitAction(ID, click("of ana"));
  await tick();
  expect(store.actions).toHaveLength(0);
  expect(mirror.draft(ID)).toEqual({ a: "of ben" });
});

it("a batch from before a change of person, that arrives after it, does not bring the former words back", async () => {
  const slow = gate();
  const { store, mirror } = await setup({
    before: (operation, _panel, nth) => (operation === READ && nth === 2 ? slow.wait : undefined),
  });
  const batches: A2uiBatchVm[] = [];
  store.transport.subscribe((batch) => batches.push(batch));
  store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
  const last = batches[batches.length - 1];
  store.dropNextBatch();
  store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
  mirror.rememberDraft(ID, { a: "of ana, not saved" });
  store.setOwner("ben");
  mirror.invalidateAccount();
  expect(mirror.draft(ID)).toBeUndefined();
  // The one that was on its way names the turn of ana.
  mirror.receive({ ...last, revision: last.revision + 1 });
  expect(mirror.store.getState().surfaces[ID]?.revision).toBe(last.revision + 1);
  expect(mirror.draft(ID)).toBeUndefined();
  slow.release();
  await tick();
  expect(mirror.draft(ID)).toBeUndefined();
});

it("what comes of a click of a turn that is over counts as no text and no loss of the next person", async () => {
  const slow = gate();
  const { store, mirror, onTypedLost } = await setup({
    disk: { "/draft/a": "yes" },
    before: (operation, _panel, nth) => (operation === READ && nth === 3 ? slow.wait : undefined),
  });
  store.setHoldActions(true);
  expect(mirror.emitAction(ID, click("yes"))).toBe(true);
  await tick();
  expect(store.heldActions()).toBe(1);
  mirror.rememberDraft(ID, { a: "yes", b: "of ana, not saved" });
  store.setOwner("ben");
  expect(await mirror.flushTyped(ID)).toBe(false);
  expect(onTypedLost).toHaveBeenCalledTimes(1);
  // Whose the panel is now is not answered yet, and only then the click comes back.
  store.releaseActions();
  await tick();
  slow.release();
  await tick();
  expect(onTypedLost).toHaveBeenCalledTimes(1);
  expect(mirror.hasPendingTyped(ID)).toBe(false);
});

it("a page that drew the former person's words cannot hand them to the next one", async () => {
  const { store, mirror } = await setup({ disk: { "/draft/a": "of ana" } });
  const drawn = mirror.draftGeneration(ID);
  store.setOwner("ben");
  mirror.invalidateAccount();
  await tick();
  mirror.rememberDraft(ID, { a: "of ana", b: "and on" }, drawn);
  expect(mirror.draft(ID)).toBeUndefined();
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(store.peekTyped(ID, "ben")).toBeNull();
});

it("text over a forgotten save is written again by itself, also where a read failed meanwhile", async () => {
  const slow = gate();
  let failing = false;
  const { store, mirror } = await setup({
    before(operation, _panel, nth) {
      if (operation === SAVE && nth === 1) return slow.wait;
      return operation === READ && failing
        ? Promise.reject(new Error("the store hiccups"))
        : undefined;
    },
  });
  mirror.rememberDraft(ID, { a: "first" });
  void mirror.flushTyped(ID);
  mirror.invalidateAccount();
  await tick();
  mirror.rememberDraft(ID, { a: "second" });
  await vi.advanceTimersByTimeAsync(5_000);
  // The save of "second" waits for the forgotten one, and a read that fails gives it up.
  failing = true;
  store.agent.upsert(ID, { components: form() });
  await vi.advanceTimersByTimeAsync(5_000);
  expect(store.peekTyped(ID)).toBeNull();
  slow.release();
  await tick();
  expect(store.peekTyped(ID)).toEqual({ "/draft/a": "first" });
  await vi.advanceTimersByTimeAsync(5_000);
  expect(store.peekTyped(ID)).toEqual({ "/draft/a": "second" });
});

it("a panel whose stored text is damaged can be dismissed once what was typed is emptied again", async () => {
  const { mirror } = await setup({
    before: (operation) =>
      operation === READ
        ? Promise.reject({
            code: "FAILED_PRECONDITION",
            reason: "a2ui_saved_damaged",
            message: "",
            retryable: false,
          })
        : undefined,
  });
  mirror.rememberDraft(ID, { a: "x" });
  expect(await mirror.flushTyped(ID)).toBe(false);
  expect(mirror.hasPendingTyped(ID)).toBe(true);
  mirror.rememberDraft(ID, { a: "" });
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(mirror.hasPendingTyped(ID)).toBe(false);
});

it("a click without typed text that a lock refuses is let go, and is no failure", async () => {
  const { store, mirror } = await setup();
  store.agent.upsert(ID, {
    components: [
      { id: "root", component: "Button", label: "Defer", action: { event: { name: "defer" } } },
    ],
  });
  await tick();
  const { call } = store.transport;
  store.transport.call = ((operation, input) =>
    operation === SEND
      ? Promise.reject({ code: "UNAVAILABLE", reason: "locked", message: "", retryable: true })
      : call(operation, input)) as typeof call;
  expect(mirror.emitAction(ID, { sourceComponentId: "root", event: "defer", context: {} })).toBe(
    true,
  );
  await tick();
  expect(mirror.store.getState().surfaces[ID]?.pendingActionId).toBeNull();
  expect(mirror.store.getState().errors).toEqual([]);
});

it("a dismissal and a quit are not told that all is kept while a loss is not over", async () => {
  const slow = gate();
  const { store, mirror, onTypedLost } = await setup({
    before: (operation, _panel, nth) => (operation === READ && nth === 2 ? slow.wait : undefined),
  });
  mirror.rememberDraft(ID, { a: "of ana" });
  store.setOwner("ben");
  store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
  expect(onTypedLost).toHaveBeenCalledTimes(1);
  expect(mirror.hasPendingTyped(ID)).toBe(true);
  const told = vi.fn();
  void mirror.flushTyped().then(told);
  await tick();
  expect(told).not.toHaveBeenCalled();
  slow.release();
  await tick();
  expect(told).toHaveBeenCalledWith(false);
  expect(mirror.hasPendingTyped(ID)).toBe(false);
  expect(await mirror.flushTyped()).toBe(true);
});

// From the review rounds of Story 1.4: what no other test of the repository said.

it("R710 R730 the late answer to a click takes no equal words of another person, nor of the same one later", async () => {
  for (const spans of [["ben"], ["ben", "ana"]]) {
    const { store, mirror } = await setup({ disk: { "/draft/a": "yes" } });
    store.setHoldActions(true);
    expect(mirror.emitAction(ID, click("yes"))).toBe(true);
    await tick();
    for (const who of spans) {
      store.setOwner(who);
      store.seedTyped(ID, { "/draft/a": "yes" }, who);
      store.agent.patch(ID, [{ path: "/state/n", value: who }]);
      await tick();
    }
    store.releaseActions();
    await tick();
    expect(await mirror.flushTyped()).toBe(true);
    expect(store.peekTyped(ID)).toEqual({ "/draft/a": "yes" });
  }
});

it("R1007 four panels through ana, ben, cleo and a lock show nobody's former words, within few reads", async () => {
  const panels = ["panel_1", "panel_2", "panel_3", "panel_4"];
  const gates = new Map<string, ReturnType<typeof gate>>();
  const { store, mirror, asked } = await setup({
    panels,
    disk: { "/draft/a": "ana" },
    before: (operation, panel) => (operation === READ ? gates.get(panel)?.wait : undefined),
  });
  const comes = (who: string) => {
    store.setOwner(who);
    for (const panel of panels) store.seedTyped(panel, { "/draft/a": who }, who);
  };
  const release = async (panel: string) => {
    const held = gates.get(panel);
    gates.delete(panel);
    held?.release();
    await tick();
  };
  for (const panel of panels.slice(1)) gates.set(panel, gate());
  comes("ben");
  store.agent.patch("panel_1", [{ path: "/state/n", value: 1 }]);
  await tick();
  expect(panels.map((panel) => mirror.draft(panel))).toEqual([{ a: "ben" }, ...Array(3)]);
  // Only the answer of the second panel says that Cleo is there now.
  comes("cleo");
  await release("panel_2");
  expect(panels.map((panel) => mirror.draft(panel))).toEqual([
    { a: "cleo" },
    { a: "cleo" },
    ...Array(2),
  ]);
  store.setLocked(true);
  await release("panel_3");
  await release("panel_4");
  expect(panels.map((panel) => mirror.draft(panel))).toEqual(Array(4));
  expect(asked.filter((operation) => operation === READ).length).toBeLessThan(24);
});

it("R1010 a lost batch of a panel without fields, under a lock, hides the others though its state never comes", async () => {
  const { store, mirror } = await setup({
    disk: { "/draft/a": "of ana" },
    before: (operation) =>
      operation === "a2ui.state_get" ? Promise.reject(new Error("offline")) : undefined,
  });
  store.agent.upsert("without_fields", { components: NO_FIELDS });
  await tick();
  store.dropNextBatch();
  store.agent.patch("without_fields", [{ path: "/state/n", value: 1 }]);
  store.setOwner("ben");
  store.setLocked(true);
  store.agent.patch("without_fields", [{ path: "/state/n", value: 2 }]);
  await tick();
  expect(mirror.draft(ID)).toBeUndefined();
});

it("R911 the late state of a panel that is gone is not the state of the one drawn after it", async () => {
  const slow = gate();
  const { store, mirror } = await setup({
    after: (operation) => (operation === "a2ui.state_get" ? slow.wait : undefined),
  });
  store.dropNextBatch();
  store.agent.patch(ID, [{ path: "/state/n", value: 1 }]);
  store.agent.patch(ID, [{ path: "/state/n", value: 2 }]);
  await tick();
  mirror.start()();
  store.agent.remove(ID);
  mirror.start();
  await tick();
  expect(mirror.store.getState().surfaces[ID]).toBeUndefined();
  store.agent.upsert(ID, { components: form(), state: { newer: true } });
  slow.release();
  await tick();
  expect(mirror.store.getState().surfaces[ID]?.state).toEqual({ newer: true });
});

it("R816 what an opening that broke off had said does not hold a panel the next one leaves out", async () => {
  const store = createMemoryA2uiTransport();
  store.agent.upsert(ID, { components: form() });
  store.seedTyped(ID, { "/draft/a": "typed" });
  let again!: (openingId: number, isWhole: boolean) => void;
  const mirror = createA2uiMirror({
    call: store.transport.call,
    subscribe(onBatch, onOpened, onFailed, onComplete) {
      again = (openingId, isWhole) => {
        // The first one names the panel and breaks off; the second one is whole and names none.
        if (isWhole) onComplete?.(openingId);
        else store.transport.subscribe((batch) => onBatch(batch, { opening: true, openingId }))();
      };
      return store.transport.subscribe(onBatch, onOpened, onFailed, onComplete);
    },
  });
  mirrors.push(mirror);
  mirror.start();
  await tick();
  expect(mirror.draft(ID)).toEqual({ a: "typed" });
  again(2, false);
  await tick();
  again(3, true);
  await tick();
  expect(mirror.store.getState().surfaces[ID]).toBeUndefined();
  expect(mirror.draft(ID)).toBeUndefined();
});
