/**
 * What the Devices stone reads besides this device's own figures (graph-modules E05 S2): the person's devices,
 * as the directory of their agents server has them, and which drives are the person's own. Both are streams
 * keeper has already, each one signal for all who listen.
 */
import { useMemo } from "react";
import {
  type HqStatusVm,
  hqDomainsSubscribe,
  hqDomainsUnsubscribe,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import type { DomainsVm } from "@/lib/ipc/gen/DomainsVm";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import type { NodeAt } from "./module-nodes";
import { streamed, useSignal } from "./signals";

/** The person's devices, and what this one is to the server that lists them. */
export interface MyDevices {
  phase: HqStatusVm["phase"];
  /** The name the server knows this device by; `null` where it knows none. */
  here: string | null;
  /** This one first, then the others by name, and the removed ones last. */
  devices: HqDeviceVm[];
}

const byName = (a: HqDeviceVm, b: HqDeviceVm): number =>
  a.name.localeCompare(b.name, undefined, { numeric: true }) || (a.clientId < b.clientId ? -1 : 1);

/** This device first, whatever became of it; then those in use, then the removed ones, each by name. */
export function inOrder(devices: readonly HqDeviceVm[]): HqDeviceVm[] {
  const rank = ({ thisDevice, revoked }: HqDeviceVm) => (thisDevice ? 0 : revoked ? 2 : 1);
  return [...devices].sort((a, b) => rank(a) - rank(b) || byName(a, b));
}

/** Nothing else of the status: what waits to be sent changes with every message, and is not told here. */
export const myDevices = ({ phase, device, devices }: HqStatusVm): MyDevices => ({
  phase,
  here: device?.name ?? null,
  devices: inOrder(devices),
});

export const myDevicesSignal = streamed<MyDevices>(
  "places.devices.mine",
  { phase: "noServer", here: null, devices: [] },
  "Your other devices could not be read.",
  (hear) => hqStatusSubscribe((status) => hear(myDevices(status))),
  hqStatusUnsubscribe,
);

/**
 * The drives that are the person's own: personal ones whose directory names this person and no other. The
 * kind alone does not say whose a drive is: a person may be a member of somebody else's.
 */
export const ownDrives = ({ domains }: DomainsVm): string[] =>
  domains
    .filter(({ kind, members }) => kind === "personal" && members?.length === 1 && members[0].me)
    .map(({ name }) => name);

export const ownDrivesSignal = streamed<string[]>(
  "places.devices.own",
  [],
  "Your drives could not be read.",
  (hear) => hqDomainsSubscribe((domains) => hear(ownDrives(domains))),
  hqDomainsUnsubscribe,
);

/** Of some nodes those on the person's own drives; none while nobody said which these are. */
export function useOwnNodes<T extends NodeAt>(at: readonly T[]): readonly T[] {
  const own = useSignal(ownDrivesSignal).value;
  return useMemo(() => at.filter(({ domain }) => own?.includes(domain)), [at, own]);
}
