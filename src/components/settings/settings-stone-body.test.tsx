/**
 * SettingsStoneBody (all-in-river Epic 2, Story 2.1): renders real `SETTINGS_SECTIONS` controls
 * inline on the Settings stone with dark `.room-river` surface tokens, device notes, file-controlled
 * badges, live IPC persistence, and read-only update status for `Updates & about`.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DEVICE_NAME_SAVE, DEVICE_NAME_TITLE } from "@/components/settings/device-name-section";
import { SettingsStoneBody } from "@/components/settings/settings-stone-body";
import { DEVICE_FILE_TITLE, DEVICE_ONLY_TITLE } from "@/lib/settings-device-notes";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { configLayersStore } from "@/lib/stores/config-layers";
import { platformStore } from "@/lib/stores/platform";
import { updateStore } from "@/lib/stores/update";

const ipc = vi.hoisted(() => ({
  deviceNameGet: vi.fn(),
  deviceNameSet: vi.fn(),
  deviceNameReset: vi.fn(),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(() => Promise.resolve()),
  notifyGetPreviewEnabled: vi.fn(),
  notifySetPreviewEnabled: vi.fn(),
  dockBadgeModeGet: vi.fn(),
  dockBadgeModeSet: vi.fn(),
  launchAtLoginGet: vi.fn(),
  launchAtLoginSet: vi.fn(),
  menuBarPresenceGet: vi.fn(),
  menuBarPresenceSet: vi.fn(),
  daemonServiceGet: vi.fn(),
  uiStartViewGet: vi.fn(),
  uiStartFullscreenGet: vi.fn(),
  uiOpenFilesInWindowGet: vi.fn(),
  encryptionPosture: vi.fn(),
  honorRemoteDeletions: vi.fn(),
  incognitoGetGlobal: vi.fn(),
  undoSendWindow: vi.fn(),
  undoSendAgentWindow: vi.fn(),
  buildCommit: vi.fn(),
}));

const appApi = vi.hoisted(() => ({
  getVersion: vi.fn(),
}));

const updaterApi = vi.hoisted(() => ({
  check: vi.fn(() => Promise.resolve(null)),
}));

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...ipc,
}));

vi.mock("@tauri-apps/api/app", () => appApi);
vi.mock("@tauri-apps/plugin-updater", () => updaterApi);

beforeEach(() => {
  vi.clearAllMocks();
  capabilitiesStore.setState({
    capabilities: {
      ...DEFAULT_CAPABILITIES,
      trayIcon: true,
      launchAtLogin: true,
      inAppUpdater: true,
      recording: true,
      transcription: true,
      globalHotkey: true,
    },
    hydrated: true,
  });
  ipc.deviceNameGet.mockResolvedValue({
    name: "workstation",
    source: "system",
    system: "workstation",
    sentence: "From the system.",
  });
  ipc.deviceNameSet.mockImplementation(async (name: string) => ({
    name: name.trim(),
    source: "you",
    system: "workstation",
    sentence: "Set by you. The system calls this device workstation.",
  }));
  ipc.hqStatusSubscribe.mockResolvedValue("sub-1");
  ipc.notifyGetPreviewEnabled.mockResolvedValue(true);
  ipc.notifySetPreviewEnabled.mockResolvedValue(undefined);
  ipc.dockBadgeModeGet.mockResolvedValue("all");
  ipc.dockBadgeModeSet.mockResolvedValue(undefined);
  ipc.launchAtLoginGet.mockResolvedValue(false);
  ipc.menuBarPresenceGet.mockResolvedValue(false);
  ipc.daemonServiceGet.mockRejectedValue(new Error("unsupported"));
  ipc.uiStartViewGet.mockResolvedValue("journey");
  ipc.uiStartFullscreenGet.mockResolvedValue(true);
  ipc.uiOpenFilesInWindowGet.mockResolvedValue(false);
  ipc.encryptionPosture.mockResolvedValue(true);
  ipc.honorRemoteDeletions.mockResolvedValue(false);
  ipc.incognitoGetGlobal.mockResolvedValue(false);
  ipc.undoSendWindow.mockResolvedValue(5);
  ipc.undoSendAgentWindow.mockResolvedValue(0);
  ipc.buildCommit.mockResolvedValue("abc1234");
  appApi.getVersion.mockResolvedValue("0.14.4");
  updateStore.getState().reset();
});

afterEach(() => {
  cleanup();
  configLayersStore.setState({ layers: null, error: null });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  updateStore.getState().reset();
});

describe("SettingsStoneBody (all-in-river E02-REQ-02)", () => {
  it("applies dark + room-river surface tokens in Light mode and wires live Notifications & dock controls to IPC", async () => {
    document.documentElement.classList.remove("dark");
    configLayersStore.getState().applySnapshot({
      overrides: [
        {
          key: "notify.previews_enabled",
          source: "your settings file",
          path: "/etc/keeper/keeper.toml",
          tier: "userGlobal",
          folder: null,
        },
      ],
      faults: [],
      mainFolder: null,
      summary: "1 setting decided by a file.",
    });

    const { container } = render(<SettingsStoneBody bodyKey="notifications" />);
    const surface = container.querySelector<HTMLElement>(
      '[data-settings-stone-category="notifications"]',
    );
    expect(surface).toHaveClass("dark", "room-river", "settings-stone-body");

    // File-controlled badge renders on the stone just as in the Settings room.
    expect(screen.getByRole("note", { name: /notify\.previews_enabled/ })).toBeInTheDocument();

    // Toggling the dock badge mode calls the exact same IPC command as the Settings room.
    const mentionsRadio = await screen.findByRole("radio", { name: "Mentions only" });
    await waitFor(() => expect(mentionsRadio).toBeEnabled());
    fireEvent.click(mentionsRadio);
    expect(ipc.dockBadgeModeSet).toHaveBeenCalledWith("mentions");

    // Device notes for rendered stone sections stay visible on the stone.
    expect(screen.getByText(DEVICE_ONLY_TITLE)).toBeInTheDocument();
  });

  it("renders DeviceNameSection for Account & device with live save IPC and omits room-only account sections", async () => {
    render(<SettingsStoneBody bodyKey="account" />);
    const input = await screen.findByRole("textbox", { name: DEVICE_NAME_TITLE });
    expect(input).toHaveValue("workstation");

    // Room-only Account & device sections (`account`, `encryption`, `setup`) are not mounted on the stone.
    expect(document.querySelector('[data-settings-section="device-name"]')).not.toBeNull();
    expect(document.querySelector('[data-settings-section="account"]')).toBeNull();
    expect(document.querySelector('[data-settings-section="encryption"]')).toBeNull();
    expect(document.querySelector('[data-settings-section="setup"]')).toBeNull();

    fireEvent.change(input, { target: { value: "atlas-desk" } });
    fireEvent.click(screen.getByRole("button", { name: DEVICE_NAME_SAVE }));
    await waitFor(() => expect(ipc.deviceNameSet).toHaveBeenCalledWith("atlas-desk"));
    expect(screen.getByText(DEVICE_FILE_TITLE)).toBeInTheDocument();
  });

  it("renders Privacy & storage stone sections without Diagnostics & studies", async () => {
    render(<SettingsStoneBody bodyKey="privacy" />);
    expect(document.querySelector('[data-settings-section="privacy"]')).not.toBeNull();
    expect(document.querySelector('[data-settings-section="storage"]')).not.toBeNull();
    expect(document.querySelector('[data-settings-section="diagnostics"]')).toBeNull();
    expect(await screen.findByText("Matrix stores are passphrase-encrypted.")).toBeInTheDocument();
  });

  it("renders read-only version and update status for Updates & about without triggering updater mutations", async () => {
    updateStore.getState().setPhase({ kind: "available", version: "0.15.0" });
    render(<SettingsStoneBody bodyKey="about" />);

    expect(await screen.findByText("0.14.4")).toBeInTheDocument();
    expect(screen.getByText("abc1234")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Update 0.15.0 available.");
    // Strictly read-only on the stone: no Check / Download / Restart buttons and no updater check call.
    expect(screen.queryByRole("button", { name: /Check for updates/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Download and install/i })).toBeNull();
    expect(updaterApi.check).not.toHaveBeenCalled();
  });

  it("returns null for room-only categories without a stone summary", () => {
    const { container } = render(<SettingsStoneBody bodyKey="sync" />);
    expect(container).toBeEmptyDOMElement();
  });
});
