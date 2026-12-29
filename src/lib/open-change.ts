/**
 * The way to a change a program proposed (all-in-river story 4.5): a notice leads here. On a healthy desktop River the Changes
 * stone opens it whole; everywhere else Settings has the list as ever. It only leads: nothing is approved by a link.
 */
import { openChanges, openSetting } from "@/lib/open-setting";
import { landOnRiverNow } from "@/lib/places/requested-place";
import { CHANGES_PLACE_ID, changesDrill } from "@/lib/stores/changes-stone";
import { settingsUiStore } from "@/lib/stores/settings-ui";

/** Go to the change `id`; `null`: to all that wait. */
export function openChange(id: string | null): void {
  const landed = landOnRiverNow(CHANGES_PLACE_ID, {
    own: true,
    onArrive: () => {
      if (id === null) changesDrill.leave();
      else changesDrill.open(id, id);
    },
  });
  if (landed) settingsUiStore.getState().setSettingsOpen(false);
  else if (id !== null) openChanges([id]);
  else openSetting("local-api");
}
