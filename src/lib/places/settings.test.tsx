/**
 * Settings on the map (E06-REQ-20): the way into every section, a shared setting that could not be
 * used, and the organisation's `settings` folder as its stone.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ALWAYS_ALLOWED_TITLE } from "@/components/agents/always-allowed-section";
import { COMPANION_TITLE } from "@/components/companion/companion-words";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { CAPTURE_SECTION_TITLE } from "@/components/notes/capture-settings";
import { NOTES_SEARCH_SETTINGS_TITLE } from "@/components/notes/search-settings";
import { SESSIONS_SECTION_TITLE } from "@/components/sessions/sessions-settings";
import { ACCOUNT_SECTION_TITLE } from "@/components/settings/account-section";
import { AGENT_INSTANCES_TITLE } from "@/components/settings/agent-instances-section";
import { AGENTS_SERVER_TITLE } from "@/components/settings/agents-server-section";
import { CONFIG_SOURCE_TITLE } from "@/components/settings/config-source-section";
import { CONNECTIONS_TITLE } from "@/components/settings/connections-section";
import { DEFAULT_AGENT_TITLE } from "@/components/settings/default-agent-section";
import { DEVICE_NAME_TITLE } from "@/components/settings/device-name-section";
import { JOBS_TITLE } from "@/components/settings/jobs-section";
import { LEFT_OUT_TITLE } from "@/components/settings/left-out-section";
import { WIRE_TITLE } from "@/components/settings/local-api-section";
import { MODEL_PROVIDERS_SECTION_TITLE } from "@/components/settings/model-providers-section";
import { OLD_AGENT_ROOMS_TITLE } from "@/components/settings/old-agent-rooms-section";
import { ARCHIVE_STORAGE_TITLE } from "@/components/settings/settings-dialog";
import { VOICE_SECTION_TITLE } from "@/components/settings/voice-section";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { SettingsSectionId } from "@/lib/ipc/gen/SettingsSectionId";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { settingsCategories, shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import { publishedStore } from "./published";
import { SECTION_NAME, SettingsPlace, type SettingsState, settingsVm } from "./settings";

const LINK = "keeper://d/makidrive/node/s1";
const DRIVES = [
  {
    domain: "makidrive",
    displayName: "Makispace",
    kind: "general" as const,
    purpose: null,
    links: [],
  },
];
const FAULT = {
  domain: "makidrive",
  key: "keeper/features.toml",
  sentence: "The list of features could not be read, so it was ignored.",
};
/** A desktop that records and transcribes: every section there is. */
const ALL = {
  ...DEFAULT_CAPABILITIES,
  trayIcon: true,
  recording: true,
  transcription: true,
  globalHotkey: true,
};

const go = () => ({ section: vi.fn(), settings: vi.fn(() => null), home: vi.fn() });
const here = (parts: Partial<SettingsState>): PlaceVm =>
  settingsVm({
    categories: settingsCategories(shellRegistryStore.getState().registry, {
      ...capabilitiesStore.getState(),
      capabilities: ALL,
      hydrated: true,
    }),
    home: homeVm({ drives: DRIVES }),
    folders: [],
    homeView: true,
    go: go(),
    ...parts,
  });

