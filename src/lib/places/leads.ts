/**
 * Where a row of keeper's own places leads, as data (epic-journey-places, story 7): so what a notice
 * or a conflict says can be derived by a pure function and only the feed opens anything.
 */
import type { PlaceTarget } from "@/components/graph-journey/places/contract";
import { goToView, viewIsThere } from "@/lib/go-to-view";
import type { SettingsSectionId } from "@/lib/settings-categories";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { showEntryInFiles } from "@/lib/stores/files-target";
import type { PrimaryView } from "@/lib/stores/primary-view";
import { askForTexts } from "@/lib/stores/proposed-texts";
import { settingsUiStore } from "@/lib/stores/settings-ui";

export type Lead =
  | { to: "node"; link: string }
  | { to: "place"; id: string }
  | { to: "session"; database: string; sessionId: string }
  | { to: "section"; section: SettingsSectionId }
  /** Where the texts a model proposed for a folder are read and decided, by its node's id. */
  | { to: "texts"; folder: string }
  | { to: "files"; domain: string; drive: string; folder: string; entryId: string }
  | { to: "view"; view: PrimaryView };

/** Open what the map does not draw. A view this device hides is said, and the person stays. */
function open(lead: Exclude<Lead, { to: "node" } | { to: "place" }>): void {
  switch (lead.to) {
    case "session":
      if (goToView("agents")) {
        const { database, sessionId } = lead;
        agentSessionsStore.getState().select({ database, sessionId });
      }
      return;
    case "section":
      // The section is named first: the Settings surface reads it as it comes up.
      if (viewIsThere("settings")) {
        settingsUiStore.getState().revealSection(lead.section);
        goToView("settings");
      }
      return;
    case "texts":
      if (viewIsThere("settings")) {
        askForTexts(lead.folder);
        goToView("settings");
      }
      return;
    case "files": {
      const { domain, drive, folder, entryId } = lead;
      showEntryInFiles({ domain, drive, folder, entryId });
      return;
    }
    case "view":
      goToView(lead.view);
  }
}

export function leadTo(lead: Lead): PlaceTarget {
  if (lead.to === "node") return { to: "node", link: lead.link };
  if (lead.to === "place") return { to: "place", id: lead.id };
  return { to: "elsewhere", run: () => open(lead) };
}
