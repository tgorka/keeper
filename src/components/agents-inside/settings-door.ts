/** The companion's own section of Settings, routed through the shared Settings opener. */
import { openSetting } from "@/lib/open-setting";

export function toCompanionSettings(): void {
  openSetting("companion");
}
