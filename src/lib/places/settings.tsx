/**
 * Settings on the river map (epic-journey-places, E06-REQ-20; all-in-river Epic 2, Story 2.1):
 * lists live categories on the Settings stone, drills into each category's short sections right on
 * the stone via the lazy `SettingsStoneBody`, and opens wide/sensitive sections in the Settings
 * room over the River. The map's own choices — its light, its motion, the pinned places — are the
 * map's to add on the top-level stone (`places/own.ts`, `places/own-faces.ts`).
 *
 * Kept strictly free of static Settings UI imports so `journey lazy JS` stays within budget.
 */
import { useCallback, useEffect, useMemo, useRef } from "react";
import type {
  PlaceFace,
  PlaceIcon,
  PlaceReturn,
  PlaceRow,
  PlaceSaid,
  PlaceTarget,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { HomeVm } from "@/lib/ipc/client";
import type { RegistryCategoryVm } from "@/lib/ipc/gen/RegistryCategoryVm";
import { openSetting } from "@/lib/open-setting";
import type { SettingsCategoryId, SettingsSectionId } from "@/lib/settings-categories";
import {
  categoryHasStoneSummary,
  categoryOpensDirectlyInRoom,
  HOME_CHOICES,
  roomSectionsOf,
  type SettingsStoneCategory,
  stoneSectionsOf,
} from "@/lib/settings-surface";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews, useHomeStore } from "@/lib/stores/hidden-views";
import { settingsStoneStore, useSettingsStone } from "@/lib/stores/settings-stone";
import { settingsCategories, useShellRegistry } from "@/lib/stores/shell-registry";
import { stoneScroll } from "./drill";
import { type DriveFolder, findSettingsFolder, useDriveFolders } from "./drive-folders";
import { publishPlace } from "./published";

const ID = "settings";

/** Dynamic loader for the Settings stone form body (kept out of `journey lazy JS`). */
export const loadSettingsStoneBody = () =>
  import("@/components/settings/settings-stone-body").then((module) => module.SettingsStoneBody);

export interface SettingsState {
  /** The categories present on this device, each with its sections. */
  categories: readonly RegistryCategoryVm[];
  /** The device's home; `null` until it answered, and where there is none. */
  home: Pick<HomeVm, "faults" | "organisation"> | null;
  /** `settings` in the organisation's drive. */
  folders: readonly DriveFolder[];
  /** Currently drilled-in category on the Settings stone, or `null` for the category list. */
  category?: SettingsStoneCategory | null;
  /** Exact category row & scroll offset to restore after returning via All settings / Escape. */
  returnTo?: PlaceReturn | null;
  go: SettingsGo;
}

