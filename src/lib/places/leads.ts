/**
 * Where a row of keeper's own places leads, as data (epic-journey-places, story 7; all-in-river
 * Epic 2, Story 2.2): so what a notice or a conflict says can be derived by a pure function and
 * only the feed opens anything.
 */
import type { PlaceTarget } from "@/components/graph-journey/places/contract";
import { goToView } from "@/lib/go-to-view";
import { openChange } from "@/lib/open-change";
import { openDraft } from "@/lib/open-draft";
import { openEntry } from "@/lib/open-entry";
import { openProposedTexts, openSetting } from "@/lib/open-setting";
import type { SettingsSectionId } from "@/lib/settings-categories";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import type { PrimaryView } from "@/lib/stores/primary-view";

export type Lead =
  | { to: "node"; link: string }
  /** The file itself, over the stone it is pressed on. */
  | { to: "file"; link: string }
  | { to: "place"; id: string }
  | { to: "session"; database: string; sessionId: string }
  | { to: "section"; section: SettingsSectionId }
  /** Where the texts a model proposed for a folder are read and decided (E02-REQ-06, D-85). */
  | {
      to: "texts";
      folder: string;
      domain?: string;
      server?: string;
      link?: string;
      title?: string;
    }
  /** Where a program's draft is read whole and sent; with no id, where all that wait are. */
  | { to: "drafts"; id: string | null }
  /** Where a proposed change is read whole and decided; with no id, where all that wait are. */
  | { to: "changes"; id: string | null }
  | { to: "files"; domain: string; drive: string; folder: string; entryId: string }
  | { to: "view"; view: PrimaryView };

/** Open what the map does not draw. A view this device hides is said, and the person stays. */
function open(lead: Exclude<Lead, { to: "node" | "file" | "place" }>): void {
  switch (lead.to) {
    case "session":
      goToView("agents", () => {
        const { database, sessionId } = lead;
        agentSessionsStore.getState().select({ database, sessionId });
      });
      return;
    case "section":
      openSetting(lead.section);
      return;
    case "texts":
      openProposedTexts(lead);
      return;
    case "drafts":
      openDraft(lead.id);
      return;
    case "changes":
      openChange(lead.id);
      return;
    case "files": {
      const { domain, drive, folder, entryId } = lead;
      void openEntry({ domain, drive, folder, entryId });
      return;
    }
    case "view":
      goToView(lead.view);
  }
}

export function leadTo(lead: Lead): PlaceTarget {
  if (lead.to === "node" || lead.to === "file") return { to: lead.to, link: lead.link };
  if (lead.to === "place") return { to: "place", id: lead.id };
  return { to: "elsewhere", run: () => open(lead) };
}
