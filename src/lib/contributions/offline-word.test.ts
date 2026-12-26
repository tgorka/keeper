/** The word of a phone's map while the servers do not answer: said late, taken back at once. */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HqStatusVm } from "@/lib/ipc/client";
import type { HqDatabaseState } from "@/lib/ipc/gen/HqDatabaseState";
import { OFFLINE_AFTER_MS } from "@/lib/keeperbook/session/link";
import { offlineWord, silentOf, useOfflineWord } from "./offline-word";

const shell = vi.hoisted(() => ({
  hear: null as null | ((status: HqStatusVm) => void),
  left: [] as string[],
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  hqStatusSubscribe: async (hear: (status: HqStatusVm) => void) => {
    shell.hear = hear;
    return "s1";
  },
  hqStatusUnsubscribe: async (id: string) => void shell.left.push(id),
}));

const status = (states: Record<string, HqDatabaseState>, waiting = 0) =>
  ({
    databases: Object.entries(states).map(([name, state]) => ({
      name,
      state,
      waiting,
      sentence: "",
    })),
  }) as unknown as HqStatusVm;

describe("the word", () => {
  it("is about everything, or about the drives one looks at", () => {
    const all = ["alpha", "beta", "gamma"];
    expect(offlineWord([], all, [])).toBeNull();
    expect(offlineWord(all, all, ["alpha"])).toBe("Offline");
    expect(offlineWord(["beta"], all, [])).toBe("beta is offline");
    expect(offlineWord(["beta"], all, ["beta", "gamma"])).toBe("beta is offline");
    expect(offlineWord(["beta"], all, ["alpha"])).toBeNull();
    expect(offlineWord(["beta", "gamma"], all, [])).toBe("2 drives are offline");
  });

  it("is of a server that does not answer, not of a device that was removed or never had one", () => {
    const { databases } = status({
      a: "connected",
      b: "offline",
      c: "connecting",
      d: "removed",
      e: "noServer",
      f: "notOpen",
    });
    expect(silentOf({ databases })).toEqual(["b", "c"]);
  });
});

describe("when it is said", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    shell.left = [];
  });
  afterEach(() => vi.useRealTimers());
  const tell = (states: Record<string, HqDatabaseState>, waiting = 0) =>
    act(() => shell.hear?.(status(states, waiting)));
  const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  it("is after a while, though the status is told again meanwhile, and gone at once", async () => {
    const { result, unmount } = renderHook(() => useOfflineWord([]));
    await pass(0);
    tell({ alpha: "connecting" });
    await pass(OFFLINE_AFTER_MS - 100);
    expect(result.current).toBeNull();
    // An edit was written: nothing about the link.
    tell({ alpha: "connecting" }, 1);
    await pass(200);
    expect(result.current).toBe("Offline");
    tell({ alpha: "connected" });
    expect(result.current).toBeNull();
    unmount();
    await pass(0);
    expect(shell.left).toEqual(["s1"]);
  });

  it("is not said of a start that finds its server", async () => {
    const { result } = renderHook(() => useOfflineWord([]));
    await pass(0);
    tell({ alpha: "connecting" });
    await pass(1_000);
    tell({ alpha: "connected" });
    await pass(OFFLINE_AFTER_MS * 2);
    expect(result.current).toBeNull();
  });
});
