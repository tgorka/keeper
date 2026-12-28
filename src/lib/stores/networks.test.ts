import { afterEach, describe, expect, it, vi } from "vitest";
import type { NetworkVm } from "@/lib/ipc/client";

const ipc = vi.hoisted(() => ({
  get: async (_name: string): Promise<boolean> => false,
  set: async (_name: string, _muted: boolean): Promise<void> => {},
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<object>()),
  networkMuteGet: (name: string) => ipc.get(name),
  networkMuteSet: (name: string, muted: boolean) => ipc.set(name, muted),
}));

import { networksStore, readNetworkMute, toggleNetworkMute } from "@/lib/stores/networks";

function network(name: string): NetworkVm {
  return { name };
}

afterEach(() => {
  networksStore.getState().clear();
});

describe("networksStore", () => {
  it("applySnapshot replaces the list wholesale", () => {
    networksStore.getState().applySnapshot({ networks: [network("Signal"), network("Telegram")] });
    expect(networksStore.getState().networks.map((n) => n.name)).toEqual(["Signal", "Telegram"]);

    // A second snapshot replaces the list (no diff/merge).
    networksStore.getState().applySnapshot({ networks: [network("WhatsApp")] });
    expect(networksStore.getState().networks.map((n) => n.name)).toEqual(["WhatsApp"]);
  });

  it("applySnapshot does not touch the active selection", () => {
    networksStore.getState().setActiveNetwork("Telegram");
    networksStore.getState().applySnapshot({ networks: [network("Telegram")] });
    expect(networksStore.getState().activeNetwork).toBe("Telegram");
  });

  it("setActiveNetwork records and clears the selection", () => {
    networksStore.getState().setActiveNetwork("Signal");
    expect(networksStore.getState().activeNetwork).toBe("Signal");

    networksStore.getState().setActiveNetwork(null);
    expect(networksStore.getState().activeNetwork).toBeNull();
  });

  it("clear resets both the list and the selection", () => {
    networksStore.getState().applySnapshot({ networks: [network("Telegram")] });
    networksStore.getState().setActiveNetwork("Telegram");

    networksStore.getState().clear();
    expect(networksStore.getState().networks).toEqual([]);
    expect(networksStore.getState().activeNetwork).toBeNull();
  });
});

describe("which Networks are muted", () => {
  const muted = () => networksStore.getState().muted.Signal;
  /** An answer that comes when it is told to. */
  const later = <T>() => {
    let done: { yes(value: T): void; no(): void } = { yes: () => {}, no: () => {} };
    const answer = new Promise<T>((yes, no) => {
      done = { yes, no: () => no(new Error("not kept")) };
    });
    return { answer, yes: (value: T) => done.yes(value), no: () => done.no() };
  };

  it("does not hear a read that was asked before a press", async () => {
    const read = later<boolean>();
    ipc.get = () => read.answer;
    const reading = readNetworkMute("Signal");
    ipc.set = async () => {};
    await toggleNetworkMute("Signal");
    read.yes(false);
    await reading;
    expect(muted()).toBe(true);
  });

  it("takes back what was not kept, but nothing that was pressed after it", async () => {
    const [slow, second] = [later<void>(), later<void>()];
    ipc.set = () => slow.answer;
    const first = toggleNetworkMute("Signal");
    ipc.set = () => second.answer;
    const next = toggleNetworkMute("Signal");
    expect(muted()).toBe(false);
    slow.no();
    await first;
    expect(muted()).toBe(false);
    second.yes();
    await next;
    ipc.set = async () => {
      throw new Error("not kept");
    };
    await toggleNetworkMute("Signal");
    expect(muted()).toBe(false);
  });

  it("ends on what is kept after two presses that were both refused", async () => {
    ipc.get = async () => false;
    const [first, second] = [later<void>(), later<void>()];
    ipc.set = () => first.answer;
    const one = toggleNetworkMute("Signal");
    ipc.set = () => second.answer;
    const two = toggleNetworkMute("Signal");
    first.no();
    await one;
    second.no();
    await two;
    expect(muted()).toBe(false);
  });

  it("forgets what was refused where it cannot be read again either", async () => {
    ipc.get = ipc.set = async () => {
      throw new Error("no answer");
    };
    await toggleNetworkMute("Signal");
    expect(muted()).toBeUndefined();
  });

  it("knows nothing of one that could not be read", async () => {
    ipc.get = async () => {
      throw new Error("no answer");
    };
    await readNetworkMute("Signal");
    expect(muted()).toBeUndefined();
  });
});
