/** Typed text under locks and owner changes whose answers overtake each other, and streams that open again. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { watchA2uiOpenings } from "./a2ui-app";
import { createMemoryA2uiTransport } from "./a2ui-memory-transport";
import { type A2uiMirror, createA2uiMirror } from "./a2ui-mirror";
import type { A2uiCalls, A2uiTransport } from "./a2ui-transport";

const id = "review_form";
const fields = (secret = false): Record<string, unknown>[] => [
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
const form = fields();
const click = (a: string) => ({ sourceComponentId: "send", event: "send", context: { a } });
const tick = () => vi.advanceTimersByTimeAsync(0);
const active: A2uiMirror[] = [];
beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  for (const m of active.splice(0)) m.dispose();
  vi.useRealTimers();
});
function gate() {
  let release!: () => void;
  const wait = new Promise<void>((r) => {
    release = r;
  });
  return { release, wait };
}
type Op = keyof A2uiCalls;
type Timing = (op: Op, sid: string, nth: number) => Promise<void> | void;
const read = "a2ui.typed_get";
const emitOp = "a2ui.action_emit";

async function setup(
  cfg: { panels?: string[]; disk?: string; before?: Timing; after?: Timing } = {},
) {
  const f = createMemoryA2uiTransport();
  f.setOwner("A");
  for (const p of cfg.panels ?? [id]) {
    f.agent.upsert(p, { components: form });
    if (cfg.disk !== undefined) f.seedTyped(p, { "/draft/a": cfg.disk });
  }
  const counts = new Map<string, number>();
  const transport: A2uiTransport = {
    subscribe: f.transport.subscribe,
    async call(op, input) {
      const sid = (input as { surface_id: string }).surface_id;
      const key = `${op}:${sid}`;
      const n = (counts.get(key) ?? 0) + 1;
      counts.set(key, n);
      await cfg.before?.(op, sid, n);
      try {
        return await f.transport.call(op, input);
      } finally {
        await cfg.after?.(op, sid, n);
      }
    },
  };
  const m = createA2uiMirror(transport, { report: vi.fn() });
  active.push(m);
  m.start();
  await tick();
  const reads = (sid = id) => counts.get(`${read}:${sid}`) ?? 0;
  return { f, m, reads, counts };
}

// A lock rejection arriving while ANOTHER read (executed before the lock) is in flight
it("R1101 action lock rejection while a pre-lock redraw read reply is held must hide A", async () => {
  const gEmit = gate();
  const gRead = gate();
  const { f, m } = await setup({
    disk: "A-secret",
    before: (op) => (op === emitOp ? gEmit.wait : undefined),
    // read 1 = opening, 2 = preflight, 3 = redraw read: executes pre-lock, reply held
    after: (op, _s, n) => (op === read && n === 3 ? gRead.wait : undefined),
  });
  expect(m.draft(id)).toEqual({ a: "A-secret" });
  expect(m.emitAction(id, click("A-secret"))).toBe(true);
  await tick();
  f.agent.patch(id, [{ path: "/state/x", value: 1 }]);
  f.agent.upsert(id, { components: form });
  await tick();
  f.setOwner("B");
  f.setLocked(true);
  gEmit.release();
  await tick();
  gRead.release();
  await tick();
  expect(m.draft(id)).toBeUndefined();
});

it("R1102 preflight lock rejection while a pre-lock redraw read reply is held must hide A", async () => {
  const gPre = gate();
  const gRead = gate();
  const { f, m } = await setup({
    disk: "A-secret",
    before: (op, _s, n) => (op === read && n === 2 ? gPre.wait : undefined),
    after: (op, _s, n) => (op === read && n === 3 ? gRead.wait : undefined),
  });
  m.emitAction(id, click("A-secret"));
  await tick();
  f.agent.patch(id, [{ path: "/state/x", value: 1 }]);
  f.agent.upsert(id, { components: form });
  await tick();
  f.setOwner("B");
  f.setLocked(true);
  gPre.release();
  await tick();
  gRead.release();
  await tick();
  expect(m.draft(id)).toBeUndefined();
});

it("R1103 preflight lock rejection while an invalidateAccount read (pre-lock) is held must not repaint A", async () => {
  const gPre = gate();
  const gRead = gate();
  const { f, m } = await setup({
    disk: "A-secret",
    before: (op, _s, n) => (op === read && n === 2 ? gPre.wait : undefined),
    after: (op, _s, n) => (op === read && n === 3 ? gRead.wait : undefined),
  });
  m.emitAction(id, click("A-secret"));
  await tick();
  m.invalidateAccount();
  await tick();
  expect(m.draft(id)).toBeUndefined();
  f.setOwner("B");
  f.setLocked(true);
  gPre.release();
  await tick();
  gRead.release();
  await tick();
  expect(m.draft(id)).toBeUndefined();
});

// Bounded, and it converges.
it("R1104 a same-turn patch inside every suppressed read stays one read per patch and converges", async () => {
  let patches = 0;
  let f2: ReturnType<typeof createMemoryA2uiTransport> | null = null;
  const { f, m, reads } = await setup({
    disk: "A-secret",
    async before(op, _s, n) {
      if (op === read && n >= 2 && f2 !== null && patches < 20) {
        // Unlocked just long enough to deliver a same-turn patch, then the read hits the lock.
        patches += 1;
        f2.setLocked(false);
        f2.agent.patch(id, [{ path: "/state/x", value: patches }]);
        f2.setLocked(true);
        await Promise.resolve();
      }
    },
  });
  f2 = f;
  f.agent.upsert(id, { components: form });
  await tick();
  expect(patches).toBe(20);
  expect(reads()).toBeLessThanOrEqual(25);
  expect(m.draft(id)).toBeUndefined();
  const settled = reads();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(reads()).toBe(settled);
});

it("R1105 a suppressed rejection then unlock keeps A's draft, a fresh unsaved edit and one more read only", async () => {
  const g = gate();
  const { f, m, reads } = await setup({
    disk: "A-saved",
    before: (op, _s, n) => (op === read && n === 2 ? g.wait : undefined),
  });
  m.emitAction(id, click("A-saved"));
  await tick();
  m.rememberDraft(id, { a: "A-saved", b: "typing" });
  f.agent.patch(id, [{ path: "/state/x", value: 1 }]);
  f.setLocked(true);
  g.release();
  // The lock lifts before the revalidation executes.
  f.setLocked(true);
  await Promise.resolve();
  f.setLocked(false);
  await tick();
  expect(m.draft(id)).toEqual({ a: "A-saved", b: "typing" });
  expect(await m.flushTyped(id)).toBe(true);
  expect(f.peekTyped(id)).toEqual({ "/draft/a": "A-saved", "/draft/b": "typing" });
  expect(reads()).toBeLessThanOrEqual(4);
});

// A late answer never touches another owner's session.
it("R1106 late owner_changed / preflight B replies after A->B->A never discard the returned owner's fresh text", async () => {
  for (const which of ["emit", "preflight"] as const) {
    const g = gate();
    const gB = gate();
    const { f, m } = await setup({
      disk: "A-saved",
      after: (op, _s, n) =>
        (which === "emit" && op === emitOp) || (which === "preflight" && op === read && n === 2)
          ? g.wait
          : undefined,
      before: (op, _s, n) =>
        which === "preflight" && op === read && n === 2 ? gB.wait : undefined,
    });
    // Runs the held call under B, holds its reply, then A returns.
    if (which === "emit") {
      const orig = f.transport.call;
      f.transport.call = ((op: Op, input: never) => {
        if (op === emitOp) f.setOwner("B");
        return orig.call(f.transport, op, input);
      }) as typeof f.transport.call;
    }
    m.emitAction(id, click("A-saved"));
    await tick();
    if (which === "preflight") {
      f.setOwner("B");
      gB.release();
      await tick();
    }
    f.setOwner("A");
    m.invalidateAccount();
    await tick();
    expect(m.draft(id)).toEqual({ a: "A-saved" });
    m.rememberDraft(id, { a: "A-fresh" });
    g.release();
    await tick();
    expect(m.draft(id)).toEqual({ a: "A-fresh" });
    expect(await m.flushTyped(id)).toBe(true);
    expect(f.peekTyped(id, "A")).toEqual({ "/draft/a": "A-fresh" });
  }
});

// All locked, many panels, bounded.
it("R1107 eight panels all locked: a lock sweep stays linear and goes quiet", async () => {
  const panels = Array.from({ length: 8 }, (_, i) => `panel_${i}`);
  const { f, m, counts } = await setup({ panels, disk: "x" });
  const total = () =>
    [...counts.entries()].filter(([k]) => k.startsWith(read)).reduce((s, [, n]) => s + n, 0);
  const start = total();
  f.setLocked(true);
  f.agent.patch("panel_0", [{ path: "/state/x", value: 1 }]);
  await tick();
  const used = total() - start;
  expect(used).toBeLessThanOrEqual(8 * 3);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(total() - start).toBe(used);
  for (const p of panels) expect(m.draft(p)).toBeUndefined();
});

it("R1108 staggered lock rejections with a mid-sweep unlock re-read each peer a bounded number of times", async () => {
  const panels = Array.from({ length: 6 }, (_, i) => `panel_${i}`);
  const g0 = gate();
  const { f, m, counts } = await setup({
    panels,
    disk: "x",
    before: (op, s, n) => (op === read && s === "panel_1" && n === 2 ? g0.wait : undefined),
  });
  const total = () =>
    [...counts.entries()].filter(([k]) => k.startsWith(read)).reduce((s, [, n]) => s + n, 0);
  const start = total();
  f.setLocked(true);
  f.agent.patch("panel_0", [{ path: "/state/x", value: 1 }]);
  await tick();
  f.setLocked(false);
  g0.release();
  await tick();
  f.setLocked(true);
  m.invalidateAccount();
  await tick();
  f.setLocked(false);
  m.invalidateAccount();
  await tick();
  const used = total() - start;
  expect(used).toBeLessThanOrEqual(6 * 8);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(total() - start).toBe(used);
  for (const p of panels) expect(m.draft(p)).toEqual({ a: "x" });
});

// An opening at the revision held already.
it("R1109 equal-revision same-turn reopening keeps an unsaved edit and the pending field", async () => {
  const { f, m } = await setup({ disk: "A-saved" });
  m.rememberDraft(id, { a: "A-fresh", b: "more" });
  m.start()();
  m.start();
  await tick();
  expect(m.draft(id)).toEqual({ a: "A-fresh", b: "more" });
  expect(await m.flushTyped(id)).toBe(true);
  expect(f.peekTyped(id)).toEqual({ "/draft/a": "A-fresh", "/draft/b": "more" });
});

it("R1110 equal-revision reopening for owner B of the SAME document shows B's text, never A's, and reports A's loss", async () => {
  const { f, m } = await setup({ disk: "A-saved" });
  f.seedTyped(id, { "/draft/a": "B-saved" }, "B");
  m.rememberDraft(id, { a: "A-unsaved" });
  const flush = m.flushTyped(id);
  m.start()();
  f.setOwner("B");
  m.start();
  await tick();
  expect(m.draft(id)).toEqual({ a: "B-saved" });
  expect(f.peekTyped(id, "B")).toEqual({ "/draft/a": "B-saved" });
  await flush;
});

it("R1111 a turnless equal-revision reopening of a recreated panel does not keep the old public field", async () => {
  const { f, m } = await setup({ disk: "A-old" });
  m.start()();
  f.agent.remove(id);
  f.setLocked(true);
  f.agent.upsert(id, { components: fields(true) });
  m.start();
  await tick();
  f.setLocked(false);
  m.invalidateAccount();
  await tick();
  m.rememberDraft(id, { a: "top-secret" });
  await m.flushTyped(id);
  expect(f.peekTyped(id)).toBeNull();
});

it("R1112 fell_behind reopening after an owner switch does not reopen a panel the person closed", async () => {
  const f = createMemoryA2uiTransport();
  f.setOwner("A");
  f.agent.upsert(id, { components: form });
  f.seedTyped(id, { "/draft/a": "A-saved" });
  let again: (() => void) | null = null;
  const transport: A2uiTransport = {
    call: f.transport.call,
    subscribe(onBatch, onOpened, onFailed, onComplete) {
      // The core transport watches again after `fell_behind`: a second opening, same subscriber.
      again = () => {
        f.transport.subscribe((b) => onBatch(b, { opening: true, openingId: 2 }))();
        onComplete?.(2);
      };
      return f.transport.subscribe(onBatch, onOpened, onFailed, onComplete);
    },
  };
  const m = createA2uiMirror(transport, { report: vi.fn() });
  active.push(m);
  m.start();
  await tick();
  const present = vi.fn();
  watchA2uiOpenings(m, present);
  (again as (() => void) | null)?.();
  await tick();
  expect(present).not.toHaveBeenCalled();
  f.setOwner("B");
  f.seedTyped(id, { "/draft/a": "B-saved" });
  (again as (() => void) | null)?.();
  await tick();
  expect(m.draft(id)).toEqual({ a: "B-saved" });
  expect(present).not.toHaveBeenCalled();
});

it("a recreated panel that differs in its title alone takes the new title at an equal revision", async () => {
  const { f, m } = await setup();
  m.start()();
  f.agent.remove(id);
  f.setOwner("B");
  f.agent.upsert(id, { components: form, title: "Second" });
  m.start();
  await tick();
  expect(m.store.getState().surfaces[id]?.title).toBe("Second");
});

it("a read that somebody doubted and that fails for another reason asks once more, and hides A under the lock", async () => {
  const gEmit = gate();
  const gRead = gate();
  let failing = false;
  const { f, m, reads } = await setup({
    disk: "A-secret",
    before: (op) => (op === emitOp ? gEmit.wait : undefined),
    after: async (op, _s, n) => {
      if (op === read && n === 3) {
        await gRead.wait;
        if (failing) throw Object.assign(new Error("INTERNAL"), { code: "INTERNAL", reason: "x" });
      }
    },
  });
  m.emitAction(id, click("A-secret"));
  await tick();
  f.agent.patch(id, [{ path: "/state/x", value: 1 }]);
  f.agent.upsert(id, { components: form });
  await tick();
  f.setOwner("B");
  f.setLocked(true);
  gEmit.release();
  await tick();
  failing = true;
  gRead.release();
  await tick();
  expect(m.draft(id)).toBeUndefined();
  expect(reads()).toBe(4);
});

it("an opening for B that the page refuses leaves nothing of A's text", async () => {
  const f = createMemoryA2uiTransport();
  f.setOwner("A");
  f.agent.upsert(id, { components: form });
  f.seedTyped(id, { "/draft/a": "A-secret" });
  let again: (() => void) | null = null;
  const m = createA2uiMirror(
    {
      call: f.transport.call,
      subscribe(onBatch, onOpened, onFailed, onComplete) {
        again = () => {
          f.transport.subscribe((batch) => {
            // Its components are no list: refused whole.
            const messages = (batch.messages as unknown[]).map((message) =>
              typeof message === "object" && message !== null && "updateComponents" in message
                ? { ...message, updateComponents: { surfaceId: id, components: "not a list" } }
                : message,
            ) as typeof batch.messages;
            onBatch({ ...batch, messages }, { opening: true, openingId: 2 });
          })();
          onComplete?.(2);
        };
        return f.transport.subscribe(onBatch, onOpened, onFailed, onComplete);
      },
    },
    { report: vi.fn() },
  );
  active.push(m);
  m.start();
  await tick();
  expect(m.draft(id)).toEqual({ a: "A-secret" });
  f.setOwner("B");
  (again as (() => void) | null)?.();
  await tick();
  expect(m.draft(id)).toBeUndefined();
  expect(m.store.getState().errors.length).toBeGreaterThan(0);
});
