/** One rule for the map, the shelf and the page: which domains are offline, and what is said of the others. */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HqStatusVm } from "@/lib/ipc/client";
import type { DomainsState } from "@/lib/ipc/gen/DomainsState";
import type { DomainsVm } from "@/lib/ipc/gen/DomainsVm";
import type { HqDatabaseState } from "@/lib/ipc/gen/HqDatabaseState";
import { followStatus, type Link, silentOf } from "./link";

const shell = vi.hoisted(() => ({
  status: null as null | ((status: HqStatusVm) => void),
  domains: null as null | ((domains: DomainsVm) => void),
  left: [] as string[],
  knowsDomains: true,
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<object>()),
  hqStatusSubscribe: async (hear: (status: HqStatusVm) => void) => {
    shell.status = hear;
    return "status";
  },
  hqStatusUnsubscribe: async (id: string) => void shell.left.push(id),
  hqDomainsSubscribe: async (hear: (domains: DomainsVm) => void) => {
    if (!shell.knowsDomains) throw new Error("no such command");
    shell.domains = hear;
    return "domains";
  },
  hqDomainsUnsubscribe: async (id: string) => void shell.left.push(id),
}));

const databases = (states: Record<string, HqDatabaseState>) =>
  Object.entries(states).map(([name, state]) => ({ name, state, waiting: 0, sentence: "" }));
const drive = (state: HqDatabaseState) =>
  shell.status?.({ databases: databases({ alpha: state }) } as HqStatusVm);
const server = (state: DomainsState) => shell.domains?.({ state } as DomainsVm);

/** What was told of the domain `alpha`, each time. */
const followed = async () => {
  const told: Link[] = [];
  const stop = followStatus((linked) => told.push(linked("alpha")));
  await Promise.resolve();
  await Promise.resolve();
  return { told, stop };
};

beforeEach(() => {
  Object.assign(shell, { status: null, domains: null, left: [], knowsDomains: true });
});

describe("a domain's link", () => {
  it("is being read while the server answers, however long that takes", async () => {
    const { told } = await followed();
    server("current");
    drive("connecting");
    drive("connecting");
    drive("connected");
    expect(told).toEqual(["reading", "reading", true]);
  });

  it("is offline after a start without a network, and only once the server was asked in vain", async () => {
    const { told } = await followed();
    drive("connecting");
    server("reading");
    server("offline");
    server("current");
    expect(told).toEqual([null, null, false, "reading"]);
  });

  it("is offline when its server went, whatever the server said last", async () => {
    const { told } = await followed();
    server("current");
    drive("connected");
    drive("offline");
    drive("connecting");
    server("offline");
    expect(told).toEqual([true, false, "reading", false]);
  });

  it("is not offline where no server is asked: that is told elsewhere", async () => {
    const { told } = await followed();
    server("offline");
    for (const state of ["noServer", "removed", "notOpen"] as const) drive(state);
    expect(told).toEqual(["apart", "apart", "apart"]);
  });

  it("is not known of another domain, nor while connecting where nobody tells of the server", async () => {
    shell.knowsDomains = false;
    const { told } = await followed();
    drive("connecting");
    shell.status?.({ databases: databases({ beta: "connected" }) } as HqStatusVm);
    expect(told).toEqual([null, null]);
  });

  it("is told again by the server only when its answer is another, and no more after the end", async () => {
    const { told, stop } = await followed();
    drive("connected");
    server("current");
    server("current");
    expect(told).toEqual([true, true]);
    stop();
    drive("offline");
    server("offline");
    await Promise.resolve();
    expect(told).toHaveLength(2);
    expect(shell.left).toEqual(["status", "domains"]);
  });
});

it("names the domains whose server is silent", () => {
  const all = databases({
    a: "connected",
    b: "offline",
    c: "connecting",
    d: "removed",
    e: "noServer",
    f: "notOpen",
  });
  expect(silentOf(all, false)).toEqual(["b"]);
  expect(silentOf(all, true)).toEqual(["b", "c"]);
});
