/**
 * The switches of notifications on their stone (graph-modules E05-REQ-04): each with whose value it is, written
 * where Settings reads it, and refused by a sentence.
 */
import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  notifyGetPreviewEnabled: vi.fn(),
  notifySetPreviewEnabled: vi.fn(),
  dockBadgeModeGet: vi.fn(),
  dockBadgeModeSet: vi.fn(),
  configLayers: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import {
  type ConfigLayersVm,
  configLayers,
  dockBadgeModeGet,
  notifyGetPreviewEnabled,
  notifySetPreviewEnabled,
} from "@/lib/ipc/client";
import { configLayersStore } from "@/lib/stores/config-layers";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { type NodeSettings, offerSettings, settingsStore } from "./module-settings";
import { NotificationsSettings, notificationSettings } from "./notifications-settings";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "./requested-place";

const FILE = "your settings file, for every machine and folder";
const layers = (...keys: string[]): ConfigLayersVm => ({
  overrides: keys.map((key) => ({
    key,
    tier: "userGlobal",
    path: "/home/ada/.keeper/keeper.toml",
    folder: null,
    source: FILE,
  })),
  faults: [],
  mainFolder: null,
  summary: "",
});
const said = () => settingsStore.getState().notifications as NodeSettings;
const previews = () => said().settings?.find(({ id }) => id === "previews");
const open = async () => {
  offerSettings(["notifications"]);
  settingsStore.setState({ notifications: "asked" });
  const view = render(<NotificationsSettings settings={[]} />);
  await vi.waitFor(() => expect(said()).not.toBe("asked"));
  return view;
};
const turn = async (on: boolean) => {
  const control = previews()?.control;
  if (control?.kind !== "switch") throw new Error("previews are no switch");
  let answer: string | null = null;
  await act(async () => {
    answer = await control.turn(on);
  });
  return answer;
};

beforeEach(() => {
  vi.mocked(notifyGetPreviewEnabled).mockReset().mockResolvedValue(true);
  vi.mocked(notifySetPreviewEnabled).mockReset().mockResolvedValue(undefined);
  vi.mocked(dockBadgeModeGet).mockReset().mockResolvedValue("all");
  vi.mocked(configLayers).mockReset().mockResolvedValue(layers());
  configLayersStore.setState({ layers: null, error: null });
});
afterEach(() => offerSettings([]));

describe("the settings of notifications", () => {
  it("are the switch of Settings, with whose value it is, and a change is kept there", async () => {
    await open();
    expect(previews()).toMatchObject({ value: "On", layer: "keeper's own", off: null });
    // A computer's dock is not among them, as in Settings.
    expect(said().settings).toHaveLength(1);
    expect(dockBadgeModeGet).not.toHaveBeenCalled();
    expect(await turn(false)).toBeNull();
    expect(notifySetPreviewEnabled).toHaveBeenCalledWith(false);
    expect(previews()).toMatchObject({ value: "Off", layer: "this device" });
  });

  it("answer a refusal, and the old value stands", async () => {
    vi.mocked(notifySetPreviewEnabled).mockRejectedValue({
      code: "internal",
      message: "The settings are locked.",
      accountId: null,
      retriable: false,
    });
    await open();
    expect(await turn(false)).toBe("The settings are locked.");
    expect(previews()?.value).toBe("On");
  });

  it("are off where a file decides them, and not known where that could not be read", async () => {
    vi.mocked(configLayers).mockResolvedValue(layers("notify.previews_enabled"));
    const { unmount } = await open();
    expect(previews()).toMatchObject({
      layer: FILE,
      off: "It is set there, so it cannot be changed here.",
    });
    unmount();
    configLayersStore.setState({ layers: null, error: null });
    vi.mocked(configLayers).mockRejectedValue(new Error("no answer"));
    vi.mocked(notifyGetPreviewEnabled).mockRejectedValue(new Error("no answer"));
    await open();
    expect(said().settings).toEqual([]);
    expect(said().note).toContain("Whether previews are shown could not be read.");
    expect(said().note).toContain("could not read where your settings come from");
  });

  it("have the badge on a phone, and lead to the rest in Settings", () => {
    resetRequestedPlaceForTest();
    settingsUiStore.getState().clearReveal();
    const put = { previews: vi.fn(), badge: vi.fn(async () => null) };
    const files = { ...configLayersStore.getState(), layers: layers() };
    const { settings, links } = notificationSettings({
      previews: false,
      badge: "mentions",
      files,
      everywhere: true,
      put,
    });
    expect(settings?.map(({ value, layer }) => [value, layer])).toEqual([
      ["Off", "all your devices"],
      ["Mentions only", "all your devices"],
    ]);
    const control = settings?.[1].control;
    if (control?.kind !== "choice") throw new Error("the badge is no choice");
    void control.choose("off");
    expect(put.badge).toHaveBeenCalledWith("off");
    const { target } = links[0];
    if (target.to !== "elsewhere") throw new Error("Settings is not on the map");

    // On desktop River, Notifications opens on the Settings stone.
    act(() => target.run());
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedPlaceStore.getState().placeId).toBe("settings");
    expect(settingsUiStore.getState().reveal).toBeNull();

    // On a phone, it falls back cleanly to the Settings pane.
    const previousPlatform = platformStore.getState();
    try {
      platformStore.setState({
        disclosure: { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" },
      });
      primaryViewStore.setState({ view: "inbox" });
      act(() => target.run());
      expect(primaryViewStore.getState().view).toBe("settings");
      expect(settingsUiStore.getState().reveal?.section).toBe("notifications");
    } finally {
      platformStore.setState(previousPlatform);
      resetRequestedPlaceForTest();
    }
  });
});
