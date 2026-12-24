/**
 * Whether this device sends its log, on the Logs stone (E05-REQ-04): the switch of Settings › About, with whose
 * value it is, written where that reads it.
 */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const kept = vi.hoisted(() => ({ daily: true }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  // One value, as Rust keeps it: what the stone writes is what Settings reads.
  logUploadGet: vi.fn(async () => kept.daily),
  logUploadSet: vi.fn(async (on: boolean) => {
    kept.daily = on;
    return on;
  }),
  configLayers: vi.fn(),
  hqDomainsSubscribe: vi.fn(async () => "domains"),
  hqDomainsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { AboutSection } from "@/components/settings/about-section";
import { LOG_UPLOAD_KEY, LOG_UPLOAD_LABEL } from "@/lib/device-log";
import { type ConfigLayersVm, configLayers, logUploadGet, logUploadSet } from "@/lib/ipc/client";
import { configLayersStore } from "@/lib/stores/config-layers";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { LogsSettings, logSettings } from "./logs-settings";
import { type NodeSettings, offerSettings, settingsStore } from "./module-settings";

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
const said = () => settingsStore.getState().logs as NodeSettings;
const daily = () => said().settings?.find(({ id }) => id === "daily");
const open = async () => {
  offerSettings(["logs"]);
  settingsStore.setState({ logs: "asked" });
  const view = render(<LogsSettings settings={[]} />);
  await vi.waitFor(() => expect(said()).not.toBe("asked"));
  return view;
};
const turn = async (on: boolean) => {
  const control = daily()?.control;
  if (control?.kind !== "switch") throw new Error("it is no switch");
  let answer: string | null = null;
  await act(async () => {
    answer = await control.turn(on);
  });
  return answer;
};

beforeEach(() => {
  kept.daily = true;
  vi.mocked(configLayers).mockReset().mockResolvedValue(layers());
  configLayersStore.setState({ layers: null, error: null });
});
afterEach(() => offerSettings([]));

describe("the setting of the logs", () => {
  it("is the switch of Settings with its layer, and Settings says the same (E05-REQ-04)", async () => {
    await open();
    expect(daily()).toMatchObject({ label: LOG_UPLOAD_LABEL, value: "On", layer: "keeper's own" });
    expect(await turn(false)).toBeNull();
    expect(daily()).toMatchObject({ value: "Off", layer: "this device", off: null });

    render(<AboutSection open />);
    const inSettings = await screen.findByRole("switch", { name: LOG_UPLOAD_LABEL });
    await vi.waitFor(() => expect(inSettings).toBeEnabled());
    expect(inSettings).not.toBeChecked();
  });

  it("answers a refusal, and the old value stands", async () => {
    await open();
    vi.mocked(logUploadSet).mockRejectedValueOnce({
      code: "internal",
      message: "The settings are locked.",
      accountId: null,
      retriable: false,
    });
    expect(await turn(false)).toBe("The settings are locked.");
    expect(daily()?.value).toBe("On");
  });

  it("is off where a file decides it, and not known where it could not be read", async () => {
    vi.mocked(configLayers).mockResolvedValue(layers(LOG_UPLOAD_KEY));
    const { unmount } = await open();
    expect(daily()).toMatchObject({
      layer: FILE,
      off: "It is set there, so it cannot be changed here.",
    });
    unmount();
    vi.mocked(logUploadGet).mockRejectedValueOnce(new Error("no answer"));
    await open();
    expect(said().settings).toEqual([]);
    expect(said().note).toBe("Whether the log is sent daily could not be read.");
  });

  it("goes with the account to every device, and leads to About", () => {
    const files = { ...configLayersStore.getState(), layers: layers() };
    const turn = async () => null;
    const { settings, links } = logSettings({ daily: false, files, everywhere: true, turn });
    expect(settings?.[0]).toMatchObject({ value: "Off", layer: "all your devices" });
    const { target } = links[0];
    if (target.to !== "elsewhere") throw new Error("Settings is not on the map");
    act(() => target.run());
    expect(settingsUiStore.getState().reveal?.section).toBe("about");
  });
});
