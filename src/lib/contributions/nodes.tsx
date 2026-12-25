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
import { keptPlaces } from "@/lib/places/kept";
import {
  ACTIVITY_SIGN,
  CALENDAR_SIGN,
  DEVICES_SIGN,
  INBOX_SIGN,
  JOBS_SIGN,
  LOGS_SIGN,
  laterCreate,
  laterFeed,
  laterSettings,
  MEDIA_SIGN,
  NOTIFICATIONS_SIGN,
  RECORDINGS_SIGN,
  SYNC_SIGN,
  TOKENS_SIGN,
  VERSIONS_SIGN,
} from "@/lib/places/later";
import type { NodeAt, SettingsNode } from "@/lib/places/module-nodes";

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

const LateRecordingsPlace = laterFeed<NodeSlotProps>(RECORDINGS_SIGN, async () => ({
  default: (await import("@/lib/places/recordings")).RecordingsPlace,
}));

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

// What keeper does (graph-modules E05): there also where no drive has a node of it, on its own stone.
const LateActivityPlace = laterFeed<NodeSlotProps>(ACTIVITY_SIGN, async () => ({
  default: (await import("@/lib/places/activity")).ActivityPlace,
}));
const LateSyncPlace = laterFeed<NodeSlotProps>(SYNC_SIGN, async () => ({
  default: (await import("@/lib/places/sync")).SyncPlace,
}));
const LateJobsPlace = laterFeed<NodeSlotProps>(JOBS_SIGN, async () => ({
  default: (await import("@/lib/places/jobs")).JobsPlace,
}));
const LateDevicesPlace = laterFeed<NodeSlotProps>(DEVICES_SIGN, async () => ({
  default: (await import("@/lib/places/devices")).DevicesPlace,
}));
const LateTokensPlace = laterFeed<NodeSlotProps>(TOKENS_SIGN, async () => ({
  default: (await import("@/lib/places/tokens")).TokensPlace,
}));
const LateLogsPlace = laterFeed<NodeSlotProps>(LOGS_SIGN, async () => ({
  default: (await import("@/lib/places/logs")).LogsPlace,
}));

// Old versions (graph-modules E09 S5): on their own node under `settings`, and where a drive has `media`.
const oldVersions = () => import("@/lib/places/old-versions");
const LateVersionsPlace = laterFeed<NodeSlotProps>(VERSIONS_SIGN, async () => ({
  default: (await oldVersions()).VersionsPlace,
}));
const LateMediaPlace = laterFeed<NodeSlotProps>(
  MEDIA_SIGN,
  async () => ({ default: (await oldVersions()).MediaPlace }),
  ({ at }) => at.length > 0,
);

/** What was seen is kept with the pins: the one feed that writes there. */
const LateNotificationsPlace = laterFeed<NodeSlotProps>(NOTIFICATIONS_SIGN, async () => {
  const { NotificationsPlace } = await import("@/lib/places/notifications");
  return { default: ({ at }) => <NotificationsPlace kept={keptPlaces} at={at} /> };
});

/** A module's settings, mounted while they are open: said by `giveSettings` (`module-settings.ts`). */
export const NODE_SETTINGS_SLOT = "node/settings/v1";

/**
 * Slot → fill component id → what is mounted for it beside the map. The fills of `node/open/v1` are bound
 * where they are drawn (`node-open.tsx`), which a press loads: here they would be the map's own weight.
 */
export const NODE_SLOTS: Readonly<Record<string, SlotFills<NodeSlotProps>>> = {
  [NODE_VIEW_SLOT]: {
    "recordings.view": LateRecordingsPlace,
    "calendar.view": LateCalendarPlace,
    "inbox.view": LateInboxPlace,
    "activity.view": LateActivityPlace,
    "sync.view": LateSyncPlace,
    "devices.view": LateDevicesPlace,
    "tokens.view": LateTokensPlace,
    "logs.view": LateLogsPlace,
    "jobs.view": LateJobsPlace,
    "notifications.view": LateNotificationsPlace,
    "media.view": LateMediaPlace,
    "versions.view": LateVersionsPlace,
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
    "sync.settings": laterSettings<NodeSlotProps>("sync", async () => ({
      default: (await import("@/lib/places/sync-settings")).SyncSettings,
    })),
    "devices.settings": laterSettings<NodeSlotProps>("devices", async () => ({
      default: (await import("@/lib/places/devices-settings")).DevicesSettings,
    })),
    "logs.settings": laterSettings<NodeSlotProps>("logs", async () => ({
      default: (await import("@/lib/places/logs-settings")).LogsSettings,
    })),
    "notifications.settings": laterSettings<NodeSlotProps>("notifications", async () => ({
      default: (await import("@/lib/places/notifications-settings")).NotificationsSettings,
    })),
    "media.settings": laterSettings<NodeSlotProps>("media", async () => ({
      default: (await import("@/lib/places/old-versions-settings")).MediaSettings,
    })),
  },
};

/** The module a fill is of: `recordings` of `recordings.view`. */
export const moduleOf = (fill: string): string => fill.split(".", 1)[0];
