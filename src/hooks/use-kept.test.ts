/** What is shown of something Rust keeps, while it is read, changed and refused. */
import { act, renderHook } from "@testing-library/react";
import { beforeEach, expect, it } from "vitest";
import { NOT_READ, useKept } from "./use-kept";

const refuse = async () => {
  throw new Error("no answer");
};
const rust = {
  kept: null as boolean | null,
  get: async (): Promise<boolean | null> => null,
  set: async (_next: boolean | null): Promise<void> => {},
};
beforeEach(() => {
  rust.kept = null;
  rust.get = async () => rust.kept;
  rust.set = async (next) => {
    rust.kept = next;
  };
});
const show = async () => {
  const { result } = renderHook(() =>
    useKept<boolean | null>(
      "test",
      () => rust.get(),
      (next) => rust.set(next),
    ),
  );
  const first = result.current[0];
  await act(async () => {});
  return {
    first,
    value: () => result.current[0],
    change: (next: boolean | null) => result.current[1](next),
  };
};
/** Writes that end when they are told to. */
const slowly = () => {
  const ends: ((kept: boolean) => void)[] = [];
  rust.set = (next) =>
    new Promise((yes, no) =>
      ends.push((kept) => {
        if (!kept) return no(new Error("not kept"));
        rust.kept = next;
        yes();
      }),
    );
  return (at: number, kept: boolean) => act(async () => ends[at](kept));
};

it("knows nothing until it was read, and says so for good where it cannot be", async () => {
  rust.kept = true;
  const read = await show();
  expect(read.first).toBeUndefined();
  expect(read.value()).toBe(true);
  rust.get = refuse;
  expect((await show()).value()).toBe(NOT_READ);
});

it("shows a change at once, and reads again what was not kept", async () => {
  rust.kept = false;
  const { value, change } = await show();
  const end = slowly();
  act(() => change(true));
  expect(value()).toBe(true);
  // Turned elsewhere meanwhile: what is kept now, and not what stood here before.
  rust.kept = null;
  await end(0, false);
  expect(value()).toBeNull();
});

it.each([
  ["both refused", false, false],
  ["the first kept", true, false],
  ["the second kept", false, true],
])("ends on what is kept after two quick changes, %s", async (_, first, second) => {
  rust.kept = false;
  const { value, change } = await show();
  const end = slowly();
  act(() => change(true));
  act(() => change(null));
  await end(0, first);
  expect(value()).toBeNull();
  await end(1, second);
  expect(value()).toBe(rust.kept);
});

it("knows it no more where it was refused and cannot be read again", async () => {
  const { value, change } = await show();
  rust.set = refuse;
  rust.get = refuse;
  await act(async () => change(true));
  expect(value()).toBe(NOT_READ);
});
