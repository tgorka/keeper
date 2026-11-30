/**
 * Cross-checks the committed shell-registry snapshot against today's hand-written
 * view and settings tables (story 124.1-AC1). Reads today's real tables directly,
 * not copies, and is deleted along with those tables in story 124.2.
 */

import { cleanup, render } from "@testing-library/react";
import { icons } from "lucide-react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { sidebarViews } from "@/components/layout/sidebar-pane";
import { SettingsDialog } from "@/components/settings/settings-dialog";
import type { CapabilitiesVm, ShellRegistryVm } from "@/lib/ipc/client";
import type { Condition } from "@/lib/ipc/gen/Condition";
import { SETTINGS_CATEGORIES } from "@/lib/settings-categories";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import snapshotJson from "../../catalogue/shell-registry.json";

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return Object.fromEntries(
    Object.entries(actual).map(([name, value]) => [
      name,
      typeof value === "function" ? vi.fn(() => new Promise(() => {})) : value,
    ]),
  );
});

vi.mock("@tauri-apps/api/app", () => ({
  getVersion: vi.fn(() => new Promise(() => {})),
}));

vi.mock("@tauri-apps/plugin-updater", () => ({
  check: vi.fn(() => new Promise(() => {})),
}));

vi.mock("@tauri-apps/plugin-process", () => ({
  relaunch: vi.fn(() => new Promise(() => {})),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(() => new Promise(() => {})),
  save: vi.fn(() => new Promise(() => {})),
  message: vi.fn(() => new Promise(() => {})),
  ask: vi.fn(() => new Promise(() => {})),
  confirm: vi.fn(() => new Promise(() => {})),
}));

const SNAPSHOT = snapshotJson as ShellRegistryVm;

type IconName = keyof typeof icons;
type IconComponent = (typeof icons)[IconName];

function isIconName(name: string): name is IconName {
  return Object.getOwnPropertyDescriptor(icons, name) !== undefined;
}

function lucide(kebabId: string): IconComponent | undefined {
  const pascal = kebabId
    .split("-")
    .map((segment) => segment.slice(0, 1).toUpperCase() + segment.slice(1))
    .join("");
  return isIconName(pascal) ? icons[pascal] : undefined;
}

function holds(condition: Condition, capabilities: CapabilitiesVm, desktop: boolean): boolean {
  const capabilityOk = condition.capability === null || capabilities[condition.capability];
  const tierOk = condition.tier === null || desktop;
  return capabilityOk && tierOk;
}

afterEach(() => {
  cleanup();
  capabilitiesStore.setState({
    capabilities: DEFAULT_CAPABILITIES,
    hydrated: false,
  });
});

describe("the registry snapshot equals today's tables (124.1-AC1)", () => {
  it("views: for all 16 combinations of recording, sync, notes, sessions, the present views equal sidebarViews row for row", () => {
    for (let bits = 0; bits < 16; bits += 1) {
      const caps: CapabilitiesVm = {
        ...DEFAULT_CAPABILITIES,
        recording: (bits & 1) !== 0,
        sync: (bits & 2) !== 0,
        notes: (bits & 4) !== 0,
        sessions: (bits & 8) !== 0,
      };
      const expected = sidebarViews(caps).map((row) => ({
        id: row.view,
        title: row.label,
        icon: row.icon,
      }));
      const actual = SNAPSHOT.views
        .filter((view) => holds(view.condition, caps, true))
        .map((view) => ({
          id: view.id,
          title: view.title,
          icon: lucide(view.icon),
        }));

      const label = `bits=${bits}`;
      expect(actual, label).toEqual(expected);
      for (const [index, row] of actual.entries()) {
        expect(row.icon, `${label} view=${row.id}`).toBeDefined();
        expect(row.icon, `${label} view=${row.id}`).toBe(expected[index]?.icon);
      }
    }
  });

  it("categories: ids, titles and sections in order equal SETTINGS_CATEGORIES", () => {
    const actual = SNAPSHOT.categories.map((category) => ({
      id: category.id,
      title: category.title,
      sections: category.sections.map((section) => section.id),
    }));
    const expected = SETTINGS_CATEGORIES.map((category) => ({
      id: category.id,
      title: category.title,
      sections: [...category.sections],
    }));

    expect(actual).toEqual(expected);
  });

  it("sections: for every reachable combination of the flags and tier SettingsBody reads, the present sections equal the drawn ones", () => {
    type SectionCase = {
      label: string;
      caps: CapabilitiesVm;
      desktop: boolean;
    };

    const cases: SectionCase[] = [];

    for (let bits = 0; bits < 32; bits += 1) {
      const caps: CapabilitiesVm = {
        ...DEFAULT_CAPABILITIES,
        trayIcon: true,
        globalHotkey: (bits & 1) !== 0,
        recording: (bits & 2) !== 0,
        launchAtLogin: (bits & 4) !== 0,
        transcription: (bits & 8) !== 0,
        sync: (bits & 16) !== 0,
      };
      cases.push({
        label: `desktop bits=${bits}`,
        caps,
        desktop: true,
      });
    }

    for (const sync of [false, true]) {
      const caps: CapabilitiesVm = {
        ...DEFAULT_CAPABILITIES,
        sync,
      };
      cases.push({
        label: `reduced sync=${String(sync)}`,
        caps,
        desktop: false,
      });
    }

    for (const { label, caps, desktop } of cases) {
      capabilitiesStore.getState().applySnapshot(caps);
      render(<SettingsDialog open onOpenChange={() => {}} />);

      const drawn = Array.from(document.querySelectorAll("[data-settings-section]")).map((el) =>
        el.getAttribute("data-settings-section"),
      );
      const expected = SNAPSHOT.categories
        .flatMap((category) => category.sections)
        .filter((section) => holds(section.condition, caps, desktop))
        .map((section) => section.id);

      expect(drawn, label).toEqual(expected);
      cleanup();
    }
  }, 60_000);
});
