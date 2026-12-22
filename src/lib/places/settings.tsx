/**
 * Settings on the river map (epic-journey-places, E06-REQ-20): the way into every section of
 * keeper's settings, on the organisation's `settings` folder where its drive is here, and what of a
 * shared setting could not be used. The map's own choices — its light, its motion, the pinned
 * places — are the map's to add (`places/own.ts`).
 *
 * {@link settingsVm} is the whole of what this feed says, over plain values;
 * {@link SettingsPlace} reads the registry, the home and the folder, and publishes.
 */
import { useCallback, useEffect, useMemo } from "react";
import type { PlaceIcon, PlaceRow, PlaceVm } from "@/components/graph-journey/places/contract";
import { goToView } from "@/lib/go-to-view";
import type { HomeVm } from "@/lib/ipc/client";
import type { RegistryCategoryVm } from "@/lib/ipc/gen/RegistryCategoryVm";
import type { SettingsCategoryId, SettingsSectionId } from "@/lib/settings-categories";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews, useHomeStore } from "@/lib/stores/hidden-views";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { settingsCategories, useShellRegistry } from "@/lib/stores/shell-registry";
import { type DriveFolder, findSettingsFolder, useDriveFolders } from "./drive-folders";
import { publishPlace } from "./published";

const ID = "settings";

export interface SettingsState {
  /** The categories present on this device, each with its sections. */
  categories: readonly RegistryCategoryVm[];
  /** The device's home; `null` until it answered, and where there is none. */
  home: Pick<HomeVm, "drives" | "faults"> | null;
  /** `settings` in the organisation's drive. */
  folders: readonly DriveFolder[];
  /** The Home view is here: it lists the settings that could not be used. */
  homeView: boolean;
  go: SettingsGo;
}

export interface SettingsGo {
  /** Settings, on this section. */
  section(id: SettingsSectionId): void;
  settings(): null;
  home(): void;
}

/** Each section by the name it has on the Settings screen (`settings.test.tsx` holds the two together). */
export const SECTION_NAME: Record<SettingsSectionId, string> = {
  account: "Account",
  "device-name": "This device's name",
  encryption: "Encryption",
  setup: "Setup",
  notifications: "Notifications",
  background: "Background & dock",
  "default-agent": "Default agent",
  "agents-server": "Agents server",
  "local-api": "Local socket",
  companion: "Companion",
  "agent-instances": "Answers from",
  "always-allowed": "Always allowed",
  "old-agent-rooms": "Old agent rooms",
  voice: "Voice",
  sessions: "Sessions",
  capture: "Quick capture",
  "notes-search": "Notes search",
  "model-providers": "Model providers",
  sync: "Drives",
  jobs: "Jobs",
  recording: "Recording",
  transcription: "Transcription",
  shortcuts: "Shortcuts",
  privacy: "Privacy",
  storage: "Archive & storage",
  diagnostics: "Diagnostics & studies",
  about: "About",
  "config-sources": "Where your settings come from",
};

const CATEGORY_ICON: Record<SettingsCategoryId, PlaceIcon> = {
  account: "person",
  notifications: "bell",
  agents: "agent",
  notes: "file",
  sync: "drive",
  recording: "mic",
  shortcuts: "computer",
  privacy: "disk",
  about: "download",
  advanced: "gear",
};

/**
 * One row a category, as Settings itself lists them: several sections draw nothing where their thing
 * is missing (no vault, no agent), and a row of their own would then lead to nothing. A category
 * always holds something, and the row names what.
 */
function categoryRow({ id, title, sections }: RegistryCategoryVm, go: SettingsGo): PlaceRow {
  const names = sections.map((section) => SECTION_NAME[section.id as SettingsSectionId]);
  // `Shortcuts` in `Shortcuts` says nothing more.
  const said = names.length === 1 && title.toLowerCase().includes(names[0].toLowerCase());
  const first = sections[0].id as SettingsSectionId;
  return {
    id: `category:${id}`,
    title,
    detail: said ? null : names.join(", "),
    icon: CATEGORY_ICON[id as SettingsCategoryId] ?? "gear",
    target: { to: "elsewhere", run: () => go.section(first) },
  };
}

