import { act, renderHook } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { isQuiet, keepQuiet, onQuiet, useQuiet } from "./quiet";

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
