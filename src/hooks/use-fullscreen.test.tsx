import { fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SidebarPane } from "@/components/layout/sidebar-pane";
import { TooltipProvider } from "@/components/ui/tooltip";
import { useFullscreenControl } from "@/hooks/use-fullscreen";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { fullscreenStore } from "@/lib/stores/fullscreen";

const getFullscreen = vi.hoisted(() => vi.fn<() => Promise<boolean>>());
const setFullscreen = vi.hoisted(() => vi.fn<(fullscreen: boolean) => Promise<boolean>>());

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  windowFullscreenGet: getFullscreen,
  windowFullscreenSet: setFullscreen,
}));

beforeEach(() => {
  getFullscreen.mockReset().mockResolvedValue(true);
  setFullscreen.mockReset().mockImplementation(async (next) => next);
  fullscreenStore.getState().setFullscreen(false);
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
    hydrated: true,
  });
});

afterEach(() => {
  fullscreenStore.getState().setFullscreen(false);
});

describe("full-screen exit control and shortcut (C1-REQ-09)", () => {
  it("syncs full-screen state on mount and leaves full screen on F11 and Ctrl+Cmd+F, never Escape", async () => {
    renderHook(() => useFullscreenControl(true));
    await waitFor(() => expect(fullscreenStore.getState().fullscreen).toBe(true));

    // Escape must not exit full screen (it belongs to dialogs, search, and the file view).
    fireEvent.keyDown(window, { key: "Escape" });
    expect(setFullscreen).not.toHaveBeenCalled();

    // F11 exits full screen.
    fireEvent.keyDown(window, { key: "F11" });
    await waitFor(() => expect(setFullscreen).toHaveBeenCalledWith(false));
    await waitFor(() => expect(fullscreenStore.getState().fullscreen).toBe(false));

    // Ctrl+Cmd+F enters, then leaves full screen.
    fireEvent.keyDown(window, { key: "f", ctrlKey: true, metaKey: true });
    await waitFor(() => expect(setFullscreen).toHaveBeenLastCalledWith(true));
    await waitFor(() => expect(fullscreenStore.getState().fullscreen).toBe(true));

    fireEvent.keyDown(window, { key: "f", ctrlKey: true, metaKey: true });
    await waitFor(() => expect(setFullscreen).toHaveBeenLastCalledWith(false));
    await waitFor(() => expect(fullscreenStore.getState().fullscreen).toBe(false));
  });

  it("shows a visible Exit full screen control in the sidebar while full screen and hides it on leave", async () => {
    fullscreenStore.getState().setFullscreen(true);
    const { rerender } = render(
      <TooltipProvider>
        <SidebarPane collapsed={false} onToggleFold={() => {}} />
      </TooltipProvider>,
    );

    const exitBtn = screen.getByRole("button", { name: "Exit full screen" });
    expect(exitBtn).toBeInTheDocument();

    fireEvent.click(exitBtn);
    await waitFor(() => expect(setFullscreen).toHaveBeenCalledWith(false));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Exit full screen" })).toBeNull(),
    );

    // Also accessible when the sidebar rail is collapsed.
    fullscreenStore.getState().setFullscreen(true);
    rerender(
      <TooltipProvider>
        <SidebarPane collapsed={true} onToggleFold={() => {}} />
      </TooltipProvider>,
    );
    expect(screen.getByRole("button", { name: "Exit full screen" })).toBeInTheDocument();
  });

  it("does not query or bind shortcuts when disabled (phone tier)", () => {
    renderHook(() => useFullscreenControl(false));
    expect(getFullscreen).not.toHaveBeenCalled();
    fireEvent.keyDown(window, { key: "F11" });
    expect(setFullscreen).not.toHaveBeenCalled();
  });
});
