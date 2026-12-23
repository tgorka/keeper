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
 * draws.
 *
 * `src/test/contribution-bindings.test.ts` fails on a fill the registry names that this table does not
 * bind, and on a binding nothing names.
 */
import type { SlotFills } from "@/components/layout/slot";
import { CALENDAR_SIGN, INBOX_SIGN, laterCreate, laterFeed } from "@/lib/places/later";
import type { NodeAt } from "@/lib/places/module-nodes";
import { RecordingsPlace } from "@/lib/places/recordings";

/** Where a fill stands: a view speaks from its stone, and for the flag and the strip with it. */
export type NodeSpace = "flag" | "strip" | "stone" | "viewer";

/** What each of the four slots hands every fill. */
export interface NodeSlotProps {
  /** The nodes' `keeper:module`. */
  module: string;
  space: NodeSpace;
  /**
   * The nodes that hold this module's settings: those that lead to it by `keeper:configures`. None is
   * looked for before a module's settings stand on its node (graph-modules 3.4).
   */
  settings: readonly NodeAt[];
  /** Its node in each drive that has one. Empty: no drive is shaped by modules, or none answered yet. */
  at: readonly NodeAt[];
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

/** Slot → fill component id → what is mounted for it. */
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
  "node/settings/v1": {},
  "node/open/v1": {},
};

/** The module a fill is of: `recordings` of `recordings.view`. */
export const moduleOf = (fill: string): string => fill.split(".", 1)[0];
