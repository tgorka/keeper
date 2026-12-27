import { describe, expect, it } from "vitest";
import { SETTINGS_SECTIONS } from "@/lib/contributions/settings";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import type { SettingsSectionId } from "@/lib/settings-categories";
import {
  categoryHasStoneSummary,
  categoryOpensDirectlyInRoom,
  roomSectionsOf,
  SETTINGS_SURFACE,
  settingsSurfaceOf,
  stoneSectionsOf,
} from "@/lib/settings-surface";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";

const SNAPSHOT = SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm;
const ALL_DECLARED_SECTIONS = SNAPSHOT.categories.flatMap((category) =>
  category.sections.map((section) => section.id as SettingsSectionId),
);

const EXPECTED_STONE: readonly SettingsSectionId[] = [
  "device-name",
  "notifications",
  "background",
  "default-agent",
  "voice",
  "capture",
  "notes-search",
  "search",
  "recording",
  "privacy",
  "storage",
];

const EXPECTED_ROOM: readonly SettingsSectionId[] = [
  "account",
  "encryption",
  "setup",
  "agents-server",
  "local-api",
  "companion",
  "agent-instances",
  "always-allowed",
  "old-agent-rooms",
  "model-providers",
  "sync",
  "connections",
  "jobs",
  "transcription",
  "shortcuts",
  "diagnostics",
  "about",
  "config-sources",
];

describe("SETTINGS_SURFACE (all-in-river E02-REQ-01)", () => {
  it("maps every declared section in the shell registry and every binding in SETTINGS_SECTIONS", () => {
    const surfaceKeys = Object.keys(SETTINGS_SURFACE).sort();
    expect(surfaceKeys).toEqual([...ALL_DECLARED_SECTIONS].sort());
    expect(surfaceKeys).toEqual(Object.keys(SETTINGS_SECTIONS).sort());
    expect(surfaceKeys).toHaveLength(29);
  });

  it("matches the 11 stone sections and 18 room sections from design.md", () => {
    const stone = ALL_DECLARED_SECTIONS.filter((id) => settingsSurfaceOf(id) === "stone");
    const room = ALL_DECLARED_SECTIONS.filter((id) => settingsSurfaceOf(id) === "room");
    expect(stone).toEqual(EXPECTED_STONE);
    expect(room).toEqual(EXPECTED_ROOM);
    expect(stone).toHaveLength(11);
    expect(room).toHaveLength(18);
  });

  it("partitions each category cleanly and opens only single-section room-only categories directly", () => {
    const categoryOf = (id: string) => {
      const found = SNAPSHOT.categories.find((category) => category.id === id);
      if (found === undefined) throw new Error(`missing category ${id}`);
      return found;
    };

    expect(stoneSectionsOf(categoryOf("account"))).toEqual(["device-name"]);
    expect(roomSectionsOf(categoryOf("account"))).toEqual(["account", "encryption", "setup"]);
    expect(categoryOpensDirectlyInRoom(categoryOf("account"))).toBe(false);

    expect(stoneSectionsOf(categoryOf("notifications"))).toEqual(["notifications", "background"]);
    expect(roomSectionsOf(categoryOf("notifications"))).toEqual([]);
    expect(categoryOpensDirectlyInRoom(categoryOf("notifications"))).toBe(false);

    expect(stoneSectionsOf(categoryOf("sync"))).toEqual([]);
    expect(roomSectionsOf(categoryOf("sync"))).toEqual(["sync", "connections", "jobs"]);
    expect(categoryOpensDirectlyInRoom(categoryOf("sync"))).toBe(false);

    expect(stoneSectionsOf(categoryOf("about"))).toEqual([]);
    expect(roomSectionsOf(categoryOf("about"))).toEqual(["about"]);
    expect(categoryHasStoneSummary("about")).toBe(true);
    expect(categoryOpensDirectlyInRoom(categoryOf("about"))).toBe(false);

    expect(categoryOpensDirectlyInRoom(categoryOf("shortcuts"))).toBe(true);
    expect(categoryOpensDirectlyInRoom(categoryOf("advanced"))).toBe(true);

    // An empty category never opens directly.
    expect(categoryOpensDirectlyInRoom({ id: "shortcuts", sections: [] })).toBe(false);

    // Recording & transcription with only transcription present becomes single-section room-only.
    const recording = categoryOf("recording");
    expect(categoryOpensDirectlyInRoom(recording)).toBe(false);
    expect(
      categoryOpensDirectlyInRoom({
        id: "recording",
        sections: recording.sections.filter((section) => section.id === "transcription"),
      }),
    ).toBe(true);
  });
});
