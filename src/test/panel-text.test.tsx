/**
 * What a person types into an agent's panel is called kept where the panels' own store has written it, and nowhere else: that store
 * (`a2ui-app.ts`) and the guard that looks at every field (`typed-fields.ts`), one beside the other as in keeper.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it } from "vitest";
import A2uiSurfaceView from "@/components/a2ui/surface-view";
import { writeAllNow } from "@/lib/draft-writes";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { followTypedFields, unansweredFields } from "@/lib/typed-fields";

const PANEL = "test_form";
let base: ReturnType<typeof createMemoryA2uiTransport>;
let stop: () => void;
beforeEach(() => {
  base = createMemoryA2uiTransport();
  resetA2uiAppForTest(base.transport);
  startA2uiSurfaces();
  stop = followTypedFields();
});
afterEach(() => {
  stop();
  cleanup();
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
    render(<A2uiSurfaceView mirror={a2uiApp()} surfaceId={PANEL} />);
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
