import { afterEach, describe, expect, it, vi } from "vitest";
import {
  attachNativeWindowFocus,
  isWindowInFront,
  onWindowInFront,
  resetWindowFocusForTest,
} from "./use-in-front";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("attachNativeWindowFocus", () => {
  afterEach(() => {
    resetWindowFocusForTest(true);
  });

  it("applies isFocused() when a focus event arrived mid-registration before blur listener attached", async () => {
    const reg = deferred<() => void>();
    const query = deferred<boolean>();
    let emit: (focused: boolean) => void = () => {};

    const detach = attachNativeWindowFocus({
      onChange: (cb) => {
        emit = cb;
        return reg.promise;
      },
      isFocused: () => query.promise,
    });

    // Focus fires during sequential registration (before blur listener is attached).
    emit(true);
    reg.resolve(() => {});
    await flush();

    // Window actually blurred before registration finished, so isFocused() returns false.
    query.resolve(false);
    await flush();
    expect(isWindowInFront()).toBe(false);

    // Once native focus is attached, DOM focus/blur (e.g. embedded child webview) does not override it.
    window.dispatchEvent(new Event("focus"));
    expect(isWindowInFront()).toBe(false);

    emit(true);
    expect(isWindowInFront()).toBe(true);
    window.dispatchEvent(new Event("blur"));
    expect(isWindowInFront()).toBe(true);

    detach();
  });

  it("lets a live event arriving during isFocused() win over the stale snapshot", async () => {
    const query = deferred<boolean>();
    let emit: (focused: boolean) => void = () => {};
    const listener = vi.fn();
    const unsub = onWindowInFront(listener);

    const detach = attachNativeWindowFocus({
      onChange: async (cb) => {
        emit = cb;
        return () => {};
      },
      isFocused: () => query.promise,
    });

    await flush();
    // Live blur arrives while isFocused() is in flight.
    emit(false);
    expect(isWindowInFront()).toBe(false);

    // Stale isFocused() resolves true afterwards and must not overwrite the live blur.
    query.resolve(true);
    await flush();
    expect(isWindowInFront()).toBe(false);
    expect(listener).toHaveBeenCalledTimes(1);

    detach();
    unsub();
  });

  it("reapplies the latest native focus value when a DOM blur arrives during isFocused()", async () => {
    const query = deferred<boolean>();
    let emit: (focused: boolean) => void = () => {};

    const detach = attachNativeWindowFocus({
      onChange: async (cb) => {
        emit = cb;
        return () => {};
      },
      isFocused: () => query.promise,
    });

    await flush();
    // Native focus arrives while isFocused() is still pending, then child-webview DOM blur fires.
    emit(true);
    window.dispatchEvent(new Event("blur"));
    expect(isWindowInFront()).toBe(false);

    // Once isFocused() finishes attaching native mode, the live native true value is restored.
    query.resolve(false);
    await flush();
    expect(isWindowInFront()).toBe(true);

    detach();
  });

  it("keeps DOM focus/blur fallback active when isFocused() rejects", async () => {
    const stop = vi.fn();
    const detach = attachNativeWindowFocus({
      onChange: async () => stop,
      isFocused: async () => {
        throw new Error("permission denied");
      },
    });

    await flush();
    expect(stop).toHaveBeenCalledTimes(1);

    // DOM blur/focus still drives isWindowInFront() because nativeAttached stayed false.
    window.dispatchEvent(new Event("blur"));
    expect(isWindowInFront()).toBe(false);
    window.dispatchEvent(new Event("focus"));
    expect(isWindowInFront()).toBe(true);

    detach();
  });
});
