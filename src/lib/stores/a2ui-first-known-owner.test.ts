/** What a person had typed on a panel before keeper started, where the first moments pass before it is known who they are. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@/lib/failure", () => ({ logFailure: () => () => {} }));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => {}),
}));

import { type HqStatusVm, hqStatusSubscribe } from "@/lib/ipc/client";
import { a2uiApp, dismissA2uiSurface, resetA2uiAppForTest, startA2uiSurfaces } from "./a2ui-app";
import { createMemoryA2uiTransport } from "./a2ui-memory-transport";

const ID = "early_panel";
const LETTER = "ana's long letter";
const form = (label = "Note") => [
  { id: "root", component: "Column", children: ["note", "title", "send"] },
  { id: "note", component: "TextField", label, value: { "@path": "/draft/note" } },
  { id: "title", component: "TextField", label: "Title", value: { "@path": "/draft/title" } },
  {
    id: "send",
    component: "Button",
    label: "Send",
    action: { event: { name: "send", context: { title: { "@path": "/draft/title" } } } },
  },
];
const failed: HqStatusVm = {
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
const known: HqStatusVm = {
  ...failed,
  holder: { kind: "person", server: "https://hq.example.test", actorId: "ana", clientId: "ana.1" },
};
let deliver!: (vm: HqStatusVm) => void;
const at = (ms: number) => vi.advanceTimersByTimeAsync(ms);
async function open(unknown = true, stored?: Record<string, unknown>) {
  vi.mocked(hqStatusSubscribe).mockImplementation(async (cb) => {
    deliver = cb;
    cb(failed);
    return "s";
  });
  const base = createMemoryA2uiTransport();
  if (stored) base.seedTyped(ID, stored, "ana");
  if (unknown) base.setOwnerUnknownYet();
  base.agent.upsert(ID, { components: form() });
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
  await at(0);
  expect(a2uiApp().store.getState().surfaces[ID]?.catalogKnown, "the panel is there").toBe(true);
  expect(
    base.calls.filter((c) => c.operation === "a2ui.typed_get").length,
    "it was read",
  ).toBeGreaterThan(0);
  return base;
}
/** Hers on the disk: on the panel, or in its kept states. What is only on the screen does not count. */
const onTheDisk = (base: ReturnType<typeof createMemoryA2uiTransport>) =>
  JSON.stringify([base.peekTyped(ID, "ana"), base.peekKeptTyped(ID, "ana")]);
beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  resetA2uiAppForTest();
  vi.useRealTimers();
});

it("a save before the window hears who it is keeps the note that was there", async () => {
  const base = await open(true, { "/draft/note": LETTER });
  a2uiApp().rememberDraft(ID, { title: "x" });
  await at(1_900);
  base.setOwner("ana");
  await at(300);
  deliver(known);
  await at(3_000);
  expect(base.peekTyped(ID, "ana")).toEqual({ "/draft/note": LETTER, "/draft/title": "x" });
});
it("so does one after the agent drew the panel anew in between", async () => {
  const base = await open(true, { "/draft/note": LETTER });
  a2uiApp().rememberDraft(ID, { title: "x" });
  await at(1_900);
  base.setOwner("ana");
  base.agent.upsert(ID, { components: form("Your note") });
  await at(300);
  deliver(known);
  await at(3_000);
  expect(onTheDisk(base)).toContain(LETTER);
});
it("so does sending the form in between", async () => {
  const base = await open(true, { "/draft/note": LETTER });
  a2uiApp().rememberDraft(ID, { title: "x" });
  await at(3_000);
  base.setOwner("ana");
  expect(
    a2uiApp().emitAction(ID, { sourceComponentId: "send", event: "send", context: { title: "x" } }),
  ).toBe(true);
  await at(300);
  deliver(known);
  await at(3_000);
  expect(onTheDisk(base)).toContain(LETTER);
});
it("what is typed into the field that looked empty takes the note's place, and the note is kept", async () => {
  const base = await open(true, { "/draft/note": LETTER });
  a2uiApp().rememberDraft(ID, { note: "h" });
  await at(6_000);
  base.setOwner("ana");
  deliver(known);
  await at(3_000);
  expect(onTheDisk(base)).toContain(LETTER);
});
for (const unknown of [true, false]) {
  const who = unknown ? "unknown" : "nobody (control)";
  it(`a panel can be dismissed after typing, owner ${who}`, async () => {
    await open(unknown);
    a2uiApp().rememberDraft(ID, { note: "h" });
    await at(3_000);
    expect(await dismissA2uiSurface(ID)).toBe(true);
  });
  it(`nothing is left to write after typing and sending, owner ${who}`, async () => {
    await open(unknown);
    a2uiApp().rememberDraft(ID, { title: "h" });
    await at(3_000);
    expect(
      a2uiApp().emitAction(ID, {
        sourceComponentId: "send",
        event: "send",
        context: { title: "h" },
      }),
    ).toBe(true);
    await at(3_000);
    expect(await a2uiApp().flushTyped()).toBe(true);
  });
}
it("a dismissal in between keeps the words that can be kept", async () => {
  const base = await open(true);
  a2uiApp().rememberDraft(ID, { note: "h" });
  await at(3_000);
  base.setOwner("ana");
  expect(await dismissA2uiSurface(ID)).toBe(true);
  expect(base.peekKeptTyped(ID, "ana")).toEqual([{ "/draft/note": "h" }]);
});

it.each([
  true,
  false,
])("a read that fails for another reason holds a dismissal up, not known at first: %s", async (unknown) => {
  const base = await open(unknown);
  a2uiApp().rememberDraft(ID, { note: "h" });
  await at(3_000);
  if (unknown) base.setOwner("ana");
  const call = base.transport.call;
  base.transport.call = ((operation, input) =>
    operation === "a2ui.typed_get"
      ? Promise.reject(Object.assign(new Error("INTERNAL"), { code: "INTERNAL", reason: "x" }))
      : call(operation, input)) as typeof call;
  a2uiApp().rememberDraft(ID, { note: "hello" });
  deliver(known);
  await at(3_000);
  expect(await dismissA2uiSurface(ID)).toBe(false);
  expect(base.calls.some((c) => c.operation === "a2ui.surface_delete")).toBe(false);
});