describe("what Settings says", () => {
  it("leads into every section, one row a category, each row naming what it holds", () => {
    const does = go();
    const place = here({ go: does });
    expect(place.reading).toEqual({ tone: "quiet", text: "This device", icon: "gear" });
    expect(place.face.rows.map(({ title }) => title)).toEqual([
      "Account & device",
      "Notifications & dock",
      "Agents & voice",
      "Notes",
      "Sync & drives",
      "Recording & transcription",
      "Shortcuts",
      "Privacy & diagnostics",
      "Updates & about",
      "Advanced",
    ]);
    const sync = place.face.rows[4];
    expect(sync.detail).toBe("Drives, Connections, Jobs");
    if (sync.target?.to === "elsewhere") sync.target.run();
    expect(does.section).toHaveBeenCalledWith("sync");
    // One section that says no more than its category does is not said twice.
    expect(place.face.rows[6].detail).toBeNull();
    expect(place.face.rows[9].detail).toBe("Where your settings come from");
  });

  it("offers no category whose sections this device does not have", () => {
    const place = here({
      categories: settingsCategories(shellRegistryStore.getState().registry, {
        ...capabilitiesStore.getState(),
        capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
        hydrated: true,
      }),
    });
    const titles = place.face.rows.map(({ title }) => title);
    expect(titles).not.toContain("Recording & transcription");
    expect(titles).not.toContain("Shortcuts");
  });

  it("says what was not applied, first, and leads to where it is", () => {
    const does = go();
    const faults = [FAULT, { ...FAULT, domain: "neuradrive", key: "config_values" }];
    const place = here({ home: homeVm({ drives: DRIVES, faults }), go: does });
    expect(place.reading).toEqual({
      tone: "warn",
      text: "2 settings not applied",
      icon: "warning",
    });
    expect(
      place.face.rows.slice(0, 2).map(({ title, detail, tone }) => [title, detail, tone]),
    ).toEqual([
      ["makidrive", FAULT.sentence, "warn"],
      ["neuradrive", FAULT.sentence, "warn"],
    ]);
    expect(place.face.lead).toBe("From makidrive and neuradrive. Settings lists each of them.");
    const [first] = place.face.rows;
    if (first.target?.to === "elsewhere") first.target.run();
    expect(does.home).toHaveBeenCalled();

    const onMap = here({
      home: homeVm({ drives: DRIVES, faults: [FAULT] }),
      folders: [
        { domain: "makidrive", drive: "makidrive", path: "settings", link: LINK, profileId: null },
      ],
    });
    expect(onMap.reading.text).toBe("1 setting not applied");
    // Over the folder's own files, too, it says what it is and points at no list below it.
    expect(onMap.face.lead).toBe(`makidrive: ${FAULT.sentence}`);
    expect(onMap.folders).toEqual([LINK]);
    expect(onMap.face.rows[0].target).toEqual({ to: "node", link: LINK });
    expect(
      here({ home: homeVm({ faults: [FAULT] }), homeView: false }).face.rows[0].target,
    ).toBeUndefined();
  });

  it("names each section as its own heading does", () => {
    const headings: Partial<Record<SettingsSectionId, string>> = {
      account: ACCOUNT_SECTION_TITLE,
      "device-name": DEVICE_NAME_TITLE,
      "default-agent": DEFAULT_AGENT_TITLE,
      "agents-server": AGENTS_SERVER_TITLE,
      "local-api": WIRE_TITLE,
      companion: COMPANION_TITLE,
      "agent-instances": AGENT_INSTANCES_TITLE,
      "always-allowed": ALWAYS_ALLOWED_TITLE,
      "old-agent-rooms": OLD_AGENT_ROOMS_TITLE,
      voice: VOICE_SECTION_TITLE,
      sessions: SESSIONS_SECTION_TITLE,
      capture: CAPTURE_SECTION_TITLE,
      "notes-search": NOTES_SEARCH_SETTINGS_TITLE,
      search: LEFT_OUT_TITLE,
      "model-providers": MODEL_PROVIDERS_SECTION_TITLE,
      connections: CONNECTIONS_TITLE,
      jobs: JOBS_TITLE,
      storage: ARCHIVE_STORAGE_TITLE,
      "config-sources": CONFIG_SOURCE_TITLE,
    };
    expect(SECTION_NAME).toMatchObject(headings);
  });
});

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const files = vi.hoisted(() => ({ filesReadonlyRoots: vi.fn(), filesReadonlyList: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...files,
}));

const place = () => publishedStore.getState().places.find(({ id }) => id === "settings");

describe("the Settings feed", () => {
  beforeEach(() => {
    resetCoreClientForTest({
      call: async () => ({ domains: [] }),
      watch: () => ({ started: Promise.resolve(), stop() {} }),
    } as unknown as CoreClient);
    files.filesReadonlyRoots.mockReset().mockResolvedValue([
      { domain: "tgdrive", drive: "main" },
      { domain: "makidrive", drive: "main" },
    ]);
    files.filesReadonlyList.mockReset().mockResolvedValue({
      editId: null,
      entries: [
        { kind: "file", name: "settings", path: "settings", node: { id: "f" } },
        { kind: "folder", name: "Settings", path: "Settings", node: { id: "s1" } },
      ],
    });
    primaryViewStore.getState().setView("inbox");
  });
  afterEach(() => {
    cleanup();
    resetCoreClientForTest();
  });

  it("stands on the settings folder of the organisation's own drive, and opens a section there", async () => {
    homeStore.getState().applyHome(homeVm({ drives: DRIVES }));
    render(<SettingsPlace />);
    await waitFor(() => expect(place()?.folders).toEqual([LINK]));
    // The person's own drives are not asked for it.
    expect(files.filesReadonlyList.mock.calls).toEqual([["makidrive", "main", ""]]);

    const row = place()?.face.rows.find(({ title }) => title === "Sync & drives");
    act(() => row?.target?.to === "elsewhere" && row.target.run());
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "sync", focusId: null });
    settingsUiStore.getState().clearReveal();
  });

  it("is on a stone of its own without an organisation, and nowhere where hidden", async () => {
    render(<SettingsPlace />);
    expect(place()?.folders).toEqual([]);
    expect(files.filesReadonlyRoots).not.toHaveBeenCalled();
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] })));
    expect(place()).toBeUndefined();
  });
});
