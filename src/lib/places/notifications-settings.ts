/**
 * The switches of notifications on the Notifications stone (graph-modules E05 S1), each with whose value it is.
 * The fill of `node/settings/v1`, a chunk of its own that a press loads. A change is written as Settings
 * writes it, which reads it anew when it is opened, so both show one value.
 */
import { useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";
import type { PlaceSetting } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import {
  type DockBadgeMode,
  dockBadgeModeGet,
  dockBadgeModeSet,
  notifyGetPreviewEnabled,
  notifySetPreviewEnabled,
} from "@/lib/ipc/client";
import { useAccountStore } from "@/lib/stores/account";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import {
  CONFIG_LAYERS_UNREADABLE,
  type ConfigLayersState,
  configLayersStore,
  refreshConfigLayers,
} from "@/lib/stores/config-layers";
import { syncErrorMessage } from "@/lib/stores/sync";
import { leadTo } from "./leads";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import { settingLayer } from "./setting-layer";

const BADGES: readonly { id: DockBadgeMode; label: string }[] = [
  { id: "all", label: "All unreads" },
  { id: "mentions", label: "Mentions only" },
  { id: "off", label: "Off" },
];

/** What was read; `null` of what could not be. */
export interface NotificationsRead {
  previews: boolean | null;
  /** `undefined` on a computer, whose dock is no part of notifications in Settings either. */
  badge?: DockBadgeMode | null;
}

export interface NotificationSettingsState extends NotificationsRead {
  files: ConfigLayersState;
  /** A person is signed in to an account, which carries these to their other devices. */
  everywhere: boolean;
  nodes?: NodeSlotProps["settings"];
  put: {
    previews(on: boolean): Promise<string | null>;
    badge(mode: DockBadgeMode): Promise<string | null>;
  };
}

export function notificationSettings(state: NotificationSettingsState): NodeSettings {
  const { previews, badge, files, everywhere, nodes = [], put } = state;
  const settings: PlaceSetting[] = [];
  if (previews !== null) {
    settings.push({
      id: "previews",
      label: "Show message previews",
      value: previews ? "On" : "Off",
      control: { kind: "switch", on: previews, turn: put.previews },
      // On until somebody turns them off.
      ...settingLayer(files, "notify.previews_enabled", !previews, everywhere),
    });
  }
  if (badge != null) {
    settings.push({
      id: "badge",
      label: "App icon badge",
      value: BADGES.find(({ id }) => id === badge)?.label ?? badge,
      control: {
        kind: "choice",
        value: badge,
        options: [...BADGES],
        choose: (id) => put.badge(id as DockBadgeMode),
      },
      ...settingLayer(files, "notify.dock_badge_mode", badge !== "all", everywhere),
    });
  }
  const unread = [
    previews === null && "Whether previews are shown could not be read.",
    badge === null && "What the app icon counts could not be read.",
    files.error !== null && CONFIG_LAYERS_UNREADABLE,
  ];
  return {
    lead: "A notification shows who wrote and in which chat; with previews, a little of the message too.",
    settings,
    links: [
      {
        id: "section",
        verb: "More in",
        title: "Settings",
        icon: "gear",
        target: leadTo({ to: "section", section: "notifications" }),
      },
      ...configuredBy(nodes),
    ],
    note: unread.filter(Boolean).join(" ") || null,
  };
}

/** What was asked, or `null` with the failure in the log. */
const orNull = <T>(source: string, asked: Promise<T>): Promise<T | null> =>
  asked.catch((raw: unknown) => {
    logFailure(source)(raw);
    return null;
  });

export function NotificationsSettings({ settings: nodes }: Pick<NodeSlotProps, "settings">) {
  const phone = useIsReducedCapabilityPlatform();
  const files = useStore(configLayersStore);
  const everywhere = useAccountStore((s) => s.vm.identity !== null);
  const [read, setRead] = useState<NotificationsRead | null>(null);
  useEffect(() => {
    let here = true;
    // Nothing is said before all of it was asked: a value is never shown without its layer.
    Promise.all([
      orNull("places.notifications.previews", notifyGetPreviewEnabled()),
      phone ? orNull("places.notifications.badge", dockBadgeModeGet()) : undefined,
      refreshConfigLayers(),
    ]).then(([previews, badge]) => {
      if (here) setRead({ previews, badge });
    });
    return () => {
      here = false;
    };
  }, [phone]);

  const said = useMemo(() => {
    if (read === null) return null;
    /** Written first, and shown once keeper has it. */
    const kept = (written: Promise<void>, next: Partial<NotificationsRead>) =>
      written.then(
        () => {
          setRead((now) => now && { ...now, ...next });
          return null;
        },
        (raw: unknown) => {
          logFailure("places.notifications.keep")(raw);
          return syncErrorMessage(raw, "keeper could not save this setting.");
        },
      );
    return notificationSettings({
      ...read,
      files,
      everywhere,
      nodes,
      put: {
        previews: (previews) => kept(notifySetPreviewEnabled(previews), { previews }),
        badge: (badge) => kept(dockBadgeModeSet(badge), { badge }),
      },
    });
  }, [read, files, everywhere, nodes]);
  useEffect(() => {
    if (said !== null) giveSettings("notifications", said);
  }, [said]);
  return null;
}
