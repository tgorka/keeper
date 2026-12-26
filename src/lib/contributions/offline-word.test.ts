/** The word of a phone's map while the servers do not answer: said late, taken back at once. */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HqStatusVm } from "@/lib/ipc/client";
import type { DomainsState } from "@/lib/ipc/gen/DomainsState";
import type { DomainsVm } from "@/lib/ipc/gen/DomainsVm";
import type { HqDatabaseState } from "@/lib/ipc/gen/HqDatabaseState";
import { OFFLINE_AFTER_MS } from "@/lib/keeperbook/session/link";
import { offlineWord, silentOf, useOfflineWord } from "./offline-word";

const shell = vi.hoisted(() => ({
  hear: null as null | ((status: HqStatusVm) => void),
  domains: null as null | ((domains: DomainsVm) => void),
  left: [] as string[],
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  hqStatusSubscribe: async (hear: (status: HqStatusVm) => void) => {
    shell.hear = hear;
    return "status";
  },
  hqStatusUnsubscribe: async (id: string) => void shell.left.push(id),
  hqDomainsSubscribe: async (hear: (domains: DomainsVm) => void) => {
    shell.domains = hear;
    return "domains";
  },
  hqDomainsUnsubscribe: async (id: string) => void shell.left.push(id),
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
  it("is about everything on the map, or about the drives one looks at", () => {
    const all = ["alpha", "beta", "gamma"];
    const word = (...asked: Parameters<typeof offlineWord>) => {
      const said = offlineWord(...asked);
      return said && [said.name, said.says].filter((one) => one !== null).join(" ");
    };
    expect(word([], all, [])).toBeNull();
    expect(word(all, all, ["alpha"])).toBe("Offline");
    expect(word(["beta"], all, [])).toBe("beta is offline");
    expect(word(["beta"], all, ["beta", "gamma"])).toBe("beta is offline");
    expect(word(["beta"], all, ["alpha"])).toBeNull();
    expect(word(["beta", "gamma"], all, [])).toBe("2 drives are offline");
    // A domain with no drive on the map, or one switched off there, is no word of the map's.
    expect(word(["elsewhere"], all, [])).toBeNull();
    expect(word(["alpha", "elsewhere"], ["alpha"], [])).toBe("Offline");
    expect(word([], [], [])).toBeNull();
  });

  it("is of a server that does not answer, and of a first reading only while it never did", () => {
    const { databases } = status({
      a: "connected",
      b: "offline",
      c: "connecting",
      d: "removed",
      e: "noServer",
      f: "notOpen",
    });
    expect(silentOf(databases, false)).toEqual(["b"]);
    expect(silentOf(databases, true)).toEqual(["b", "c"]);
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
  const server = (state: DomainsState) => act(() => shell.domains?.({ state } as DomainsVm));
  const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
  const word = async () => {
    const hook = renderHook(() => useOfflineWord(["alpha"], []));
    await pass(0);
    return hook;
  };

  it("is after a while, though the status is told again meanwhile, and gone at once", async () => {
    const { result, unmount } = await word();
    tell({ alpha: "offline" });
    await pass(OFFLINE_AFTER_MS - 100);
    expect(result.current).toBeNull();
    // An edit was written: nothing about the link.
    tell({ alpha: "offline" }, 1);
    await pass(200);
    expect(result.current?.says).toBe("Offline");
    tell({ alpha: "connected" });
    expect(result.current).toBeNull();
    unmount();
    await pass(0);
    expect(shell.left).toEqual(["status", "domains"]);
  });

  it("is not said of a big drive that is being read for the first time", async () => {
    const { result } = await word();
    server("current");
    tell({ alpha: "connecting" });
    await pass(OFFLINE_AFTER_MS * 20);
    expect(result.current).toBeNull();
  });

  it("is said of a start without a network, whichever stream tells first", async () => {
    const { result } = await word();
    tell({ alpha: "connecting" });
    server("reading");
    await pass(OFFLINE_AFTER_MS * 2);
    expect(result.current).toBeNull();
    server("offline");
    await pass(OFFLINE_AFTER_MS);
    expect(result.current?.says).toBe("Offline");
    server("current");
    expect(result.current).toBeNull();
  });
});
