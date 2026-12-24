/**
 * What this device keeps of each drive, on the Sync stone (graph-modules E05 S1): its folder here, the files
 * it holds, and when it lets files go again, each with whose choice that is. The fill of `node/settings/v1`,
 * a chunk of its own that a press loads. All of it is this device's alone. The folder and what is pinned
 * are chosen in Files; for the release keeper has no switch of its own yet.
 */
import { useEffect, useMemo } from "react";
import type { PlaceSetting } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import type { DriveSyncVm } from "@/lib/ipc/gen/DriveSyncVm";
import { leadTo } from "./leads";
import { configuredBy, giveSettings, type NodeSettings } from "./module-settings";
import { ownLayer, unknownLayer } from "./setting-layer";
import { SYNC_NOT_READ, syncSignal, useSignal } from "./signals";
import { listedDrives, type SyncRead } from "./sync-state";

const IN_FILES = "It is chosen in Files.";
const NO_SWITCH = "keeper has no switch for it yet.";

/** Rust's line without the name it begins with: the setting has that one. */
const release = ({ releaseSentence }: DriveSyncVm): string => {
  const said = releaseSentence.replace(/^Release:\s*/, "");
  return said.charAt(0).toUpperCase() + said.slice(1);
};

function driveSettings(domain: string, name: string, drive: DriveSyncVm): PlaceSetting[] {
  const { card, folderLine, hasFolder, holdingsSentence } = drive;
  const base = { drive: { domain }, control: null, off: IN_FILES };
  const id = `${domain}/${drive.drive}`;
  return [
    {
      ...base,
      id: `folder:${id}`,
      label: `Folder of ${name}`,
      value: folderLine,
      layer: ownLayer(hasFolder).layer,
    },
    {
      ...base,
      id: `kept:${id}`,
      label: `Kept of ${name}`,
      value: holdingsSentence,
      // What nobody pinned came as it was opened, which is keeper's own way.
      layer: ownLayer(card.pinned > 0).layer,
    },
    {
      ...base,
      off: NO_SWITCH,
      id: `release:${id}`,
      label: `Release in ${name}`,
      // A choice that does not read is none, and is not said to be keeper's.
      value: card.modeSentence ?? release(drive),
      layer: (card.modeSentence === null ? ownLayer(card.mode !== null) : unknownLayer).layer,
    },
  ];
}

export function syncSettings(read: SyncRead, nodes: NodeSlotProps["settings"] = []): NodeSettings {
  const { vm, failed } = read;
  return {
    lead: "What this device keeps of each drive. Another device keeps what is chosen there.",
    settings: listedDrives(read).flatMap(({ domain, drive, name }) =>
      drive === null ? [] : driveSettings(domain.domain, name, drive),
    ),
    links: [
      {
        id: "files",
        verb: "Chosen in",
        title: "Files",
        icon: "folder",
        target: leadTo({ to: "view", view: "files" }),
      },
      {
        id: "connections",
        verb: "Follows by",
        title: "Connections",
        icon: "gear",
        target: leadTo({ to: "section", section: "connections" }),
      },
      ...configuredBy(nodes),
    ],
    note:
      failed === null
        ? null
        : vm === null
          ? SYNC_NOT_READ
          : "This could not be read again: it is as it was read last.",
  };
}

export function SyncSettings({ settings }: Pick<NodeSlotProps, "settings">) {
  const read = useSignal(syncSignal);
  const said = useMemo(
    () => (read.vm === null && read.failed === null ? null : syncSettings(read, settings)),
    [read, settings],
  );
  useEffect(() => {
    if (said !== null) giveSettings("sync", said);
  }, [said]);
  return null;
}
