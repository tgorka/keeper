/** Typed text whose fields move between a value, a list and an object while a person types (Story 1.4's reviews). */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { type A2uiMirror, createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import A2uiSurfaceView from "./surface-view";

const ID = "moving_form";
/** Two fields, and a button that sends the whole draft. */
const form = (first: string, second: string): Record<string, unknown>[] => [
  { id: "root", component: "Column", children: ["first", "second", "send"] },
  { id: "first", component: "TextField", label: "First", value: { "@path": first } },
  { id: "second", component: "TextField", label: "Second", value: { "@path": second } },
  {
    id: "send",
    component: "Button",
    label: "Send",
    action: { event: { name: "send", context: { data: { "@path": "/draft" } } } },
  },
];
const LIST = form("/draft/rows/0/cols/0", "/draft/rows/0/cols/1");
const MIXED = form("/draft/rows/0/cols/0", "/draft/rows/0/cols/other");
const VALUE = form("/draft/rows", "/draft/b");

const tick = () => vi.advanceTimersByTimeAsync(0);
const errors: string[] = [];
const onError = (event: ErrorEvent) => {
  errors.push(event.message);
  event.preventDefault();
};
let mirror: A2uiMirror;

async function open(components: Record<string, unknown>[], disk: Record<string, unknown>) {
  const store = createMemoryA2uiTransport();
  store.agent.upsert(ID, { components });
  store.seedTyped(ID, disk);
  mirror = createA2uiMirror(store.transport, { report: vi.fn() });
  mirror.start();
  await tick();
  render(<A2uiSurfaceView mirror={mirror} surfaceId={ID} />);
  return {
    store,
    draw: (next: Record<string, unknown>[]) =>
      act(async () => {
        store.agent.upsert(ID, { components: next });
        await tick();
      }),
    askAgain: () =>
      act(async () => {
        mirror.invalidateAccount();
        await tick();
      }),
    type: (label: string, value: string) =>
      fireEvent.change(screen.getByLabelText(label), { target: { value } }),
    send: () =>
      act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await tick();
      }),
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  errors.length = 0;
  window.addEventListener("error", onError);
});
afterEach(() => {
  window.removeEventListener("error", onError);
  cleanup();
  mirror.dispose();
  vi.useRealTimers();
  expect(errors).toEqual([]);
});

it("R912 a list that was an object for a while is sent as a list", async () => {
  const { store, draw, type, send } = await open(LIST, { "/draft/rows/0/cols/0": "x" });
  await draw(MIXED);
  expect(mirror.draft(ID)).toEqual({ rows: [{ cols: { "0": "x" } }] });
  await draw(LIST);
  type("Second", "y");
  await send();
  expect(store.actions[0]?.context).toEqual({ data: { rows: [{ cols: ["x", "y"] }] } });
  expect(store.peekTyped(ID)).toBeNull();
});

it("R913 a name typed among the indices is not lost when only the indices are left", async () => {
  const { store, draw, askAgain, type, send } = await open(LIST, { "/draft/rows/0/cols/0": "x" });
  await draw(MIXED);
  type("Second", "named");
  await draw(LIST);
  await askAgain();
  type("Second", "y");
  await send();
  expect(store.actions[0]?.context).toEqual({
    data: { rows: [{ cols: { "0": "x", "1": "y", other: "named" } }] },
  });
});

it("R1019 a value whose place becomes a list goes from the disk with the first text of the list", async () => {
  const { store, draw, askAgain, type } = await open(VALUE, {
    "/draft/rows": "old",
    "/draft/b": "keep",
  });
  await draw(MIXED);
  type("First", "zero");
  type("Second", "named");
  await askAgain();
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(store.peekTyped(ID)).toEqual({
    "/draft/b": "keep",
    "/draft/rows/0/cols/0": "zero",
    "/draft/rows/0/cols/other": "named",
  });
  type("First", "");
  type("Second", "");
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(store.peekTyped(ID)).toEqual({ "/draft/b": "keep" });
});

it("R1020 a list whose place becomes a value goes from the disk with that value", async () => {
  const { store, draw, askAgain, type } = await open(form("/draft/rows/0", "/draft/rows/1"), {
    "/draft/rows/0": "one",
    "/draft/rows/1": "two",
    "/draft/b": "keep",
  });
  await draw(VALUE);
  type("First", "a value");
  await askAgain();
  expect(mirror.draft(ID)).toEqual({ rows: "a value", b: "keep" });
  type("First", "");
  await askAgain();
  expect(await mirror.flushTyped(ID)).toBe(true);
  expect(store.peekTyped(ID)).toEqual({ "/draft/b": "keep" });
});
