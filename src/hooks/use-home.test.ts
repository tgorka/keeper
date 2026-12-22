import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({ homeSubscribe: vi.fn(), homeUnsubscribe: vi.fn() }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

import { useHomeSubscription } from "@/hooks/use-home";
import { reportFrontendError } from "@/lib/crash-report";
import { type HomeVm, homeSubscribe, homeUnsubscribe } from "@/lib/ipc/client";
import { homeStore } from "@/lib/stores/home";
import { homeVm } from "@/test/home-vm";

const subscribe = vi.mocked(homeSubscribe);
const unsubscribe = vi.mocked(homeUnsubscribe);
const report = vi.mocked(reportFrontendError);

beforeEach(() => {
  subscribe.mockReset();
  unsubscribe.mockReset().mockResolvedValue(undefined);
  report.mockReset();
  homeStore.getState().reset();
});

describe("useHomeSubscription", () => {
  it("mirrors every home, and tears the stream down on unmount", async () => {
    let send: (vm: HomeVm) => void = () => {};
    subscribe.mockImplementation(async (onVm) => {
      send = onVm;
      return "home-1";
    });
    const { unmount } = renderHook(() => useHomeSubscription());
    await act(async () => send(homeVm({ organisation: "Makispace" })));
    expect(homeStore.getState().home?.organisation).toBe("Makispace");
    unmount();
    expect(unsubscribe).toHaveBeenCalledExactlyOnceWith("home-1");
    expect(homeStore.getState().home).toBeNull();
    // A snapshot still in flight changes nothing.
    send(homeVm({ organisation: "Late" }));
    expect(homeStore.getState().home).toBeNull();
  });

  it("stops a stream that opened after the unmount", async () => {
    let opened: (id: string) => void = () => {};
    subscribe.mockReturnValue(
      new Promise((resolve) => {
        opened = resolve;
      }),
    );
    renderHook(() => useHomeSubscription()).unmount();
    expect(unsubscribe).not.toHaveBeenCalled();
    opened("home-2");
    await waitFor(() => expect(unsubscribe).toHaveBeenCalledExactlyOnceWith("home-2"));
  });

  it("logs a refused stream once and leaves no Home (INV-3)", async () => {
    subscribe.mockRejectedValue(new Error("Command home_subscribe not found"));
    renderHook(() => useHomeSubscription());
    await waitFor(() => expect(report).toHaveBeenCalledTimes(1));
    expect(homeStore.getState()).toMatchObject({ home: null, settled: true });
    expect(report.mock.calls[0]?.[0]).toBe("home.subscribe");
  });
});
