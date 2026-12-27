import { renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { riverFailureStore } from "@/lib/room/river-state";
import { chatListFocusStore } from "@/lib/stores/chat-list-focus";
import { homeStore } from "@/lib/stores/home";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";

// Capture the registered event listener so the test can fire the hotkey event without a
// live Tauri backend. A per-test `listenImpl` lets one case simulate "outside Tauri".
type HotkeyHandler = () => void;
let registered: HotkeyHandler | undefined;
const unlisten = vi.fn();
let listenImpl: (event: string, handler: HotkeyHandler) => Promise<() => void>;

vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, handler: HotkeyHandler) => listenImpl(event, handler),
}));

import { useGlobalHotkey } from "@/hooks/use-global-hotkey";

function removeRiverFromRegistry(): void {
  const full = shellRegistryStore.getState().registry as ShellRegistryVm;
  shellRegistryStore.setState({
    registry: { ...full, views: full.views.filter((v) => v.id !== RIVER_VIEW) },
    failed: false,
  });
}

beforeEach(() => {
  registered = undefined;
  unlisten.mockClear();
  listenImpl = (_event, handler) => {
    registered = handler;
    return Promise.resolve(unlisten);
  };
  riverFailureStore.getState().setFailed(false);
  primaryViewStore.setState({ view: "archive" });
});

afterEach(() => {
  riverFailureStore.getState().setFailed(false);
  homeStore.getState().reset();
  primaryViewStore.setState({ view: "inbox" });
});

describe("useGlobalHotkey", () => {
  it("keeps the current view or room untouched when the River is active (E01-REQ-08)", async () => {
    const before = chatListFocusStore.getState().focusNonce;
    renderHook(() => useGlobalHotkey());
    await waitFor(() => expect(registered).toBeTypeOf("function"));

    // Inside a room over the River (archive): stays on archive, no inbox switch.
    registered?.();
    expect(primaryViewStore.getState().view).toBe("archive");
    expect(chatListFocusStore.getState().focusNonce).toBe(before);

    // Directly on the River map: stays on the River map.
    primaryViewStore.setState({ view: RIVER_VIEW });
    registered?.();
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(chatListFocusStore.getState().focusNonce).toBe(before);
  });

  it("retains legacy switch to Inbox and chat-list focus when the River is not active", async () => {
    removeRiverFromRegistry();
    const before = chatListFocusStore.getState().focusNonce;
    renderHook(() => useGlobalHotkey());
    await waitFor(() => expect(registered).toBeTypeOf("function"));

    registered?.();

    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(chatListFocusStore.getState().focusNonce).toBe(before + 1);
  });

  it("retains legacy summon when the River is hidden by home, failed, or not yet hydrated", async () => {
    renderHook(() => useGlobalHotkey());
    await waitFor(() => expect(registered).toBeTypeOf("function"));

    // Hidden by home
    homeStore.getState().applyHome(homeVm({ hiddenViews: [RIVER_VIEW] }));
    primaryViewStore.setState({ view: "archive" });
    const afterHidden = chatListFocusStore.getState().focusNonce;
    registered?.();
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(chatListFocusStore.getState().focusNonce).toBe(afterHidden + 1);

    // Failed River
    homeStore.getState().applyHome(homeVm({ hiddenViews: [] }));
    riverFailureStore.getState().setFailed(true);
    primaryViewStore.setState({ view: "bridges" });
    const afterFail = chatListFocusStore.getState().focusNonce;
    registered?.();
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(chatListFocusStore.getState().focusNonce).toBe(afterFail + 1);

    // Registry not yet answered ("not-yet")
    riverFailureStore.getState().setFailed(false);
    shellRegistryStore.setState({ registry: null, failed: false });
    primaryViewStore.setState({ view: "files" });
    const afterNotYet = chatListFocusStore.getState().focusNonce;
    registered?.();
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(chatListFocusStore.getState().focusNonce).toBe(afterNotYet + 1);
  });

  it("unlistens on unmount", async () => {
    const { unmount } = renderHook(() => useGlobalHotkey());
    await waitFor(() => expect(registered).toBeTypeOf("function"));
    unmount();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("is a graceful no-op outside a Tauri host (listen rejects)", async () => {
    listenImpl = () => Promise.reject(new Error("no tauri host"));
    const before = chatListFocusStore.getState().focusNonce;
    // Must not throw; the hotkey bridge is simply inert.
    expect(() => renderHook(() => useGlobalHotkey())).not.toThrow();
    // Nothing dispatched.
    await Promise.resolve();
    expect(chatListFocusStore.getState().focusNonce).toBe(before);
  });

  it("does not throw when listen throws synchronously", () => {
    listenImpl = () => {
      throw new Error("ipc internals absent");
    };
    expect(() => renderHook(() => useGlobalHotkey())).not.toThrow();
  });
});
