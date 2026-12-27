/** The companion's own section of Settings, named before the view comes up, as every way there does. */
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";

export function toCompanionSettings(): void {
  if (!viewIsThere("settings")) return;
  settingsUiStore.getState().revealSection("companion");
  goToView("settings");
}
