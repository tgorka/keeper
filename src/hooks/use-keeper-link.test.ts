import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", () => ({
  linkListen: vi.fn(),
}));

import { linkListen } from "@/lib/ipc/client";
import type { LinkTargetVm } from "@/lib/ipc/gen/LinkTargetVm";
import { openedLinkStore } from "@/lib/links/open-link";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { useKeeperLink } from "./use-keeper-link";

const mockListen = vi.mocked(linkListen);

describe("useKeeperLink", () => {
  beforeEach(() => {
    mockListen.mockReset();
    primaryViewStore.setState({ view: "inbox" });
    openedLinkStore.setState({ latest: null, count: 0, held: null });
    capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
  });

  it("opens the pending target link_listen answers", async () => {
    mockListen.mockResolvedValue({ kind: "view", view: "graph" });
    renderHook(() => useKeeperLink());
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("graph"));
    expect(mockListen).toHaveBeenCalledTimes(1);
  });

  it("opens each target the channel delivers while mounted", async () => {
    let deliver: ((target: LinkTargetVm) => void) | undefined;
    mockListen.mockImplementation(async (onOpened) => {
      deliver = onOpened;
      return null;
    });
    renderHook(() => useKeeperLink());
    await waitFor(() => expect(deliver).toBeDefined());
    deliver?.({ kind: "view", view: "settings" });
    expect(primaryViewStore.getState().view).toBe("settings");
  });

  it("still opens the pending target when the mount that asked was cleaned up first", async () => {
    let answer: ((target: LinkTargetVm | null) => void) | undefined;
    mockListen.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    mockListen.mockResolvedValue(null);
    // StrictMode's first mount: unmounted before link_listen answers.
    const first = renderHook(() => useKeeperLink());
    first.unmount();
    renderHook(() => useKeeperLink());
    answer?.({ kind: "view", view: "graph" });
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("graph"));
    expect(openedLinkStore.getState().count).toBe(1);
  });

  it("opens a target sent on a cleaned-up mount's channel before a later mount replaces it", async () => {
    let deliver: ((target: LinkTargetVm) => void) | undefined;
    mockListen.mockImplementationOnce(async (onOpened) => {
      deliver = onOpened;
      return null;
    });
    // StrictMode's first mount: its channel is the shell's until the second mount's call lands.
    const first = renderHook(() => useKeeperLink());
    await waitFor(() => expect(deliver).toBeDefined());
    first.unmount();
    deliver?.({ kind: "view", view: "settings" });
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(openedLinkStore.getState().count).toBe(1);
  });
});