export interface SettingsGo {
  /** Open the Settings room on this section. */
  section(id: SettingsSectionId): void;
  /** Drill into this category on the Settings stone; `from`: the row to come back to, else its own. */
  category(id: SettingsStoneCategory, from?: string): void;
  /** Return from a drilled-in category to the category list on the Settings stone. */
  back(): void;
  /** Reset drill-in state when the Settings stone unmounts (never while a room opens over it). */
  leave(): void;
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
  capture: "Quick capture",
  "notes-search": "Notes search",
  search: "What the search leaves out",
  "model-providers": "Model providers",
  sync: "Drives",
  connections: "Connections",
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

/** What the choices of Home are called on the Settings stone. */
export const HOME_CHOICES_TITLE = "Channel & features";

/** Only a device in an organisation has a Home, and so choices of it to make. */
const hasHomeChoices = (home: SettingsState["home"]): boolean =>
  home !== null && home.organisation !== null;

function drillTarget(onFolder: boolean, open: () => void): PlaceTarget {
  return onFolder
    ? { to: "place", id: ID, own: true, first: open }
    : { to: "elsewhere", run: open };
}

/**
 * One row per non-empty category on the top-level Settings stone. Single-section room-only
 * categories (`shortcuts`, `advanced`) open the Settings room directly; every other category
 * drills in on the Settings stone.
 */
function categoryRow(category: RegistryCategoryVm, go: SettingsGo, onFolder = false): PlaceRow {
  const { id, title, sections } = category;
  const names = sections.map((section) => SECTION_NAME[section.id as SettingsSectionId]);
  // `Shortcuts` in `Shortcuts` says nothing more.
  const said = names.length === 1 && title.toLowerCase().includes(names[0].toLowerCase());
  const direct = categoryOpensDirectlyInRoom(category);
  const roomFirst = roomSectionsOf(category)[0];
  return {
    id: `category:${id}`,
    title,
    detail: said ? null : names.join(", "),
    icon: CATEGORY_ICON[id as SettingsCategoryId] ?? "gear",
    opens: true,
    target:
      direct && roomFirst !== undefined
        ? { to: "elsewhere", run: () => go.section(roomFirst) }
        : drillTarget(onFolder, () => go.category(id as SettingsCategoryId)),
  };
}

/** One `"Open <Section>"` row for a room section inside a drilled-in Settings stone category. */
function roomSectionRow(sectionId: SettingsSectionId, go: SettingsGo): PlaceRow {
  return {
    id: `open:${sectionId}`,
    title: `Open ${SECTION_NAME[sectionId]}`,
    opens: true,
    target: { to: "elsewhere", run: () => go.section(sectionId) },
  };
}

/**
 * What could not be used, true wherever it is read: on this place's own stone, whose rows list each,
 * and in the strip over the `settings` folder, whose list is the folder's files. The reading beside
 * it already says how many.
 */
function faultsLead(faults: HomeVm["faults"]): string {
  if (faults.length === 1) return `${faults[0].domain}: ${faults[0].sentence}`;
  const from = [...new Set(faults.map(({ domain }) => domain))];
  const last = from[from.length - 1];
  const names = from.length === 1 ? last : `${from.slice(0, -1).join(", ")} and ${last}`;
  return `From ${names}. Settings lists each of them.`;
}

/** What Settings is on the map now. */
export function settingsVm({
  categories,
  home,
  folders,
  category = null,
  returnTo = null,
  go,
}: SettingsState): PlaceVm {
  const faults = home?.faults ?? [];
  const settingsFolder = (domain: string) =>
    folders.find((folder) => folder.domain === domain)?.link ?? null;

  const nonEmpty = categories.filter(({ sections }) => sections.length > 0);
  const activeCategory =
    category === null ? undefined : nonEmpty.find((candidate) => candidate.id === category);

  const reading =
    faults.length > 0
      ? ({
          tone: "warn",
          text: `${faults.length} setting${faults.length === 1 ? "" : "s"} not applied`,
          icon: "warning",
        } as const)
      : ({ tone: "quiet", text: "This device", icon: "gear" } as const);

  /** Top-level face: on an org settings folder, stone-drilled categories route to Settings' own stone. */
  const topFace = (onFolder: boolean): PlaceFace => {
    const broken = faults.map(({ domain, key, sentence }): PlaceRow => {
      const link = settingsFolder(domain);
      // One document can have several faults, told apart by what they say.
      const id = `fault:${domain}/${key}/${sentence}`;
      return {
        id,
        title: domain,
        detail: sentence,
        icon: "warning",
        tone: "warn",
        drive: { domain },
        target:
          link !== null
            ? { to: "node", link }
            : hasHomeChoices(home)
              ? drillTarget(onFolder, () => go.category(HOME_CHOICES, id))
              : undefined,
      };
    });

    const choices: PlaceRow[] = hasHomeChoices(home)
      ? [
          {
            id: `category:${HOME_CHOICES}`,
            title: HOME_CHOICES_TITLE,
            detail: null,
            icon: "window",
            opens: true,
            target: drillTarget(onFolder, () => go.category(HOME_CHOICES)),
          },
        ]
      : [];

    return {
      lead: faults.length > 0 ? faultsLead(faults) : "Your choices apply here.",
      acts: [],
      rows: [...broken, ...nonEmpty.map((entry) => categoryRow(entry, go, onFolder)), ...choices],
      empty: "keeper has no settings to show here.",
      links: [],
      returnTo,
      onLeave: go.leave,
    };
  };

  const within = (): PlaceSaid => ({ reading, face: topFace(true), more: false });

  /** This place while one of its categories is open on the stone. */
  const drilled = (
    id: SettingsStoneCategory,
    title: string,
    hasBody: boolean,
    rows: PlaceRow[],
  ): PlaceVm => {
    return {
      id: ID,
      title: "Settings",
      icon: "gear",
      cloth: "green",
      folders: folders.flatMap(({ link }) => (link === null ? [] : [link])),
      reading,
      face: {
        crumb: title,
        // Keep any fault summary intact so `PlaceStrip` on the org settings folder never loses it.
        lead: faults.length > 0 ? faultsLead(faults) : null,
        acts: [],
        cancel: go.back,
        cancelLabel: "All settings",
        ...(hasBody ? { body: loadSettingsStoneBody, bodyKey: id } : {}),
        rows,
        empty: "",
        links: [],
        onLeave: go.leave,
      },
      ties: [],
      within,
    };
  };

  if (category === HOME_CHOICES && hasHomeChoices(home)) {
    return drilled(HOME_CHOICES, HOME_CHOICES_TITLE, true, []);
  }
  if (activeCategory !== undefined) {
    const hasBody =
      stoneSectionsOf(activeCategory).length > 0 || categoryHasStoneSummary(activeCategory.id);
    return drilled(
      activeCategory.id as SettingsCategoryId,
      activeCategory.title,
      hasBody,
      roomSectionsOf(activeCategory).map((sectionId) => roomSectionRow(sectionId, go)),
    );
  }

  return {
    id: ID,
    title: "Settings",
    icon: "gear",
    cloth: "green",
    folders: folders.flatMap(({ link }) => (link === null ? [] : [link])),
    reading,
    face: topFace(false),
    ties: [],
    within,
  };
}

const go: SettingsGo = {
  section(id) {
    openSetting(id);
  },
  category(id, from = `category:${id}`) {
    const { top, bodyTop } = stoneScroll(ID);
    settingsStoneStore.getState().openCategory(id, from, top, bodyTop);
  },
  back() {
    settingsStoneStore.getState().backToCategories();
  },
  leave() {
    settingsStoneStore.getState().reset();
  },
};

/** Publishes Settings while the map is on screen. */
export function SettingsPlace() {
  const hidden = useHiddenViews().includes("settings");
  useEffect(() => {
    if (hidden) publishPlace(ID, null);
  }, [hidden]);
  return hidden ? null : <SettingsHere />;
}

function SettingsHere() {
  const registry = useShellRegistry((s) => s.registry);
  const capabilities = useCapabilitiesStore((s) => s);
  const home = useHomeStore((s) => s.home);
  const category = useSettingsStone((s) => s.category);
  const returnRow = useSettingsStone((s) => s.returnRow);
  const returnTop = useSettingsStone((s) => s.returnTop);
  const returnBodyTop = useSettingsStone((s) => s.returnBodyTop);
  const returnSeq = useSettingsStone((s) => s.returnSeq);
  const returnTo = useMemo<PlaceReturn | null>(
    () =>
      returnRow !== null && returnSeq > 0
        ? { row: returnRow, top: returnTop, bodyTop: returnBodyTop, seq: returnSeq }
        : null,
    [returnRow, returnTop, returnBodyTop, returnSeq],
  );
  // The organisation's own domain is where its settings are.
  const general = home?.drives.find(({ kind }) => kind === "general")?.domain ?? null;
  const find = useCallback(() => findSettingsFolder(general ?? ""), [general]);
  const { folders } = useDriveFolders(general === null ? null : find);
  const categories = useMemo(
    () => settingsCategories(registry, capabilities),
    [registry, capabilities],
  );
  const hasCategory =
    category === null ||
    (category === HOME_CHOICES && hasHomeChoices(home)) ||
    categories.some((candidate) => candidate.id === category && candidate.sections.length > 0);
  useEffect(() => {
    if (!hasCategory) {
      settingsStoneStore.getState().reset();
    }
  }, [hasCategory]);
  const vm = useMemo(
    () =>
      settingsVm({
        categories,
        home,
        folders,
        category,
        returnTo,
        go,
      }),
    [categories, home, folders, category, returnTo],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      publishPlace(ID, null);
      queueMicrotask(() => {
        if (!mounted.current) settingsStoneStore.getState().reset();
      });
    };
  }, []);
  return null;
}
