import { act, renderHook } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { isQuiet, keepQuiet, onQuiet, useHeld, useQuiet } from "./quiet";

it("is quiet until everybody who asked has let it go, and tells of its begin and its end alone", () => {
  const heard = vi.fn();
  const stop = onQuiet(heard);
  const { result } = renderHook(() => useQuiet());
  const [one, two] = [keepQuiet(), keepQuiet()];
  expect([isQuiet(), heard.mock.calls.length]).toEqual([true, 1]);
  one();
  // Let go twice is let go once.
  one();
  expect([isQuiet(), heard.mock.calls.length]).toEqual([true, 1]);
  act(() => {
    two();
    keepQuiet()();
  });
  expect([isQuiet(), result.current, heard.mock.calls.length]).toEqual([false, false, 4]);
  stop();
  keepQuiet()();
  expect(heard).toHaveBeenCalledTimes(4);
});

it("holds a message back while it is quiet, and shows the last one after, once", () => {
  const drawn: string[] = [];
  const { rerender } = renderHook(
    ({ words }) => {
      drawn.push(useHeld(words));
    },
    { initialProps: { words: "" } },
  );
  let letGo = () => {};
  act(() => {
    letGo = keepQuiet();
  });
  for (const words of ["Offline", "Syncing…", "2 new"]) rerender({ words });
  expect(new Set(drawn)).toEqual(new Set([""]));
  drawn.length = 0;
  act(() => letGo());
  expect(drawn).toEqual(["2 new"]);
});
