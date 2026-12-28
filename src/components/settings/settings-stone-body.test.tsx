/**
 * SettingsStoneBody (all-in-river Epic 2, Story 2.1): renders real `SETTINGS_SECTIONS` controls
 * inline on the Settings stone with dark `.room-river` surface tokens, automatic `configLayersStore`
 * hydration/subscription, device notes, file-controlled badges, live IPC persistence, and read-only
 * update status for `Updates & about`.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HOME_FAULTS_HEADING, HOME_RIVER_NOTE } from "@/components/home/home-choices";
import { selfRestartNote } from "@/components/settings/about-section";
import { DEVICE_NAME_SAVE, DEVICE_NAME_TITLE } from "@/components/settings/device-name-section";
import { SettingsStoneBody } from "@/components/settings/settings-stone-body";
import type { HomeVm } from "@/lib/ipc/client";
import { DEVICE_ONLY_TITLE } from "@/lib/settings-device-notes";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { configLayersStore } from "@/lib/stores/config-layers";
import { defaultAgentStore } from "@/lib/stores/default-agent";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { settingsStoneStore } from "@/lib/stores/settings-stone";
import { updateStore } from "@/lib/stores/update";
import { voiceStore } from "@/lib/stores/voice";
import { homeChoices, homeVm, noOrganisation } from "@/test/home-vm";

const ipc = vi.hoisted(() => ({
  agentsDefaultGet: vi.fn(),
  configLayers: vi.fn(),
  autoUpdateGet: vi.fn(),
  voiceAvailability: vi.fn(),
  voiceWakeGet: vi.fn(),
  voiceWatch: vi.fn(),
  voiceUnwatch: vi.fn(),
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
  homeChoose: vi.fn(),
}));

const configLayerEvents = vi.hoisted(() => ({
  unlisten: vi.fn(),
  listenConfigLayersChanged: vi.fn(),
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

vi.mock("@/lib/ipc/config-layers-events", () => ({
  listenConfigLayersChanged: configLayerEvents.listenConfigLayersChanged,
}));

vi.mock("@tauri-apps/api/app", () => appApi);
vi.mock("@tauri-apps/plugin-updater", () => updaterApi);

beforeEach(() => {
  vi.clearAllMocks();
  configLayersStore.setState({ layers: null, error: null });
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
  ipc.agentsDefaultGet.mockResolvedValue({
    defaultAgent: null,
    reason: null,
    choices: [],
    chooser: false,
    fileSet: null,
  });
  ipc.voiceAvailability.mockResolvedValue({
    kind: "unsupported",
    message: "Voice is not supported on this device.",
  });
  ipc.voiceWakeGet.mockRejectedValue(new Error("unsupported"));
  ipc.voiceWatch.mockResolvedValue(1);
  ipc.voiceUnwatch.mockResolvedValue(undefined);
  ipc.configLayers.mockResolvedValue({
    overrides: [],
    faults: [],
    mainFolder: null,
    summary: "No settings are decided by a file.",
  });
  configLayerEvents.listenConfigLayersChanged.mockResolvedValue(configLayerEvents.unlisten);
  ipc.autoUpdateGet.mockResolvedValue({
    supported: true,
    enabled: false,
    firstCheckDelayMs: 120_000,
    checkIntervalMs: 21_600_000,
    retryDelayMs: 1_800_000,
    restartCheckIntervalMs: 60_000,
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
  settingsStoneStore.getState().reset();
  configLayersStore.setState({ layers: null, error: null });
  defaultAgentStore.setState({
    vm: null,
    readError: null,
    saveError: null,
    saving: false,
    navRestore: "pending",
    chooserOpen: false,
  });
  platformStore.setState({ desktop: null, disclosure: null, tablet: false });
  updateStore.getState().reset();
  voiceStore.setState({ state: null, unavailable: undefined, wake: null });
});

describe("the choices of Home on the Settings stone (all-in-river E02-REQ-08)", () => {
  const NOTES: HomeVm["features"][number] = {
    id: "notes",
    title: "Notes",
    stage: "latest",
    shown: true,
    locked: false,
    from: { kind: "organisation", domain: "makidrive" },
  };
  const allowed = { allowed: true, reason: null, status: null };
  const organised = (parts: Partial<HomeVm> = {}) =>
    homeVm({
      features: [NOTES],
      choices: homeChoices({ channels: allowed, features: allowed }),
      ...parts,
    });

  beforeEach(() =>
    ipc.homeChoose.mockResolvedValue({ accepted: true, sentence: null, file: null }),
  );
  afterEach(() => homeStore.getState().reset());

  it("shows and changes them as Home does, for all devices and for this one", async () => {
    homeStore.getState().applyHome(
      organised({
        faults: [{ domain: "makidrive", key: "k", sentence: "The list could not be read." }],
      }),
    );
    const { container } = render(<SettingsStoneBody bodyKey="home" />);
    expect(container.querySelector('[data-settings-stone-category="home"]')).toHaveClass(
      "dark",
      "room-river",
    );
    expect(screen.getByRole("region", { name: HOME_FAULTS_HEADING })).toHaveTextContent(
      "The list could not be read.",
    );
    // Under the stone's own name, which is a heading of level 3.
    expect(screen.getAllByRole("heading").map(({ tagName }) => tagName)).toEqual([
      "H4",
      "H4",
      "H5",
    ]);

    fireEvent.change(screen.getByRole("combobox", { name: "Channel" }), {
      target: { value: "nightly" },
    });
    expect(ipc.homeChoose).toHaveBeenLastCalledWith({
      kind: "channel",
      scope: "all",
      channel: "nightly",
    });
    fireEvent.click(screen.getByRole("radio", { name: "This device" }));
    fireEvent.change(screen.getByRole("combobox", { name: "Notes" }), { target: { value: "off" } });
    expect(ipc.homeChoose).toHaveBeenLastCalledWith({
      kind: "feature",
      feature: "notes",
      scope: "device",
      stage: "off",
    });

    // What Rust answers is drawn at once: the feature is hidden here, and says where that was set.
    act(() =>
      homeStore.getState().applyHome(
        organised({
          hiddenViews: ["notes"],
          features: [
            { ...NOTES, stage: "off", shown: false, from: { kind: "device", domain: null } },
          ],
        }),
      ),
    );
    expect(screen.getByRole("combobox", { name: "Notes" })).toHaveValue("off");
    expect(screen.getByText("Set for this device")).toBeInTheDocument();
  });

  it("says that hiding River closes the map, and only of a River that may be hidden", () => {
    const river = { ...NOTES, id: "river", title: "River" };
    homeStore.getState().applyHome(organised({ features: [NOTES, river] }));
    render(<SettingsStoneBody bodyKey="home" />);
    expect(screen.getByText(HOME_RIVER_NOTE).closest("li")).toHaveTextContent("River");
    act(() =>
      homeStore.getState().applyHome(organised({ features: [NOTES, { ...river, locked: true }] })),
    );
    expect(screen.queryByText(HOME_RIVER_NOTE)).toBeNull();
  });

  it("keeps the focus in the row when Reset goes", () => {
    homeStore.getState().applyHome(
      organised({
        choices: homeChoices({
          channels: allowed,
          features: allowed,
          featureOwn: [{ id: "notes", all: "off", device: null }],
        }),
      }),
    );
    render(<SettingsStoneBody bodyKey="home" />);
    fireEvent.click(screen.getByRole("button", { name: "Reset Notes" }));
    expect(ipc.homeChoose).toHaveBeenLastCalledWith({
      kind: "feature",
      feature: "notes",
      scope: "all",
      stage: null,
    });
    expect(screen.getByRole("combobox", { name: "Notes" })).toHaveFocus();
  });

  it("says why a choice was refused", async () => {
    ipc.homeChoose.mockResolvedValue({
      accepted: false,
      sentence: "Not while offline.",
      file: null,
    });
    homeStore.getState().applyHome(organised());
    render(<SettingsStoneBody bodyKey="home" />);
    fireEvent.change(screen.getByRole("combobox", { name: "Notes" }), { target: { value: "off" } });
    expect(await screen.findByRole("alert")).toHaveTextContent("Not while offline.");
  });

  it("draws nothing for a device in no organisation (INV-3)", () => {
    homeStore.getState().applyHome(noOrganisation());
    expect(render(<SettingsStoneBody bodyKey="home" />).container).toBeEmptyDOMElement();
  });
});

describe("SettingsStoneBody (all-in-river E02-REQ-02)", () => {
  it("hydrates and subscribes configLayersStore automatically on mount without seeding applySnapshot", async () => {
    document.documentElement.classList.remove("dark");
    ipc.agentsDefaultGet.mockResolvedValue({
      defaultAgent: null,
      reason: null,
      choices: [],
      chooser: false,
      fileSet: null,
    });
    ipc.voiceAvailability.mockResolvedValue({
      kind: "unsupported",
      message: "Voice is not supported on this device.",
    });
    ipc.voiceWakeGet.mockRejectedValue(new Error("unsupported"));
    ipc.voiceWatch.mockResolvedValue(1);
    ipc.voiceUnwatch.mockResolvedValue(undefined);
    ipc.configLayers.mockResolvedValue({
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

    const { container, unmount } = render(<SettingsStoneBody bodyKey="notifications" />);
    const surface = container.querySelector<HTMLElement>(
      '[data-settings-stone-category="notifications"]',
    );
    expect(surface).toHaveClass("dark", "room-river", "settings-stone-body");

    // configLayers() is fetched on mount and populates FileControlled badges automatically.
    await waitFor(() => expect(ipc.configLayers).toHaveBeenCalledTimes(1));
    expect(
      await screen.findByRole("note", { name: /notify\.previews_enabled/ }),
    ).toBeInTheDocument();
    expect(configLayerEvents.listenConfigLayersChanged).toHaveBeenCalledTimes(1);

    // First visible stone section carries data-first-visible so its leading hairline is stripped.
    expect(container.querySelector('[data-settings-section="notifications"]')).toHaveAttribute(
      "data-first-visible",
      "",
    );

    // Toggling the dock badge mode calls the exact same IPC command as the Settings room.
    const mentionsRadio = await screen.findByRole("radio", { name: "Mentions only" });
    await waitFor(() => expect(mentionsRadio).toBeEnabled());
    fireEvent.click(mentionsRadio);
    expect(ipc.dockBadgeModeSet).toHaveBeenCalledWith("mentions");

    // Device notes for rendered stone sections stay visible on the stone.
    expect(screen.getByText(DEVICE_ONLY_TITLE)).toBeInTheDocument();

    // Unmounting cleans up the config-layers change subscription.
    unmount();
    expect(configLayerEvents.unlisten).toHaveBeenCalledTimes(1);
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
    expect(screen.getByText(DEVICE_ONLY_TITLE)).toBeInTheDocument();
  });

  it("renders Privacy & storage stone sections without Diagnostics & studies", async () => {
    render(<SettingsStoneBody bodyKey="privacy" />);
    expect(document.querySelector('[data-settings-section="privacy"]')).not.toBeNull();
    expect(document.querySelector('[data-settings-section="storage"]')).not.toBeNull();
    expect(document.querySelector('[data-settings-section="diagnostics"]')).toBeNull();
    expect(await screen.findByText("Matrix stores are passphrase-encrypted.")).toBeInTheDocument();
  });

  it("renders read-only version and update status for Updates & about and gates selfRestartNote on autoUpdateGet().enabled", async () => {
    updateStore.getState().setPhase({
      kind: "installedNeedsRestart",
      version: "0.15.0",
      atMs: 1_000,
    });
    const { unmount } = render(<SettingsStoneBody bodyKey="about" />);

    expect(await screen.findByText("0.14.4")).toBeInTheDocument();
    expect(screen.getByText("abc1234")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent(
      "Update 0.15.0 installed. Restart keeper to finish.",
    );
    await waitFor(() => expect(ipc.autoUpdateGet).toHaveBeenCalledTimes(1));
    // autoUpdateGet returned enabled: false, so selfRestartNote must NOT appear.
    expect(screen.queryByText(selfRestartNote(null))).toBeNull();
    // Strictly read-only on the stone: no Check / Download / Restart buttons and no updater check call.
    expect(screen.queryByRole("button", { name: /Check for updates/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /Download and install/i })).toBeNull();
    expect(updaterApi.check).not.toHaveBeenCalled();

    unmount();

    // When autoUpdateGet returns enabled: true, selfRestartNote IS shown.
    ipc.autoUpdateGet.mockResolvedValue({
      supported: true,
      enabled: true,
      firstCheckDelayMs: 120_000,
      checkIntervalMs: 21_600_000,
      retryDelayMs: 1_800_000,
      restartCheckIntervalMs: 60_000,
    });
    render(<SettingsStoneBody bodyKey="about" />);
    expect(await screen.findByText(selfRestartNote(null))).toBeInTheDocument();
  });

  it("collapses its wrapper when every stone section renders empty and marks the first visible section otherwise", async () => {
    const { container, unmount } = render(<SettingsStoneBody bodyKey="agents" />);
    const root = container.querySelector<HTMLElement>('[data-settings-stone-category="agents"]');
    const sections = container.querySelector<HTMLElement>(".settings-stone-sections");
    await waitFor(() => {
      expect(root).toHaveAttribute("hidden");
      expect(root).toHaveClass("hidden");
      expect(sections).toHaveAttribute("hidden");
      expect(sections).toHaveClass("hidden");
    });

    unmount();
    voiceStore.setState({ state: null, unavailable: undefined, wake: null });

    // When `default-agent` renders empty but `voice` renders, `voice` becomes the first visible section.
    ipc.voiceAvailability.mockResolvedValue({
      kind: "noMicrophone",
      message: "No microphone found.",
    });
    const rendered = render(<SettingsStoneBody bodyKey="agents" />);
    await waitFor(() => {
      expect(rendered.container.querySelector('[data-settings-section="voice"]')).toHaveAttribute(
        "data-first-visible",
        "",
      );
    });
    expect(
      rendered.container.querySelector('[data-settings-section="default-agent"]'),
    ).not.toHaveAttribute("data-first-visible");
    expect(
      rendered.container.querySelector('[data-settings-stone-category="agents"]'),
    ).not.toHaveAttribute("hidden");
  });

  it("returns null for room-only categories without a stone summary", () => {
    const { container } = render(<SettingsStoneBody bodyKey="sync" />);
    expect(container).toBeEmptyDOMElement();
  });
});

describe("SettingsStoneBody section scroll & focus (all-in-river E02-REQ-05)", () => {
  it("scrolls the targeted stone section into view and focuses its heading under StrictMode, surviving competing focusRiver focus", async () => {
    const decoy = document.createElement("h3");
    decoy.tabIndex = -1;
    decoy.dataset.focusHome = "";
    document.body.append(decoy);

    try {
      settingsStoneStore.getState().openSection("account", "device-name");
      const { container } = render(
        <StrictMode>
          <SettingsStoneBody bodyKey="account" />
        </StrictMode>,
      );

      // Simulate `view.focusRiver("place")` synchronously stealing focus to `[data-focus-home]`
      // right after commit (before our `requestAnimationFrame` focus runs).
      decoy.focus();
      expect(decoy).toHaveFocus();

      const section = container.querySelector<HTMLElement>('[data-settings-section="device-name"]');
      expect(section).not.toBeNull();

      await waitFor(() => {
        const heading = section?.querySelector<HTMLElement>("h1, h2, h3, h4, h5, h6");
        expect(heading).not.toBeNull();
        expect(heading).toHaveFocus();
      });
      const heading = section?.querySelector<HTMLElement>("h1, h2, h3, h4, h5, h6");
      expect(heading).toHaveAttribute("tabindex", "-1");
      expect(section?.scrollIntoView).toHaveBeenCalledWith({ block: "nearest" });
      expect(settingsStoneStore.getState().focusSection).toBeNull();
      expect(settingsStoneStore.getState().focusId).toBeNull();
    } finally {
      decoy.remove();
    }
  });

  it("focuses the first focusable control when a section has no heading element (Storage)", async () => {
    settingsStoneStore.getState().openSection("privacy", "storage");
    const { container } = render(<SettingsStoneBody bodyKey="privacy" />);

    const storageSection = container.querySelector<HTMLElement>(
      '[data-settings-section="storage"]',
    );
    expect(storageSection).not.toBeNull();
    await waitFor(() => {
      const target = document.getElementById("honor-remote-deletions");
      expect(target).not.toBeNull();
      expect(target).toHaveFocus();
    });
    expect(storageSection?.scrollIntoView).toHaveBeenCalledWith({ block: "nearest" });
    expect(settingsStoneStore.getState().focusSection).toBeNull();
  });

  it("focuses a named focusId once the section hydrates and re-focuses when already standing on the stone", async () => {
    settingsStoneStore.getState().openSection("notifications", "notifications", "notify-previews");
    render(<SettingsStoneBody bodyKey="notifications" />);

    const toggle = await screen.findByRole("switch", { name: /message previews/i });
    await waitFor(() => expect(toggle).toHaveFocus());
    expect(settingsStoneStore.getState().focusSection).toBeNull();

    // Move focus away while still standing on the same stone category, then openSection again.
    toggle.blur();
    expect(toggle).not.toHaveFocus();
    settingsStoneStore.getState().openSection("notifications", "notifications", "notify-previews");
    await waitFor(() => expect(toggle).toHaveFocus());
  });

  it("waits for an async stone section (Voice) to render before landing focus, without clearing another category's focus", async () => {
    let resolveVoice: ((value: unknown) => void) | null = null;
    ipc.voiceAvailability.mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveVoice = resolve;
        }),
    );

    // Mount `privacy` while `agents`/`voice` is targeted: `privacy` must NOT clear `voice`'s focus!
    settingsStoneStore.getState().openSection("agents", "voice");
    const { rerender, container } = render(<SettingsStoneBody bodyKey="privacy" />);
    await new Promise((r) => setTimeout(r, 30));
    expect(settingsStoneStore.getState().focusSection).toBe("voice");

    // Now switch to `agents` while `voiceAvailability` is still pending.
    rerender(<SettingsStoneBody bodyKey="agents" />);
    await new Promise((r) => setTimeout(r, 30));
    expect(settingsStoneStore.getState().focusSection).toBe("voice");

    // Resolve `voiceAvailability` so VoiceSection renders.
    (resolveVoice as ((value: unknown) => void) | null)?.({
      kind: "noMicrophone",
      message: "No microphone found.",
    });

    await waitFor(() => {
      const voiceSection = container.querySelector<HTMLElement>('[data-settings-section="voice"]');
      expect(voiceSection).not.toBeNull();
      expect(voiceSection?.contains(document.activeElement)).toBe(true);
    });
    expect(settingsStoneStore.getState().focusSection).toBeNull();
  });

  it("scopes focusId strictly inside the targeted section (never jumping to an outside element with the same id)", async () => {
    const outside = document.createElement("button");
    outside.id = "shared-outside-id";
    outside.textContent = "Outside control";
    document.body.append(outside);
    try {
      settingsStoneStore.getState().openSection("account", "device-name", "shared-outside-id");
      render(<SettingsStoneBody bodyKey="account" />);
      await new Promise((r) => setTimeout(r, 40));
      expect(outside).not.toHaveFocus();
      expect(settingsStoneStore.getState().focusSection).toBe("device-name");
    } finally {
      outside.remove();
    }
  });

  it("lands nowhere once the person writes or presses a key anywhere else", async () => {
    const search = document.createElement("input");
    document.body.append(search);
    const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));
    try {
      // They were writing before the section came.
      search.focus();
      settingsStoneStore.getState().openSection("account", "device-name");
      const first = render(<SettingsStoneBody bodyKey="account" />);
      await waitFor(() => expect(settingsStoneStore.getState().focusSection).toBeNull());
      expect(search).toHaveFocus();
      first.unmount();

      // Or they press a key outside it while it is on its way; one held down since is no such key.
      search.blur();
      settingsStoneStore.getState().openSection("account", "device-name", "never-mounts");
      render(<SettingsStoneBody bodyKey="account" />);
      await act(frame);
      fireEvent.keyDown(document.body, { key: "Enter", repeat: true });
      expect(settingsStoneStore.getState().focusSection).toBe("device-name");
      fireEvent.keyDown(document.body, { key: "k" });
      expect(settingsStoneStore.getState().focusSection).toBeNull();
    } finally {
      search.remove();
    }
  });

  it("cancels pending focus on user pointer or keyboard interaction and clears after the 3 s bound on a missing or disabled target", async () => {
    // 1. User pointerdown cancels pending focus immediately.
    settingsStoneStore.getState().openSection("account", "device-name", "never-mounts");
    const first = render(<SettingsStoneBody bodyKey="account" />);
    const root = first.container.querySelector<HTMLElement>(
      '[data-settings-stone-category="account"]',
    );
    expect(root).not.toBeNull();
    fireEvent.pointerDown(root as HTMLElement);
    expect(settingsStoneStore.getState().focusSection).toBeNull();
    first.unmount();

    // 2. Permanently disabled target scrolls the section at most once and clears after 3 s.
    vi.useFakeTimers();
    try {
      const second = render(<SettingsStoneBody bodyKey="account" />);
      const section = second.container.querySelector<HTMLElement>(
        '[data-settings-section="device-name"]',
      );
      expect(section).not.toBeNull();
      const disabledBtn = document.createElement("button");
      disabledBtn.id = "permanently-disabled";
      disabledBtn.disabled = true;
      section?.append(disabledBtn);

      const scrollSpy = vi.mocked(Element.prototype.scrollIntoView);
      scrollSpy.mockClear();

      act(() => {
        settingsStoneStore.getState().openSection("account", "device-name", "permanently-disabled");
      });
      act(() => {
        vi.advanceTimersByTime(50);
      });
      // Mutate the section while the target stays disabled: scroll must not hijack again.
      act(() => {
        const extra = document.createElement("span");
        section?.append(extra);
      });
      act(() => {
        vi.advanceTimersByTime(50);
      });
      expect(scrollSpy).toHaveBeenCalledTimes(1);
      expect(settingsStoneStore.getState().focusSection).toBe("device-name");

      act(() => {
        vi.advanceTimersByTime(3_000);
      });
      expect(settingsStoneStore.getState().focusSection).toBeNull();
      second.unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});
