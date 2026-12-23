/**
 * When a session's lists are read again (Companion E05 S7): after a failure ever more rarely, and
 * never while nobody can see the window.
 */
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { AccountVm } from "@/lib/ipc/client";
import { accountsStore } from "@/lib/stores/accounts";
import { resetSessionLinksForTest } from "./sessions";
import { useSessionsRead } from "./use-sessions";

type Names = { unread: string[]; names: string };

const later = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
const show = (state: "visible" | "hidden") =>
  act(async () => {
    vi.spyOn(document, "visibilityState", "get").mockReturnValue(state);
    document.dispatchEvent(new Event("visibilitychange"));
  });

beforeEach(() => {
  vi.useFakeTimers();
  resetSessionLinksForTest();
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a reading that failed", () => {
  it.each([
    ["it rejects", () => Promise.reject(new Error("starting"))],
    ["a drive is unread", () => Promise.resolve({ unread: ["harbor"] })],
  ])("is not tried again while the window is hidden, and is when it shows (%s)", async (_, fails) => {
    const read = vi.fn<() => Promise<{ unread: string[] }>>(fails);
    const { result } = renderHook(() => useSessionsRead(read));
    await later();
    expect(read).toHaveBeenCalledTimes(1);
    await later(3_000);
    expect(read).toHaveBeenCalledTimes(2);

    await show("hidden");
    await later(600_000);
    expect(read).toHaveBeenCalledTimes(2);
    read.mockResolvedValue({ unread: [] });
    await show("visible");
    await later();
    expect(read).toHaveBeenCalledTimes(3);
    expect(result.current).toEqual({ found: { unread: [] }, failed: false });
    await later(600_000);
    expect(read).toHaveBeenCalledTimes(3);
  });

  it("waits out its time though the window was hidden for a moment", async () => {
    const read = vi.fn(() => Promise.reject(new Error("starting")));
    renderHook(() => useSessionsRead(read));
    await later(1_000);
    await show("hidden");
    await show("visible");
    await later(1_000);
    expect(read).toHaveBeenCalledTimes(1);
    await later(1_000);
    expect(read).toHaveBeenCalledTimes(2);
  });
});

describe("an account that signed out", () => {
  const account = (accountId: string) => ({ accountId }) as AccountVm;
  const sees = (names: string) => async () => ({ unread: [], names });
  beforeEach(() => accountsStore.getState().hydrateAll([account("a"), account("b")]));
  afterEach(() => accountsStore.getState().clear());

  it("takes what was read with it at once, and it is read again", async () => {
    const read = vi.fn(sees("the room of a"));
    const { result } = renderHook(() => useSessionsRead(read));
    await later();
    expect(result.current.found?.names).toBe("the room of a");
    read.mockImplementation(sees("nothing of a"));
    act(() => accountsStore.getState().removeAccount("a"));
    expect(result.current.found).toBeNull();
    await later();
    expect(result.current.found?.names).toBe("nothing of a");
  });

  it("takes it from a place nobody sees too", async () => {
    const { result, rerender } = renderHook(({ read }) => useSessionsRead(read), {
      initialProps: { read: sees("the room of a") as (() => Promise<Names>) | null },
    });
    await later();
    rerender({ read: null });
    expect(result.current.found?.names).toBe("the room of a");
    act(() => accountsStore.getState().removeAccount("a"));
    expect(result.current.found).toBeNull();
  });
});
