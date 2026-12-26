import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { onPenNear, penNear, usePenNear } from "./pen-near";

/** A word of a pointer, as the window hears it from anywhere on the page. */
function says(type: string, more: object = {}) {
  const event = new MouseEvent(type, { bubbles: true });
  const facts = { pointerType: "pen", pointerId: 7, buttons: 0, relatedTarget: null, ...more };
  for (const [key, value] of Object.entries(facts)) Object.defineProperty(event, key, { value });
  document.body.dispatchEvent(event);
}
const pass = (ms: number) => vi.advanceTimersByTime(ms);
let heard = vi.fn<() => void>();
let stop = () => {};

beforeEach(() => {
  vi.useFakeTimers();
  heard = vi.fn();
  stop = onPenNear(heard);
});
afterEach(() => {
  stop();
  vi.useRealTimers();
});

describe("a pen near the glass", () => {
  it("is near from its first hover, and no longer a moment after it went", () => {
    expect(penNear()).toBe(false);
    says("pointermove");
    expect(penNear()).toBe(true);
    says("pointerout");
    pass(349);
    expect(penNear()).toBe(true);
    pass(10);
    expect(penNear()).toBe(false);
    expect(heard).toHaveBeenCalledTimes(2);
  });

  it("is near for as long as it lies on the glass, however still", () => {
    says("pointerdown", { buttons: 1 });
    pass(60_000);
    expect(penNear()).toBe(true);
    says("pointerup");
    pass(360);
    expect(penNear()).toBe(false);
  });

  it("is gone when it hovers and says nothing more, and stays while it trembles", () => {
    for (let i = 0; i < 20; i += 1) {
      says("pointermove");
      pass(400);
    }
    expect(penNear()).toBe(true);
    expect(heard).toHaveBeenCalledTimes(1);
    pass(1_200);
    expect(penNear()).toBe(false);
    expect(heard).toHaveBeenCalledTimes(2);
  });

  it("has lifted when it moves without touching, though nobody said so", () => {
    says("pointerdown", { buttons: 1 });
    says("pointermove");
    pass(1_600);
    expect(penNear()).toBe(false);
  });

  it("goes nowhere from one thing on the page to another", () => {
    says("pointerdown", { buttons: 1 });
    says("pointerout", { relatedTarget: document.body });
    pass(5_000);
    expect(penNear()).toBe(true);
    says("pointercancel");
  });

  it("is no finger and no mouse", () => {
    says("pointerdown", { pointerType: "touch", buttons: 1 });
    says("pointermove", { pointerType: "mouse" });
    expect(penNear()).toBe(false);
    expect(heard).not.toHaveBeenCalled();
  });

  it.each([
    ["another window", () => window.dispatchEvent(new Event("blur"))],
    ["another app", () => document.dispatchEvent(new Event("visibilitychange"))],
  ])("is gone behind %s, where its end is told to nobody", (_, goes) => {
    says("pointerdown", { buttons: 1 });
    goes();
    expect(penNear()).toBe(false);
    expect(heard).toHaveBeenCalledTimes(2);
  });

  it("does not stay for good when its events go elsewhere, nor go with another pen", () => {
    says("pointerdown", { buttons: 1 });
    says("pointerup", { pointerId: 8 });
    pass(5_000);
    expect(penNear()).toBe(true);
    // Some say no button of a pen that presses.
    says("pointermove", { buttons: 0, pressure: 0.4 });
    pass(5_000);
    expect(penNear()).toBe(true);
    says("lostpointercapture");
    pass(360);
    expect(penNear()).toBe(false);
  });

  it("is still there when somebody else on the page takes over its events, and until it lifts", () => {
    const presses = { buttons: 1, pressure: 0.4 };
    says("pointerdown", presses);
    says("lostpointercapture", presses);
    says("gotpointercapture", presses);
    pass(5_000);
    expect(penNear()).toBe(true);
    // A window that comes to the front under a pen hears no `down` of it.
    window.dispatchEvent(new Event("blur"));
    says("pointermove", presses);
    pass(5_000);
    expect(penNear()).toBe(true);
    says("pointerup");
    pass(360);
    expect(penNear()).toBe(false);
  });

  it("is listened for only while somebody follows it", () => {
    stop();
    says("pointermove");
    expect(penNear()).toBe(false);
    const { result, unmount } = renderHook(() => usePenNear());
    act(() => says("pointermove"));
    expect(result.current).toBe(true);
    act(() => pass(1_600));
    expect(result.current).toBe(false);
    unmount();
    stop = onPenNear(heard);
  });
});