/**
 * What could not be used, true wherever it is read: on this place's own stone, whose rows list each,
 * and in the strip over the `settings` folder, whose list is the folder's files. The reading beside
 * it already says how many.
 */
function faultsLead(faults: HomeVm["faults"], nameOf: (domain: string) => string | null): string {
  if (faults.length === 1) {
    const [{ domain, sentence }] = faults;
    const name = nameOf(domain);
    return name === null ? sentence : `${name}: ${sentence}`;
  }
  const names = [...new Set(faults.map(({ domain }) => nameOf(domain)))].filter(
    (name) => name !== null,
  );
  const from =
    names.length === 0
      ? ""
      : `From ${names.length === 1 ? names[0] : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`}. `;
  return `${from}Settings lists each of them.`;
}

/** What Settings is on the map now. */
export function settingsVm({ categories, home, folders, homeView, go }: SettingsState): PlaceVm {
  const faults = home?.faults ?? [];
  const nameOf = (domain: string) =>
    home?.drives.find((drive) => drive.domain === domain)?.displayName ?? null;
  const settingsFolder = (domain: string) =>
    folders.find((folder) => folder.domain === domain)?.link ?? null;

  const broken = faults.map(({ domain, key, sentence }): PlaceRow => {
    const link = settingsFolder(domain);
    return {
      // One document can have several faults, told apart by what they say.
      id: `fault:${domain}/${key}/${sentence}`,
      title: nameOf(domain) ?? "A shared setting",
      detail: sentence,
      icon: "warning",
      tone: "warn",
      drive: { domain },
      target:
        link !== null
          ? { to: "node", link }
          : homeView
            ? { to: "elsewhere", run: go.home }
            : undefined,
    };
  });

  return {
    id: ID,
    title: "Settings",
    icon: "gear",
    cloth: "green",
    folders: folders.flatMap(({ link }) => (link === null ? [] : [link])),
    reading:
      faults.length > 0
        ? {
            tone: "warn",
            text: `${faults.length} setting${faults.length === 1 ? "" : "s"} not applied`,
            icon: "warning",
          }
        : { tone: "quiet", text: "This device", icon: "gear" },
    face: {
      lead: faults.length > 0 ? faultsLead(faults, nameOf) : "Your choices apply here.",
      acts: [{ id: "all", label: "Open Settings", icon: "arrow", run: go.settings }],
      rows: [
        ...broken,
        ...categories
          .filter(({ sections }) => sections.length > 0)
          .map((category) => categoryRow(category, go)),
      ],
      empty: "keeper has no settings to show here.",
      links: [],
    },
    ties: [],
  };
}

const go: SettingsGo = {
  section(id) {
    // Named first: Settings lands on it as it opens. Hidden, it is not left waiting for the next.
    settingsUiStore.getState().revealSection(id);
    if (!goToView("settings")) settingsUiStore.getState().clearReveal();
  },
  settings() {
    goToView("settings");
    return null;
  },
  home() {
    goToView("home");
  },
};

/** Publishes Settings while the map is on screen. */
export function SettingsPlace() {
  const hidden = useHiddenViews().includes("settings");
  return hidden ? null : <SettingsHere />;
}

function SettingsHere() {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const home = useHomeStore((s) => s.home);
  const homeView = !useHiddenViews().includes("home");
  // The organisation's own domain is where its settings are.
  const general = home?.drives.find(({ kind }) => kind === "general")?.domain ?? null;
  const find = useCallback(() => findSettingsFolder(general ?? ""), [general]);
  const folders = useDriveFolders(general === null ? null : find);
  const vm = useMemo(
    () =>
      settingsVm({
        categories: settingsCategories(registry, capabilities),
        home,
        folders,
        homeView,
        go,
      }),
    [registry, capabilities, home, folders, homeView],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
