/**
 * Which category of Settings each section sits in (Epic 102, Story 102.8).
 *
 * Settings was one long scroll of every section; it is now a short list of
 * categories, each showing only its own sections. The regrouping is pure UI: a
 * section is the same component reading and writing the same keys wherever it
 * sits, so nothing here can change what syncs (the owner's "but still
 * everything synced").
 *
 * The table itself is the shell registry's since story 124.2: the `app`
 * module declares the categories, their titles and their sections' order in
 * `keeper-app-api`, and the pane's left list on a desktop, the drill-in list on
 * a phone and the dialog all read it from the registry store — so a section
 * cannot be in a category on one surface and missing from it on the other.
 * Account comes first because an account is how settings arrive on a device
 * (UX-DR116).
 */

import type { SettingsCategoryId } from "@/lib/ipc/gen/SettingsCategoryId";
import type { SettingsSectionId } from "@/lib/ipc/gen/SettingsSectionId";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

/**
 * Generated from the `app` module's `SettingsSectionId` and
 * `SettingsCategoryId` enums in `keeper-app-api` (story 124.1): the ids its
 * contributions carry, which deep links (`revealSection`) name.
 */
export type { SettingsCategoryId, SettingsSectionId };

/** The category `section` sits in, as the shell registry declares it. */
export function categoryOf(section: SettingsSectionId): SettingsCategoryId {
  const found = shellRegistryStore
    .getState()
    .registry?.categories.find((category) =>
      category.sections.some((entry) => entry.id === section),
    );
  // Unreachable while every id is declared, which the binding test pins; the
  // account category is the honest place to land if it ever is not.
  return (found?.id as SettingsCategoryId | undefined) ?? "account";
}
