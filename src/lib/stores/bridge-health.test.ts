import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import type { BridgeHealth, BridgeSessionHealthVm } from "@/lib/ipc/client";
import {
  bridgeHealthStore,
  healthKey,
  useBridgeHealth,
  worstNetworkSession,
} from "@/lib/stores/bridge-health";

const ACCOUNT = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

function session(networkId: string, bot: string, health: BridgeHealth): BridgeSessionHealthVm {
  return {
    accountId: ACCOUNT,
    networkId,
    bot,
    networkName: networkId,
    health,
    lastCheckedMs: 1,
    detail: null,
  };
}

beforeEach(() => {
  bridgeHealthStore.getState().reset();
});

describe("bridge health store", () => {
  it("keys a session by account, network and bot", () => {
    expect(healthKey("a", "discord", "discordbot")).not.toBe(
      healthKey("a", "discord", "sh-discordbot"),
    );
    // A `:` in one part never aliases another split.
    expect(healthKey("a:b", "c", "d")).not.toBe(healthKey("a", "b:c", "d"));
  });

  it("keeps two Discord bridges of one account apart", () => {
    bridgeHealthStore.getState().applySnapshot({
      sessions: [
        session("discord", "discordbot", "healthy"),
        session("discord", "sh-discordbot", "disconnected"),
      ],
    });
    const hosted = renderHook(() => useBridgeHealth(ACCOUNT, "discord", "discordbot"));
    const selfHosted = renderHook(() => useBridgeHealth(ACCOUNT, "discord", "sh-discordbot"));
    expect(hosted.result.current?.health).toBe("healthy");
    expect(selfHosted.result.current?.health).toBe("disconnected");

    // One changes on its own.
    act(() => {
      bridgeHealthStore.getState().applySnapshot({
        sessions: [
          session("discord", "discordbot", "degraded"),
          session("discord", "sh-discordbot", "disconnected"),
        ],
      });
    });
    expect(hosted.result.current?.health).toBe("degraded");
    expect(selfHosted.result.current?.health).toBe("disconnected");
  });

  it("gives a caller without a bot the worst of the network's bridges", () => {
    bridgeHealthStore.getState().applySnapshot({
      sessions: [
        session("discord", "discordbot", "healthy"),
        session("discord", "sh-discordbot", "degraded"),
        session("slack", "slackbot", "disconnected"),
      ],
    });
    const { result } = renderHook(() => useBridgeHealth(ACCOUNT, "discord"));
    expect(result.current?.health).toBe("degraded");
    expect(result.current?.bot).toBe("sh-discordbot");
  });

  it("answers nothing for a network that is not monitored", () => {
    expect(worstNetworkSession({}, ACCOUNT, "discord")).toBeUndefined();
    const { result } = renderHook(() => useBridgeHealth(ACCOUNT, "telegram"));
    expect(result.current).toBeUndefined();
  });
});
