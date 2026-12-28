/**
 * What a person types into an agent's panel is called kept where the panels' own store has written it, and nowhere else: that store
 * (`a2ui-app.ts`) and the guard that looks at every field (`typed-fields.ts`), one beside the other as in keeper.
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import A2uiSurfaceView from "@/components/a2ui/surface-view";
import { writeAllNow } from "@/lib/draft-writes";
import type * as Ipc from "@/lib/ipc/client";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { unansweredFields } from "@/lib/typed-fields";
import { begins, ends, Page, pauses } from "./answer-rig";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof Ipc>()),
  windowEditsOpen: vi.fn(),
  windowEditsLook: vi.fn(),
  windowEditsTold: vi.fn(async () => {}),
  windowReportEdits: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
  hqStatusSubscribe: vi.fn(async () => "status"),
  hqStatusUnsubscribe: vi.fn(async () => {}),
}));

const PANEL = "test_form";
let base: ReturnType<typeof createMemoryA2uiTransport>;
/** How often their store was asked to write. */
let writes: () => number;
beforeEach(() => {
  begins();
  base = createMemoryA2uiTransport();
  const call = vi.spyOn(base.transport, "call");
  writes = () => call.mock.calls.filter(([operation]) => operation === "a2ui.typed_keep").length;
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
});
afterEach(async () => {
  await ends();
  resetA2uiAppForTest();
});

/** A panel with one field, bound to `path`, as a person comes to it. */
async function draws(path: string) {
  await act(async () => {
    base.agent.upsert(PANEL, {
      components: [{ id: "root", component: "TextField", label: "Note", value: { "@path": path } }],
    });
  });
  await act(async () => {
    render(
      <Page>
        <A2uiSurfaceView mirror={a2uiApp()} surfaceId={PANEL} />
      </Page>,
    );
  });
  const field = await screen.findByLabelText("Note");
  return async (value: string) => {
    await act(async () => {
      fireEvent.focusIn(field);
      fireEvent.input(field, { target: { value } });
    });
    expect(field).toHaveValue(value);
  };
}
/** What the store behind the panels has of it. */
const saved = async () => {
  const { typed } = await base.transport.call("a2ui.typed_get", { surface_id: PANEL });
  return typed;
};

it("is kept once their store has it, and not where that cannot write", async () => {
  const type = await draws("/draft/note");
  await type("typed");
  expect(await writeAllNow("quit")).toBe(true);
  expect(await saved()).toEqual({ "/draft/note": "typed" });
  base.setLocked(true);
  await type("typed on");
  expect(await writeAllNow("quit")).toBe(false);
  base.setLocked(false);
  expect(await writeAllNow("quit")).toBe(true);
  expect(await saved()).toEqual({ "/draft/note": "typed on" });
  expect(unansweredFields()).toBe(0);
});

it("is not called kept where the field is bound to what their store does not save", async () => {
  // Rust lets no such panel through; should it ever, nobody has these words.
  const type = await draws("/state/note");
  await type("typed");
  expect(unansweredFields()).toBe(1);
  expect(await writeAllNow("quit")).toBe(false);
});

it("is written while a person types on without a pause, once for a while and not at each key", async () => {
  const type = await draws("/draft/note");
  // Twenty seconds, a word in each: nothing of it may wait for the end.
  let words = "";
  for (let second = 1; second <= 20; second += 1) {
    words += `word${second} `;
    await type(words);
    await pauses(1_000);
    expect(await saved(), `after ${second} s`).toEqual({ "/draft/note": words });
  }
  const before = writes();
  for (const key of "without a pause between the keys") {
    words += key;
    await type(words);
    await pauses(90);
  }
  // 32 keys in some three seconds.
  expect(writes() - before).toBeLessThanOrEqual(3);
  await pauses();
  expect(await saved()).toEqual({ "/draft/note": words });
  const all = writes();
  await pauses(5_000);
  expect(writes()).toBe(all);
});

it("is written as a phone puts keeper away", async () => {
  const type = await draws("/draft/note");
  await type("typed");
  vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
  await act(async () => void document.dispatchEvent(new Event("visibilitychange")));
  expect(await saved()).toEqual({ "/draft/note": "typed" });
});
