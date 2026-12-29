/**
 * Settings on the map (E06-REQ-20; all-in-river Epic 2, Story 2.1): live category rows on the
 * Settings stone, drilling into short sections right on the stone, opening wide/sensitive sections
 * in the Settings room, exact return (row, scrollTop, focus), and Escape inside typing fields.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ALWAYS_ALLOWED_TITLE } from "@/components/agents/always-allowed-section";
import { COMPANION_TITLE } from "@/components/companion/companion-words";
import type { PlaceBodyProps, PlaceVm } from "@/components/graph-journey/places/contract";
import { PlaceStone, wide } from "@/components/graph-journey/places/place-stone";
import { writingLayout } from "@/components/graph-journey/writing-layout";
import { CAPTURE_SECTION_TITLE } from "@/components/notes/capture-settings";
import { NOTES_SEARCH_SETTINGS_TITLE } from "@/components/notes/search-settings";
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
import type { SettingsCategoryId, SettingsSectionId } from "@/lib/settings-categories";
import { roomSectionsOf, SETTINGS_SURFACE, stoneSectionsOf } from "@/lib/settings-surface";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsStoneStore, useSettingsStone } from "@/lib/stores/settings-stone";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { settingsCategories, shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";
import { loadingPlace, SETTINGS_SIGN } from "./later";
import { publishedStore, publishPlace } from "./published";
import {
  loadSettingsStoneBody,
  SECTION_NAME,
  SettingsPlace,
  type SettingsState,
  settingsVm,
} from "./settings";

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

const go = () => ({
  section: vi.fn(),
  category: vi.fn(),
  back: vi.fn(),
  leave: vi.fn(),
});

const allCategories = () =>
  settingsCategories(shellRegistryStore.getState().registry, {
    ...capabilitiesStore.getState(),
    capabilities: ALL,
    hydrated: true,
  });

const here = (parts: Partial<SettingsState>): PlaceVm =>
  settingsVm({
    categories: allCategories(),
    home: homeVm({ drives: DRIVES }),
    folders: [],
    go: go(),
    ...parts,
  });

describe("what Settings says", () => {
  it("lists every category with no Open Settings top action, drilling in on stone or opening single-section rooms directly", () => {
    const does = go();
    const place = here({ go: does });
    expect(place.reading).toEqual({ tone: "quiet", text: "This device", icon: "gear" });
    expect(place.face.acts).toEqual([]);
    expect(place.face.draw).toBeUndefined();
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
      "Channel & features",
    ]);

    // Multi-section room-only category (Sync & drives) drills in on the Settings stone.
    const sync = place.face.rows[4];
    expect(sync.detail).toBe("Drives, Connections, Jobs");
    expect(sync.opens).toBe(true);
    if (sync.target?.to === "elsewhere") sync.target.run();
    expect(does.category).toHaveBeenCalledWith("sync");

    // Category with stone sections drills in on the Settings stone.
    const notifications = place.face.rows[1];
    if (notifications.target?.to === "elsewhere") notifications.target.run();
    expect(does.category).toHaveBeenCalledWith("notifications");

    // Updates & about drills in on the stone for its inline update status + Open About row.
    const about = place.face.rows[8];
    if (about.target?.to === "elsewhere") about.target.run();
    expect(does.category).toHaveBeenCalledWith("about");

    // Single-section room-only categories (Shortcuts, Advanced) open the Settings room directly.
    expect(place.face.rows[6].detail).toBeNull();
    if (place.face.rows[6].target?.to === "elsewhere") place.face.rows[6].target.run();
    expect(does.section).toHaveBeenCalledWith("shortcuts");

    expect(place.face.rows[9].detail).toBe("Where your settings come from");
    if (place.face.rows[9].target?.to === "elsewhere") place.face.rows[9].target.run();
    expect(does.section).toHaveBeenCalledWith("config-sources");
  });

  it("reaches all 29 sections from the Settings stone (11 stone inline + 18 room via Open rows or direct category)", () => {
    const does = go();
    const categories = allCategories();
    const reachedStone: SettingsSectionId[] = [];
    const reachedRoom: SettingsSectionId[] = [];

    const top = here({ categories, go: does });
    for (const category of categories) {
      const row = top.face.rows.find((candidate) => candidate.id === `category:${category.id}`);
      expect(row, category.id).toBeDefined();
      does.section.mockClear();
      does.category.mockClear();
      if (row?.target?.to === "elsewhere") row.target.run();

      if (does.section.mock.calls.length > 0) {
        reachedRoom.push(does.section.mock.calls[0][0] as SettingsSectionId);
        continue;
      }

      expect(does.category).toHaveBeenCalledWith(category.id);
      const drilled = here({ categories, category: category.id as SettingsCategoryId, go: does });
      expect(drilled.face.crumb).toBe(category.title);
      expect(drilled.face.cancel).toBe(does.back);
      expect(drilled.face.cancelLabel).toBe("All settings");
      expect(drilled.face.draw).toBeUndefined();

      const stoneIds = stoneSectionsOf(category);
      const roomIds = roomSectionsOf(category);
      if (stoneIds.length > 0 || category.id === "about") {
        expect(drilled.face.body).toBe(loadSettingsStoneBody);
        expect(drilled.face.bodyKey).toBe(category.id);
      } else {
        expect(drilled.face.body).toBeUndefined();
      }
      reachedStone.push(...stoneIds);

      expect(drilled.face.rows.map(({ title }) => title)).toEqual(
        roomIds.map((id) => `Open ${SECTION_NAME[id]}`),
      );
      for (const openRow of drilled.face.rows) {
        does.section.mockClear();
        if (openRow.target?.to === "elsewhere") openRow.target.run();
        expect(does.section).toHaveBeenCalledTimes(1);
        reachedRoom.push(does.section.mock.calls[0][0] as SettingsSectionId);
      }
    }

    expect(reachedStone.sort()).toEqual(
      (Object.keys(SETTINGS_SURFACE) as SettingsSectionId[])
        .filter((id) => SETTINGS_SURFACE[id] === "stone")
        .sort(),
    );
    expect(reachedRoom.sort()).toEqual(
      (Object.keys(SETTINGS_SURFACE) as SettingsSectionId[])
        .filter((id) => SETTINGS_SURFACE[id] === "room")
        .sort(),
    );
    expect(reachedStone.length + reachedRoom.length).toBe(29);
  });

  it("keeps ordinary stone width (never widened like PlaceFace.draw)", () => {
    const layout = writingLayout(
      { width: 1416, height: 910 },
      "bend",
      0,
      [true, true, true, true, true],
      true,
    );
    expect(layout).not.toBeNull();
    const drilled = here({ category: "notifications" });
    expect(drilled.face.draw).toBeUndefined();
    expect(wide(layout, { width: 1416, height: 910 }, drilled)).toBe(layout);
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
    // With no settings folder on the map, to the choices, which name each; and back to this row.
    const [first] = place.face.rows;
    if (first.target?.to === "elsewhere") first.target.run();
    expect(does.category).toHaveBeenCalledWith("home", first.id);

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
      here({ home: homeVm({ organisation: null, faults: [FAULT] }) }).face.rows[0].target,
    ).toBeUndefined();
    // Fault lead stays populated while drilled in so PlaceStrip on the org settings folder never loses it.
    expect(
      here({ home: homeVm({ drives: DRIVES, faults: [FAULT] }), category: "account" }).face.lead,
    ).toBe(`makidrive: ${FAULT.sentence}`);
  });

  it("has the choices of Home for a device in an organisation, and for no other (E02-REQ-08, INV-3)", () => {
    const does = go();
    const row = here({ go: does }).face.rows.find(({ id }) => id === "category:home");
    expect(row).toMatchObject({ title: "Channel & features", opens: true });
    if (row?.target?.to === "elsewhere") row.target.run();
    expect(does.category).toHaveBeenCalledWith("home");

    const drilled = here({ category: "home" });
    expect(drilled.face).toMatchObject({
      crumb: "Channel & features",
      bodyKey: "home",
      rows: [],
      cancelLabel: "All settings",
    });
    expect(drilled.face.body).toBe(loadSettingsStoneBody);

    for (const home of [null, homeVm({ organisation: null })]) {
      expect(here({ home }).face.rows.map(({ id }) => id)).not.toContain("category:home");
      // Asked for all the same, it is the list of categories, not an empty stone.
      expect(here({ home, category: "home" }).face.crumb).toBeUndefined();
    }
  });

  it("routes stone-drilled categories on a folder via within to Settings' own stone even while drilled", () => {
    const does = go();
    const drilled = here({ category: "account", go: does });
    const folder = drilled.within?.(["makidrive"]);
    expect(folder?.more).toBe(false);
    expect(folder?.face.crumb).toBeUndefined();
    const account = folder?.face.rows.find(({ id }) => id === "category:account");
    expect(account?.target).toMatchObject({ to: "place", id: "settings", own: true });
    if (account?.target?.to === "place") account.target.first?.();
    expect(does.category).toHaveBeenCalledWith("account");
    const shortcuts = folder?.face.rows.find(({ id }) => id === "category:shortcuts");
    expect(shortcuts?.target?.to).toBe("elsewhere");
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

// ── The feed & live stone round-trip ─────────────────────────────────────────────────────────

const files = vi.hoisted(() => ({ filesReadonlyRoots: vi.fn(), filesReadonlyList: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...files,
}));

const place = () => publishedStore.getState().places.find(({ id }) => id === "settings");

describe("the Settings feed", () => {
  beforeEach(() => {
    settingsStoneStore.getState().reset();
    settingsUiStore.getState().clearReveal();
    capabilitiesStore.setState({
      capabilities: ALL,
      hydrated: true,
    });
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
    settingsStoneStore.getState().reset();
    settingsUiStore.getState().clearReveal();
    resetCoreClientForTest();
  });

  it("stands on the settings folder, drills into Sync & drives on the stone, and opens Drives in the Settings room", async () => {
    homeStore.getState().applyHome(homeVm({ drives: DRIVES }));
    render(<SettingsPlace />);
    await waitFor(() => expect(place()?.folders).toEqual([LINK]));
    // The person's own drives are not asked for it.
    expect(files.filesReadonlyList.mock.calls).toEqual([["makidrive", "main", ""]]);

    // Sync & drives drills in on the Settings stone and lists Open Drives / Connections / Jobs.
    const syncRow = place()?.face.rows.find(({ title }) => title === "Sync & drives");
    act(() => syncRow?.target?.to === "elsewhere" && syncRow.target.run());
    expect(place()?.face.crumb).toBe("Sync & drives");
    expect(place()?.face.rows.map(({ title }) => title)).toEqual([
      "Open Drives",
      "Open Connections",
      "Open Jobs",
    ]);

    const openDrives = place()?.face.rows.find(({ title }) => title === "Open Drives");
    act(() => openDrives?.target?.to === "elsewhere" && openDrives.target.run());
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "sync", focusId: null });

    // Back returns to the category list with returnTo pointing at Sync & drives.
    act(() => place()?.face.cancel?.());
    expect(place()?.face.crumb).toBeUndefined();
    expect(place()?.face.returnTo?.row).toBe("category:sync");
  });

  it("opens the choices of Home from an unapplied setting, and comes back to it (E02-REQ-08)", () => {
    files.filesReadonlyList.mockResolvedValue({ editId: null, entries: [] });
    homeStore.getState().applyHome(homeVm({ drives: DRIVES, faults: [FAULT] }));
    render(<SettingsPlace />);
    const row = place()?.face.rows[0];
    act(() => row?.target?.to === "elsewhere" && row.target.run());
    expect(place()?.face).toMatchObject({ crumb: "Channel & features", bodyKey: "home" });
    expect(primaryViewStore.getState().view).toBe("inbox");

    act(() => place()?.face.cancel?.());
    expect(place()?.face.returnTo?.row).toBe(row?.id);

    // The device left its organisation while they stood open: the categories are there again.
    act(() => settingsStoneStore.getState().openCategory("home", "category:home", 0));
    act(() => homeStore.getState().applyHome(homeVm({ organisation: null })));
    expect(place()?.face.crumb).toBeUndefined();
    expect(settingsStoneStore.getState().category).toBeNull();
  });

  it("opens single-section Shortcuts directly in the Settings room", () => {
    render(<SettingsPlace />);
    const shortcutsRow = place()?.face.rows.find(({ title }) => title === "Shortcuts");
    act(() => shortcutsRow?.target?.to === "elsewhere" && shortcutsRow.target.run());
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({ section: "shortcuts", focusId: null });
    expect(place()?.face.crumb).toBeUndefined();
  });

  it("resets stale category and focus when an active category disappears from capabilities", async () => {
    render(<SettingsPlace />);
    act(() => {
      settingsStoneStore.getState().openSection("recording", "recording");
    });
    expect(place()?.face.crumb).toBe("Recording & transcription");

    // Without either capability the category has no section left, and goes.
    act(() => {
      capabilitiesStore.setState({
        capabilities: { ...ALL, recording: false, transcription: false },
        hydrated: true,
      });
    });
    await waitFor(() => expect(settingsStoneStore.getState().category).toBeNull());
    expect(settingsStoneStore.getState().focusSection).toBeNull();
    expect(place()?.face.crumb).toBeUndefined();
  });

  it("restores exact scrollTop and category focus on All settings and blurs typing fields on first Escape", async () => {
    const FakeBody = ({ bodyKey }: PlaceBodyProps) => (
      <div data-testid="fake-body" data-category={bodyKey}>
        <input aria-label="Device name input" defaultValue="atlas" />
      </div>
    );
    const bodyLoader = vi.fn(async () => FakeBody);

    function Harness() {
      const category = useSettingsStone((s) => s.category);
      const returnRow = useSettingsStone((s) => s.returnRow);
      const returnTop = useSettingsStone((s) => s.returnTop);
      const returnBodyTop = useSettingsStone((s) => s.returnBodyTop);
      const returnSeq = useSettingsStone((s) => s.returnSeq);
      const vm = settingsVm({
        categories: allCategories(),
        home: homeVm({ drives: DRIVES }),
        folders: [],
        category,
        returnTo:
          returnRow !== null && returnSeq > 0
            ? { row: returnRow, top: returnTop, bodyTop: returnBodyTop, seq: returnSeq }
            : null,
        go: {
          section: () => {},
          category: (id) => {
            const scroller = document.querySelector<HTMLElement>(
              '[data-place-stone="settings"] .journey-face-scroller',
            );
            const body = document.querySelector<HTMLElement>(
              '[data-place-stone="settings"] .place-stone-body',
            );
            settingsStoneStore
              .getState()
              .openCategory(id, `category:${id}`, scroller?.scrollTop ?? 0, body?.scrollTop ?? 0);
          },
          back: () => settingsStoneStore.getState().backToCategories(),
          leave: () => settingsStoneStore.getState().reset(),
        },
      });
      const shown: PlaceVm =
        vm.face.body !== undefined ? { ...vm, face: { ...vm.face, body: bodyLoader } } : vm;
      return (
        <ul>
          <PlaceStone
            place={shown}
            bounds={{ left: 400, top: 160, width: 615, height: 540 }}
            cutout="outcrop-water"
            onlyFresh={false}
            onOnlyFresh={() => {}}
            pin={<button type="button">Pin</button>}
            returnedTo={null}
            onRow={() => {}}
            onTarget={(target) => {
              if (target.to === "elsewhere") target.run();
            }}
            driveOf={() => undefined}
          />
        </ul>
      );
    }

    const { unmount } = render(<Harness />);
    const scroller = document.querySelector<HTMLElement>(
      '[data-place-stone="settings"] .journey-face-scroller',
    );
    const body = document.querySelector<HTMLElement>(
      '[data-place-stone="settings"] .place-stone-body',
    );
    expect(scroller).not.toBeNull();
    expect(body).not.toBeNull();
    if (scroller !== null) {
      scroller.scrollTop = 140;
      fireEvent.scroll(scroller);
    }
    if (body !== null) {
      body.scrollTop = 48;
      fireEvent.scroll(body);
    }

    const accountButton = document.querySelector<HTMLElement>(
      '[data-place-row="category:account"]',
    );
    expect(accountButton).not.toBeNull();
    fireEvent.click(accountButton as HTMLElement);

    // Heading shows Settings › Account & device, Pin stays intact, and All settings takes focus.
    expect(screen.getByText("Settings › Account & device")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Pin" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "All settings" })).toHaveFocus();

    const input = await screen.findByRole("textbox", { name: "Device name input" });
    input.focus();
    expect(input).toHaveFocus();

    // First Escape blurs the input instead of leaving the category.
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input).not.toHaveFocus();
    expect(settingsStoneStore.getState().category).toBe("account");

    // Second Escape returns to All settings, restoring both scroll offsets and exact category row focus.
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(settingsStoneStore.getState().category).toBeNull();
    const restoredButton = document.querySelector<HTMLElement>(
      '[data-place-row="category:account"]',
    );
    expect(restoredButton).toHaveFocus();
    const restoredScroller = document.querySelector<HTMLElement>(
      '[data-place-stone="settings"] .journey-face-scroller',
    );
    const restoredBody = document.querySelector<HTMLElement>(
      '[data-place-stone="settings"] .place-stone-body',
    );
    expect(restoredScroller?.scrollTop).toBe(140);
    expect(restoredBody?.scrollTop).toBe(48);

    // Leaving the Settings stone (unmounting PlaceStone) while drilled in resets settingsStoneStore.
    fireEvent.click(restoredButton as HTMLElement);
    expect(settingsStoneStore.getState().category).toBe("account");
    unmount();
    await Promise.resolve();
    expect(settingsStoneStore.getState().category).toBeNull();
    expect(settingsStoneStore.getState().returnRow).toBeNull();
  });

  it("resets settingsStoneStore when SettingsPlace unmounts", async () => {
    const { unmount } = render(<SettingsPlace />);
    const syncRow = place()?.face.rows.find(({ title }) => title === "Sync & drives");
    act(() => syncRow?.target?.to === "elsewhere" && syncRow.target.run());
    expect(settingsStoneStore.getState().category).toBe("sync");
    unmount();
    await Promise.resolve();
    expect(settingsStoneStore.getState().category).toBeNull();
  });

  it("is on a stone of its own without an organisation, and nowhere where hidden", async () => {
    render(<SettingsPlace />);
    expect(place()?.folders).toEqual([]);
    expect(files.filesReadonlyRoots).not.toHaveBeenCalled();
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] })));
    expect(place()).toBeUndefined();
  });

  it("clears a stale Loading placeholder if settings is already hidden when SettingsPlace mounts", () => {
    publishPlace("settings", loadingPlace(SETTINGS_SIGN));
    expect(place()?.reading.text).toBe("Loading");
    homeStore.getState().applyHome(homeVm({ hiddenViews: ["settings"] }));
    render(<SettingsPlace />);
    expect(place()).toBeUndefined();
  });
});
