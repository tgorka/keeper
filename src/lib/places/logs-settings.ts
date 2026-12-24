/**
 * The setting of this device's log on the Logs stone (graph-modules E05 S5): whether it is sent once a day,
 * with whose choice that is. The fill of `node/settings/v1`, a chunk of its own that a press loads. A change is
 * written as Settings › About writes it, which reads it anew when it is opened, so both show one value.
 */
import { useEffect, useMemo, useState } from "react";
import { useStore } from "zustand";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { LOG_UPLOAD_KEY, LOG_UPLOAD_LABEL } from "@/lib/device-log";
import { logFailure } from "@/lib/failure";
import { logUploadGet, logUploadSet } from "@/lib/ipc/client";
import { useAccountStore } from "@/lib/stores/account";
import {
  CONFIG_LAYERS_UNREADABLE,
  type ConfigLayersState,
  configLayersStore,
  refreshConfigLayers,
} from "@/lib/stores/config-layers";
import { syncErrorMessage } from "@/lib/stores/sync";
import { useOwnNodes } from "./devices-signal";
import { leadTo } from "./leads";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import { settingLayer } from "./setting-layer";

export interface LogSettingsState {
  /** `null`: it could not be read. */
  daily: boolean | null;
  files: ConfigLayersState;
  /** A person is signed in to an account, which carries it to their other devices. */
  everywhere: boolean;
  nodes?: NodeSlotProps["settings"];
  turn(on: boolean): Promise<string | null>;
}

export function logSettings(state: LogSettingsState): NodeSettings {
  const { daily, files, everywhere, nodes = [], turn } = state;
  const unread = [
    daily === null && "Whether the log is sent daily could not be read.",
    files.error !== null && CONFIG_LAYERS_UNREADABLE,
  ];
  return {
    // Two lines of the stone, no more.
    lead: "The newest 512 KB go to your own drive, masked as the logs you open here.",
    settings:
      daily === null
        ? []
        : [
            {
              id: "daily",
              label: LOG_UPLOAD_LABEL,
              value: daily ? "On" : "Off",
              control: { kind: "switch", on: daily, turn },
              // On until somebody turns it off.
              ...settingLayer(files, LOG_UPLOAD_KEY, !daily, everywhere),
            },
          ],
    links: [
      {
        id: "section",
        verb: "More in",
        title: "Settings",
        icon: "gear",
        target: leadTo({ to: "section", section: "about" }),
      },
      ...configuredBy(nodes),
    ],
    note: unread.filter(Boolean).join(" ") || null,
  };
}

export function LogsSettings({ settings: all }: Pick<NodeSlotProps, "settings">) {
  const nodes = useOwnNodes(all);
  const files = useStore(configLayersStore);
  const everywhere = useAccountStore((s) => s.vm.identity !== null);
  const [read, setRead] = useState<{ daily: boolean | null } | null>(null);
  useEffect(() => {
    let here = true;
    const asked = logUploadGet().catch((raw: unknown) => {
      logFailure("places.logs.upload")(raw);
      return null;
    });
    // Nothing is said before both were asked: a value is never shown without its layer.
    Promise.all([asked, refreshConfigLayers()]).then(([daily]) => {
      if (here) setRead({ daily });
    });
    return () => {
      here = false;
    };
  }, []);
  const said = useMemo(() => {
    if (read === null) return null;
    const turn = (on: boolean) =>
      logUploadSet(on).then(
        // What is in force: a file may have the last word.
        (daily) => {
          setRead({ daily });
          return null;
        },
        (raw: unknown) => {
          logFailure("places.logs.keep")(raw);
          return syncErrorMessage(raw, "keeper could not save this setting.");
        },
      );
    return logSettings({ daily: read.daily, files, everywhere, nodes, turn });
  }, [read, files, everywhere, nodes]);
  useEffect(() => {
    if (said !== null) giveSettings("logs", said);
  }, [said]);
  return null;
}
