/**
 * The settings of this device on the Devices stone (graph-modules E05 S1): the name it goes by, and who gave
 * it that. The fill of `node/settings/v1`, a chunk of its own that a press loads. A name is typed in Settings,
 * where Rust says why one is refused.
 */
import { useEffect, useState } from "react";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import { type DeviceNameVm, deviceNameGet } from "@/lib/ipc/client";
import { useOwnNodes } from "./devices-signal";
import { leadTo } from "./leads";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import { THIS_DEVICE } from "./setting-layer";

/** Nobody set one: it is what the computer or the phone calls itself. */
export const THE_SYSTEM = "the system";

/** `null`: the name could not be read. */
export function deviceSettings(
  name: DeviceNameVm | null,
  nodes: NodeSlotProps["settings"] = [],
): NodeSettings {
  return {
    lead: "Your agents server, your account and your commits know this device by its name.",
    settings:
      name === null
        ? []
        : [
            {
              id: "name",
              label: "This device's name",
              value: name.name.trim() || "Not known",
              control: null,
              layer: name.source === "you" ? THIS_DEVICE : THE_SYSTEM,
              off: "It is changed in Settings.",
            },
          ],
    links: [
      {
        id: "section",
        verb: "Changed in",
        title: "Settings",
        icon: "gear",
        target: leadTo({ to: "section", section: "device-name" }),
      },
      ...configuredBy(nodes),
    ],
    note: name === null ? "This device's name could not be read." : null,
  };
}

export function DevicesSettings({ settings: all }: Pick<NodeSlotProps, "settings">) {
  const settings = useOwnNodes(all);
  const [read, setRead] = useState<{ name: DeviceNameVm | null } | null>(null);
  useEffect(() => {
    let here = true;
    deviceNameGet().then(
      (name) => {
        if (here) setRead({ name });
      },
      (raw: unknown) => {
        logFailure("places.devices.name")(raw);
        if (here) setRead({ name: null });
      },
    );
    return () => {
      here = false;
    };
  }, []);
  useEffect(() => {
    if (read !== null) giveSettings("devices", deviceSettings(read.name, settings));
  }, [read, settings]);
  return null;
}
