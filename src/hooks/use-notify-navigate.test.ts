import { renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { NotifyTarget } from "@/lib/ipc/client";
import { bridgeRelinkStore } from "@/lib/stores/bridge-relink";
import { holdViewDoor, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";

// Capture the registered event handler so the test can fire the navigate event without a
// live Tauri backend. `listen<T>` delivers `{ payload }`, matching the real Tauri shape.
type NavigateHandler = (event: { payload: NotifyTarget }) => void;
let registered: NavigateHandler | undefined;
const unlisten = vi.fn();
let listenImpl: (event: string, handler: NavigateHandler) => Promise<() => void>;

vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, handler: NavigateHandler) => listenImpl(event, handler),
}));

vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

import { toast } from "sonner";
import { useNotifyNavigate } from "@/hooks/use-notify-navigate";
import { hiddenViewSentence } from "@/lib/go-to-view";
import { homeStore } from "@/lib/stores/home";
import { homeVm } from "@/test/home-vm";

function fire(target: NotifyTarget): void {
  registered?.({ payload: target });
}

beforeEach(() => {
  registered = undefined;
  unlisten.mockClear();
  listenImpl = (_event, handler) => {
    registered = handler;
    return Promise.resolve(unlisten);
  };
  primaryViewStore.setState({ view: "archive" });
  bridgeRelinkStore.setState({ target: null });
});

afterEach(() => {
  primaryViewStore.setState({ view: "inbox" });
  bridgeRelinkStore.setState({ target: null });
});

describe("useNotifyNavigate", () => {
  it("routes a Message target coarsely to the Inbox (no deep landing)", async () => {
    renderHook(() => useNotifyNavigate());
    await waitFor(() => expect(registered).toBeTypeOf("function"));

    fire({
      kind: "message",
      accountId: "acct-1",
      roomId: "!room:example.org",
      eventId: "$ev:example.org",
    });

    expect(primaryViewStore.getState().view).toBe("inbox");
    // Coarse only — no bridge re-link target recorded for a message.
    expect(bridgeRelinkStore.getState().target).toBeNull();
  });

  it("routes a Bridge target to the Bridges view and records the re-link target", async () => {
    renderHook(() => useNotifyNavigate());
    await waitFor(() => expect(registered).toBeTypeOf("function"));

    fire({ kind: "bridge", accountId: "acct-2", networkId: "signal" });

    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(bridgeRelinkStore.getState().target).toEqual({
      accountId: "acct-2",
      networkId: "signal",
    });
  });

  it("does not switch the view for a None target", async () => {
    primaryViewStore.setState({ view: "bridges" });
    renderHook(() => useNotifyNavigate());
    await waitFor(() => expect(registered).toBeTypeOf("function"));

    fire({ kind: "none" });

    // Unchanged — a plain summon+focus lands nowhere new.
    expect(primaryViewStore.getState().view).toBe("bridges");
    expect(bridgeRelinkStore.getState().target).toBeNull();
  });

  it("unlistens on unmount", async () => {
    const { unmount } = renderHook(() => useNotifyNavigate());
    await waitFor(() => expect(registered).toBeTypeOf("function"));
    unmount();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("is a graceful no-op outside a Tauri host (listen rejects)", async () => {
    listenImpl = () => Promise.reject(new Error("no tauri host"));
    expect(() => renderHook(() => useNotifyNavigate())).not.toThrow();
    await Promise.resolve();
    expect(primaryViewStore.getState().view).toBe("archive");
  });

  it("does not throw when listen throws synchronously", () => {
    listenImpl = () => {
      throw new Error("ipc internals absent");
    };
    expect(() => renderHook(() => useNotifyNavigate())).not.toThrow();
  });

  it.each([
    ["inbox", { kind: "message", accountId: "a", roomId: "!r", eventId: "$e" }],
    ["bridges", { kind: "bridge", accountId: "a", networkId: "signal" }],
  ] as const)("says that %s is hidden and stays where the person is", async (view, target) => {
    vi.mocked(toast).mockClear();
    homeStore.getState().applyHome(homeVm({ hiddenViews: [view] }));
    primaryViewStore.setState({ view: "settings" });
    renderHook(() => useNotifyNavigate());
    await waitFor(() => expect(registered).toBeTypeOf("function"));
    fire(target);
    expect(vi.mocked(toast).mock.calls.map(([said]) => said)).toEqual([hiddenViewSentence(view)]);
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(bridgeRelinkStore.getState().target).toBeNull();
  });

  it("lands cleanly over the River and routes through holdViewDoor when a room stands (E01-REQ-09)", async () => {
    const doorTargets: string[] = [];
    const release = holdViewDoor((go, view) => {
      doorTargets.push(view);
      go();
    });
    try {
      primaryViewStore.setState({ view: RIVER_VIEW });
      renderHook(() => useNotifyNavigate());
      await waitFor(() => expect(registered).toBeTypeOf("function"));

      fire({ kind: "none" });
      expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
      expect(doorTargets).toEqual([]);

      fire({
        kind: "message",
        accountId: "acct-1",
        roomId: "!room:example.org",
        eventId: "$ev:example.org",
      });
      expect(primaryViewStore.getState().view).toBe("inbox");
      expect(doorTargets).toEqual(["inbox"]);

      fire({ kind: "bridge", accountId: "acct-2", networkId: "signal" });
      expect(primaryViewStore.getState().view).toBe("bridges");
      expect(doorTargets).toEqual(["inbox", "bridges"]);
      expect(bridgeRelinkStore.getState().target).toEqual({
        accountId: "acct-2",
        networkId: "signal",
      });
    } finally {
      release();
    }
  });

  it("does not record bridgeRelinkStore when holdViewDoor vetoes leaving a standing room (R4)", async () => {
    let pendingCommit: (() => void) | null = null;
    const release = holdViewDoor((go) => {
      pendingCommit = go;
    });
    try {
      primaryViewStore.setState({ view: "notes" });
      renderHook(() => useNotifyNavigate());
      await waitFor(() => expect(registered).toBeTypeOf("function"));

      fire({ kind: "bridge", accountId: "acct-3", networkId: "whatsapp" });
      expect(primaryViewStore.getState().view).toBe("notes");
      expect(bridgeRelinkStore.getState().target).toBeNull();

      // Once approved, switches to bridges and records the relink target.
      (pendingCommit as (() => void) | null)?.();
      expect(primaryViewStore.getState().view).toBe("bridges");
      expect(bridgeRelinkStore.getState().target).toEqual({
        accountId: "acct-3",
        networkId: "whatsapp",
      });
    } finally {
      release();
    }
  });
});
