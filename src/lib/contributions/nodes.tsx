/**
 * What stands on a node of the river map, by its module (graph-modules E03, MA/AD-9).
 *
 * A node says its module in `keeper:module`. Whatever keeper has for that module is bound here, in
 * the four slots the registry declares for a node (`keeper-app-api`), and picked by the module's id
 * alone: a fill is called `<module>.view`, `.create`, `.settings` or `.open`. A module nothing here is
 * called after is a plain list on the map.
 *
 * A view, a new action and settings are data: their fills render nothing and publish, as every place
 * does (`src/lib/places/feeds.tsx`, D-49), so the map holds no code of a feature. Only `node/open/v1`
 * draws, in a viewer of its own over the map (`node-open.tsx`).
 *
 * `src/test/contribution-bindings.test.ts` fails on a fill the registry names that this table does not
 * bind, and on a binding nothing names.
 */
import type { Opened } from "@/components/graph-journey/places/contract";
import type { SlotFills } from "@/components/layout/slot";
import {
  CALENDAR_SIGN,
  INBOX_SIGN,
  laterCreate,
  laterFeed,
  laterSettings,
} from "@/lib/places/later";
import type { NodeAt, SettingsNode } from "@/lib/places/module-nodes";
import { RecordingsPlace } from "@/lib/places/recordings";

/** Where a fill stands: a view speaks from its stone, and for the flag and the strip with it. */
export type NodeSpace = "flag" | "strip" | "stone" | "viewer";

/** What each of the four slots hands every fill. */
export interface NodeSlotProps {
  /** The nodes' `keeper:module`. */
  module: string;
  space: NodeSpace;
  /**
   * The nodes that hold this module's settings: those that lead to it by `keeper:configures`. They are
   * looked for when somebody opens the settings, and only the fill of those is given them.
   */
  settings: readonly SettingsNode[];
  /**
   * Its node in each drive that has one. Empty: no drive is shaped by modules, or none answered yet. For a
   * fill of `node/open/v1` it is the node opened, where the map opened one (`source.open`).
   */
  at: readonly NodeAt[];
  /**
   * What a person opened: only a fill of `node/open/v1` is given it, and draws that. What a module opens
   * may have no node.
   */
  opened?: Opened;
}

/** Its code comes once the map has drawn, and only where a drive has the module's node. */
const LateCalendarPlace = laterFeed<NodeSlotProps>(
  CALENDAR_SIGN,
  async () => ({ default: (await import("@/lib/places/calendar")).CalendarPlace }),
  ({ at }) => at.length > 0,
);

/** What a module says on its node. */
export const NODE_VIEW_SLOT = "node/view/v1";
/** What a module can make new there: said by `giveCreate` (`published.ts`), put on the stone by its view. */
export const NODE_CREATE_SLOT = "node/create/v1";

/** Its code comes once the map has drawn, and only where a drive has an inbox. */
const LateInboxPlace = laterFeed<NodeSlotProps>(
  INBOX_SIGN,
  async () => ({ default: (await import("@/lib/places/inbox")).InboxPlace }),
  ({ at }) => at.length > 0,
);

/** A module's settings, mounted while they are open: said by `giveSettings` (`module-settings.ts`). */
export const NODE_SETTINGS_SLOT = "node/settings/v1";

/**
 * Slot → fill component id → what is mounted for it beside the map. The fills of `node/open/v1` are bound
 * where they are drawn (`node-open.tsx`), which a press loads: here they would be the map's own weight.
 */
export const NODE_SLOTS: Readonly<Record<string, SlotFills<NodeSlotProps>>> = {
  [NODE_VIEW_SLOT]: {
    "recordings.view": RecordingsPlace,
    "calendar.view": LateCalendarPlace,
    "inbox.view": LateInboxPlace,
  },
  [NODE_CREATE_SLOT]: {
    "recordings.create": laterCreate<NodeSlotProps>(
      "recordings",
      { id: "new", label: "New recording", icon: "mic" },
      async () => ({ default: (await import("@/lib/places/recordings-create")).RecordingsCreate }),
    ),
  },
  [NODE_SETTINGS_SLOT]: {
    "recordings.settings": laterSettings<NodeSlotProps>("recordings", async () => ({
      default: (await import("@/lib/places/recordings-settings")).RecordingsSettings,
    })),
  },
};

/** The module a fill is of: `recordings` of `recordings.view`. */
export const moduleOf = (fill: string): string => fill.split(".", 1)[0];
