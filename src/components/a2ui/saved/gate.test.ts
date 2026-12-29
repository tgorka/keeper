import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { HELD, useGate } from "./gate";

describe("one act at a time (D-125)", () => {
  it("holds a second one that comes from the same drawing, or an older one, and lets the next in", async () => {
    const { result } = renderHook(() => useGate());
    const before = result.current;
    let end = (_: string) => {};
    const first = vi.fn(() => new Promise<string>((resolve) => (end = resolve)));
    const second = vi.fn(async () => "second");
    let one: Promise<unknown> = Promise.resolve();
    await act(async () => {
      one = before.alone(first);
      expect(await before.alone(second)).toBe(HELD);
    });
    expect(result.current.busy).toBe(true);
    expect(await before.alone(second)).toBe(HELD);
    await act(async () => end("first"));
    expect(await one).toBe("first");
    expect(result.current.busy).toBe(false);
    await act(async () => expect(await before.alone(second)).toBe("second"));
    expect(second).toHaveBeenCalledTimes(1);
  });

  it("opens again after one that failed", async () => {
    const { result } = renderHook(() => useGate());
    const fails = async () => Promise.reject(new Error("no"));
    await act(async () => expect(result.current.alone(fails)).rejects.toThrow("no"));
    expect(result.current.busy).toBe(false);
    await act(async () => expect(await result.current.alone(async () => 1)).toBe(1));
  });
});
