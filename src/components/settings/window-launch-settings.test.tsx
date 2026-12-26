import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WindowLaunchSettings } from "@/components/settings/window-launch-settings";
import { SETTINGS_SECTIONS } from "@/lib/contributions/settings";
import type { StartView } from "@/lib/ipc/client";
import { configLayersStore } from "@/lib/stores/config-layers";
import { openFilesPrefStore, resetOpenFilesPrefForTest } from "@/lib/stores/open-files-pref";
import { platformStore } from "@/lib/stores/platform";

const startViewGet = vi.hoisted(() => vi.fn<() => Promise<StartView>>());
const startViewSet = vi.hoisted(() => vi.fn<(view: StartView) => Promise<void>>());
const startFullscreenGet = vi.hoisted(() => vi.fn<() => Promise<boolean>>());
const startFullscreenSet = vi.hoisted(() => vi.fn<(enabled: boolean) => Promise<void>>());
const openInWindowGet = vi.hoisted(() => vi.fn<() => Promise<boolean>>());
const openInWindowSet = vi.hoisted(() => vi.fn<(inWindow: boolean) => Promise<void>>());

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  uiStartViewGet: startViewGet,
  uiStartViewSet: startViewSet,
  uiStartFullscreenGet: startFullscreenGet,
  uiStartFullscreenSet: startFullscreenSet,
  uiOpenFilesInWindowGet: openInWindowGet,
  uiOpenFilesInWindowSet: openInWindowSet,
}));

beforeEach(() => {
  resetOpenFilesPrefForTest();
  configLayersStore.setState({ layers: null, error: null });
  startViewGet.mockReset().mockResolvedValue("journey");
  startViewSet.mockReset().mockResolvedValue(undefined);
  startFullscreenGet.mockReset().mockResolvedValue(true);
  startFullscreenSet.mockReset().mockResolvedValue(undefined);
  openInWindowGet.mockReset().mockResolvedValue(false);
  openInWindowSet.mockReset().mockResolvedValue(undefined);
});

describe("WindowLaunchSettings (C1-REQ-08, C1-REQ-12)", () => {
  it("loads defaults and persists start view, start full screen, and open-files-in-window", async () => {
    render(<WindowLaunchSettings open />);

    const riverRadio = await screen.findByRole("radio", { name: "River" });
    await waitFor(() => expect(riverRadio).toBeChecked());
    const fullscreenSwitch = screen.getByRole("switch", { name: "Start full screen" });
    await waitFor(() => expect(fullscreenSwitch).toBeChecked());
    const windowSwitch = screen.getByRole("switch", { name: "Open files in a separate window" });
    await waitFor(() => expect(windowSwitch).not.toBeChecked());

    fireEvent.click(screen.getByRole("radio", { name: "Chats" }));
    await waitFor(() => expect(startViewSet).toHaveBeenCalledWith("inbox"));

    fireEvent.click(fullscreenSwitch);
    await waitFor(() => expect(startFullscreenSet).toHaveBeenCalledWith(false));

    fireEvent.click(windowSwitch);
    await waitFor(() => expect(openInWindowSet).toHaveBeenCalledWith(true));
    expect(openFilesPrefStore.getState().openInWindow).toBe(true);
  });

  it("reverts open-files-in-window and its store mirror when persistence fails", async () => {
    openInWindowSet.mockRejectedValue(new Error("disk full"));
    render(<WindowLaunchSettings open />);

    const windowSwitch = screen.getByRole("switch", { name: "Open files in a separate window" });
    await waitFor(() => expect(windowSwitch).toBeEnabled());

    fireEvent.click(windowSwitch);
    await waitFor(() => expect(openInWindowSet).toHaveBeenCalledWith(true));
    await waitFor(() => expect(windowSwitch).not.toBeChecked());
    expect(openFilesPrefStore.getState().openInWindow).toBe(false);
  });

  it("shows River when a stored legacy start view names the retired sessions board (C2-REQ-16)", async () => {
    startViewGet.mockResolvedValue("sessions" as unknown as StartView);
    render(<WindowLaunchSettings open />);

    const riverRadio = await screen.findByRole("radio", { name: "River" });
    await waitFor(() => expect(riverRadio).toBeChecked());
  });

  it("names settings/keeper.toml and offers no change when the drive file decides a launch setting (E04-REQ-17)", async () => {
    configLayersStore.setState({
      layers: {
        overrides: [
          {
            key: "ui.start_fullscreen",
            tier: "driveShared",
            path: "alpha/settings/keeper.toml",
            folder: "alpha",
            source:
              "settings/keeper.toml on your drive, for every device (applies at the next start)",
          },
        ],
        faults: [],
        mainFolder: null,
        summary: "1 setting is set by a file.",
      },
      error: null,
    });
    render(<WindowLaunchSettings open />);

    const fullscreenSwitch = screen.getByRole("switch", { name: "Start full screen" });
    const windowSwitch = screen.getByRole("switch", { name: "Open files in a separate window" });
    await waitFor(() => expect(windowSwitch).toBeEnabled());
    expect(fullscreenSwitch).toBeDisabled();
    const badge = screen.getByText("Set by settings/keeper.toml");
    expect(badge.getAttribute("aria-label")).toContain("alpha/settings/keeper.toml");
    expect(badge.getAttribute("aria-label")).toContain("applies at the next start");
  });
});

describe("the start view on a tablet (D-116)", () => {
  const draw = (tablet: boolean) => {
    platformStore.setState({ tablet });
    const scope = {
      open: true,
      onOpenChange: () => {},
      deviceRevision: 0,
      deviceRenamed: () => {},
    };
    return render(SETTINGS_SECTIONS.notifications?.render(scope));
  };
  afterEach(() => platformStore.setState({ tablet: false }));

  it("is chosen among Notifications, without a computer's windows, and on no phone", async () => {
    const { unmount } = draw(true);
    const river = await screen.findByRole("radio", { name: "River" });
    await waitFor(() => expect(river).toBeChecked());
    expect(screen.queryByRole("switch", { name: "Start full screen" })).toBeNull();
    fireEvent.click(screen.getByRole("radio", { name: "Chats" }));
    await waitFor(() => expect(startViewSet).toHaveBeenCalledWith("inbox"));
    unmount();
    draw(false);
    expect(screen.queryByRole("radiogroup", { name: "Start view" })).toBeNull();
  });
});
