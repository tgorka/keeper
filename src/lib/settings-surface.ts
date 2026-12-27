/**
 * Authoritative placement of every Settings section on the River (all-in-river Epic 2, Story 2.1):
 * `"stone"` sections render inline on the ordinary Settings stone; `"room"` sections open in the
 * Settings room over the River (`design.md` § Settings & Section assignments).
 *
 * Kept dependency-free (type-only imports) so `src/lib/places/settings.tsx` can import it inside
 * `journey lazy JS` without pulling any Settings UI component into the map's initial load.
 */
import type { RegistryCategoryVm } from "@/lib/ipc/gen/RegistryCategoryVm";
import type { SettingsCategoryId, SettingsSectionId } from "@/lib/settings-categories";

/**
 * Home's own choices on the Settings stone: the channel, the features and what could not be used
 * (all-in-river E02-REQ-08). No category of the registry has them, as only a device in an
 * organisation does, and Settings itself leaves them to Home.
 */
export const HOME_CHOICES = "home";

/** What the Settings stone may be drilled into. */
export type SettingsStoneCategory = SettingsCategoryId | typeof HOME_CHOICES;

/** Where a Settings section renders on the River: inline on the stone, or in the Settings room. */
export type SettingsSurface = "stone" | "room";

/** Surface assignment for all 29 registered `SettingsSectionId`s (`settings-surface.test.ts` pins it). */
export const SETTINGS_SURFACE: Readonly<Record<SettingsSectionId, SettingsSurface>> = {
  account: "room",
  "device-name": "stone",
  encryption: "room",
  setup: "room",
  notifications: "stone",
  background: "stone",
  "default-agent": "stone",
  "agents-server": "room",
  "local-api": "room",
  companion: "room",
  "agent-instances": "room",
  "always-allowed": "room",
  "old-agent-rooms": "room",
  voice: "stone",
  capture: "stone",
  "notes-search": "stone",
  search: "stone",
  "model-providers": "room",
  sync: "room",
  connections: "room",
  jobs: "room",
  recording: "stone",
  transcription: "room",
  shortcuts: "room",
  privacy: "stone",
  storage: "stone",
  diagnostics: "room",
  about: "room",
  "config-sources": "room",
};

/** Whether `id` renders on the Settings stone or opens in the Settings room. */
export function settingsSurfaceOf(id: SettingsSectionId): SettingsSurface {
  return SETTINGS_SURFACE[id];
}

/**
 * Categories that draw a read-only summary on the Settings stone even when all of their full
 * sections open in the Settings room (`about` shows current version and update status inline).
 */
export function categoryHasStoneSummary(id: SettingsCategoryId | string): boolean {
  return id === "about";
}

/** Section ids in `category` that render inline on the Settings stone, in registry order. */
export function stoneSectionsOf(
  category: Pick<RegistryCategoryVm, "sections">,
): SettingsSectionId[] {
  return category.sections
    .map((section) => section.id as SettingsSectionId)
    .filter((id) => SETTINGS_SURFACE[id] === "stone");
}

/** Section ids in `category` that open in the Settings room, in registry order. */
export function roomSectionsOf(
  category: Pick<RegistryCategoryVm, "sections">,
): SettingsSectionId[] {
  return category.sections
    .map((section) => section.id as SettingsSectionId)
    .filter((id) => SETTINGS_SURFACE[id] === "room");
}

/**
 * Whether pressing `category` on the Settings stone opens the Settings room directly instead of
 * drilling in on the stone: true iff the category has 0 stone sections, no stone summary (`about`),
 * and exactly 1 room section (e.g. `shortcuts`, `advanced`).
 */
export function categoryOpensDirectlyInRoom(
  category: Pick<RegistryCategoryVm, "id" | "sections">,
): boolean {
  if (categoryHasStoneSummary(category.id)) {
    return false;
  }
  return stoneSectionsOf(category).length === 0 && roomSectionsOf(category).length === 1;
}
