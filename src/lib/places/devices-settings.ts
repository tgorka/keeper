/**
 * The settings of this device on the Devices stone (graph-modules E05 S1 and S3): the name it goes by, and who
 * gave it that, and whether it shares what it uses. The fill of `node/settings/v1`, a chunk of its own that a
 * press loads. A name is typed in Settings, where Rust says why one is refused. The switch is this device's
 * alone and off until its person turns it on (D-91).
 */
import { useEffect, useMemo, useState } from "react";
import type { PlaceSetting } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import {
  type DeviceNameVm,
  deviceNameGet,
  wireSettingsGet,
  wireSettingsSet,
} from "@/lib/ipc/client";
import { isIpcError } from "@/lib/panel-kinds";
import { usePlatformStore } from "@/lib/stores/platform";
import { syncErrorMessage } from "@/lib/stores/sync";
import { ownDrivesSignal, useOwnNodes } from "./devices-signal";
import { leadTo } from "./leads";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import { ownLayer, THIS_DEVICE } from "./setting-layer";
import { useSignal } from "./signals";

/** Nobody set one: it is what the computer or the phone calls itself. */
export const THE_SYSTEM = "the system";

/** What was read. */
export interface DeviceSettingsRead {
  /** `null`: it could not be read. */
  name: DeviceNameVm | null;
  /** `null` as well; `undefined` on a phone, which tells nobody what it uses. */
  shares?: boolean | null;
}

const HOW_IT_GOES =
  "What it shares goes out once a minute by way of your own drive, where your agents hear it too. The server keeps none of it.";
const NOWHERE = "You have no drive of your own on this device, so nobody is told.";

/**
 * `turn` writes whether this device shares what it uses, and answers why not where it could not. `ownDrives`
 * are the drives it would go by; `null` while they are not known.
 */
export function deviceSettings(
  { name, shares }: DeviceSettingsRead,
  turn: (on: boolean) => Promise<string | null>,
  nodes: NodeSlotProps["settings"] = [],
  ownDrives: readonly string[] | null = null,
): NodeSettings {
  const settings: PlaceSetting[] = [];
  if (name !== null) {
    settings.push({
      id: "name",
      label: "This device's name",
      value: name.name.trim() || "Not known",
      control: null,
      layer: name.source === "you" ? THIS_DEVICE : THE_SYSTEM,
      off: "It is changed in Settings.",
    });
  }
  if (shares != null) {
    settings.push({
      id: "share-figures",
      label: "Tell your other devices what this one uses",
      value: shares ? "On" : "Off",
      control: { kind: "switch", on: shares, turn },
      ...ownLayer(shares),
    });
  }
  const said = [
    name === null && "This device's name could not be read.",
    shares === null && "Whether it shares what it uses could not be read.",
    shares != null && (ownDrives?.length === 0 ? NOWHERE : HOW_IT_GOES),
  ];
  return {
    lead: "Your agents server, your account and your commits know this device by its name.",
    settings,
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
    note: said.filter(Boolean).join(" ") || null,
  };
}

/** `null` where it could not be read, `undefined` in a build that cannot share. */
const sharesNow = (): Promise<boolean | null | undefined> =>
  wireSettingsGet().then(
    ({ shareFigures }) => shareFigures,
    (raw: unknown) => {
      if (isIpcError(raw) && raw.code === "unsupported") return undefined;
      logFailure("places.devices.shares")(raw);
      return null;
    },
  );

export function DevicesSettings({ settings: all }: Pick<NodeSlotProps, "settings">) {
  const settings = useOwnNodes(all);
  const ownDrives = useSignal(ownDrivesSignal).value;
  const phone = usePlatformStore((state) => state.disclosure !== null);
  const [read, setRead] = useState<DeviceSettingsRead | null>(null);
  useEffect(() => {
    let here = true;
    const name = deviceNameGet().catch((raw: unknown) => {
      logFailure("places.devices.name")(raw);
      return null;
    });
    Promise.all([name, phone ? undefined : sharesNow()]).then(([name, shares]) => {
      if (here) setRead({ name, shares });
    });
    return () => {
      here = false;
    };
  }, [phone]);
  const said = useMemo(() => {
    if (read === null) return null;
    /** Written first, and shown once keeper has it. */
    const turn = (shareFigures: boolean) =>
      wireSettingsSet({ shareFigures }).then(
        ({ shareFigures: shares }) => {
          setRead((now) => now && { ...now, shares });
          return null;
        },
        (raw: unknown) => {
          logFailure("places.devices.share")(raw);
          return syncErrorMessage(raw, "keeper could not save this setting.");
        },
      );
    return deviceSettings(read, turn, settings, ownDrives);
  }, [read, settings, ownDrives]);
  useEffect(() => {
    if (said !== null) giveSettings("devices", said);
  }, [said]);
  return null;
}
