/**
 * This device on the river map (graph-modules E05 S1): what it and keeper use of it, each figure with its
 * age, on the drives' nodes of the module `devices`. A figure that could not be read says so; it is never
 * a zero. They are read for this window alone: no other device, no drive and no agent hears them (D-82).
 */
import { useEffect, useMemo } from "react";
import type { Live, PlaceRow, PlaceVm } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { formatFileSize } from "@/lib/file-size";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import { usePlatformStore } from "@/lib/stores/platform";
import { ago } from "./ago";
import { DEVICES_SIGN } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import { publishPlace } from "./published";
import { type DeviceRead, deviceSignal, useSignal } from "./signals";
import { settingsIn } from "./within";

const ID = "devices";

const NOT_KNOWN = "not known";
/** For the half second a processor takes to be seen working. */
const READING = "Reading";
const MIB = 1024 ** 2;
const GIB = 1024 ** 3;

/** Memory counted as it is sold: 16 GB is 16 times 1024³. */
function gib(bytes: number): string {
  const value = bytes / GIB;
  return value < 10 ? String(Math.floor(value * 10) / 10) : String(Math.round(value));
}

const memoryWords = (bytes: number): string =>
  bytes < GIB ? `${Math.ceil(bytes / MIB)} MB` : `${gib(bytes)} GB`;

const usedWords = (used: number, total: number | null): string =>
  `${gib(used)}${total === null ? "" : ` of ${gib(total)}`} GB`;

const percent = (value: number): string =>
  value > 0 && value < 1 ? "under 1%" : `${Math.round(value)}%`;

/** The app and its background service together; `null` when neither could be found. */
function keeperWords(processes: DeviceFactsVm["keeper"]): string | null {
  if (processes.length === 0) return null;
  const cpu = processes.reduce((sum, one) => sum + one.cpuPercent, 0);
  const memory = processes.reduce((sum, one) => sum + one.memoryBytes, 0);
  return `${percent(cpu)} of the processor, ${memoryWords(memory)} of memory`;
}

function deviceRows({ facts, failed }: DeviceRead): PlaceRow[] {
  const none = facts === null && !failed ? READING : NOT_KNOWN;
  const {
    cpuPercent = null,
    memoryUsedBytes: used = null,
    memoryTotalBytes: total = null,
  } = facts ?? {};
  const { diskFreeBytes: free = null, diskTotalBytes: disk = null } = facts ?? {};
  return [
    {
      id: "device:cpu",
      title: "Processor",
      detail: cpuPercent === null ? none : `${percent(cpuPercent)} in use`,
      icon: "pulse",
    },
    {
      id: "device:memory",
      title: "Memory",
      detail: used === null ? none : `${usedWords(used, total)} in use`,
      icon: "memory",
    },
    {
      id: "device:disk",
      title: "Disk",
      detail:
        free === null
          ? none
          : `${formatFileSize(free)} free${disk === null ? "" : ` of ${formatFileSize(disk)}`}`,
      icon: "disk",
    },
    {
      id: "device:keeper",
      title: "keeper",
      detail: keeperWords(facts?.keeper ?? []) ?? none,
      icon: "computer",
    },
  ];
}

/** Figures older than this were not read when their turn came. */
const OLD_MS = 15_000;

const ageOf = (facts: DeviceFactsVm, nowMs: number) => Math.max(0, nowMs - facts.atMs);

/** How old the figures are: `Read 4 seconds ago.`, `Last read 8 minutes ago.` */
export function ageWords({ facts, failed, nowMs }: DeviceRead): string | null {
  if (facts === null) return failed ? "What this device uses could not be read." : null;
  const age = ageOf(facts, nowMs);
  return `${age > OLD_MS ? "Last read" : "Read"} ${ago(age)}.`;
}

/** The one figure of a flag and of Activity's line, with its age once it is old. */
function figureWords({ facts, failed, nowMs }: DeviceRead): string {
  if (facts === null) return failed ? "Not known" : READING;
  const { cpuPercent, memoryUsedBytes: used, memoryTotalBytes: total } = facts;
  const figure =
    cpuPercent !== null
      ? `Processor ${percent(cpuPercent)}`
      : used !== null
        ? `Memory ${usedWords(used, total)}`
        : null;
  if (figure === null) return "Not known";
  const age = ageOf(facts, nowMs);
  return age > OLD_MS ? `${figure}, ${ago(age)}` : figure;
}

export interface DevicesState {
  /** `null` where keeper cannot ask: a phone does not say what it uses. */
  device: DeviceRead | null;
  at?: readonly NodeAt[];
  settings?: SettingsHere | null;
}

/** What this device is on the map now; `null` where nothing of it can be read and no drive has its node. */
export function devicesVm({ device, at = [], settings = null }: DevicesState): PlaceVm | null {
  if (device === null && at.length === 0) return null;
  const place: PlaceVm = {
    ...DEVICES_SIGN,
    folders: stonesOf(at, []),
    reading: {
      tone: "quiet",
      text: device === null ? "Not read here" : figureWords(device),
      icon: "computer",
    },
    face: settings?.face ?? {
      lead: "What this device uses now. Only you see it, here.",
      acts: settings === null ? [] : [settings.act],
      rows: device === null ? [] : deviceRows(device),
      empty: "A phone does not tell keeper what it uses.",
      links: [],
      note: device === null ? null : ageWords(device),
    },
    ties: [],
  };
  return {
    ...place,
    // It is no drive's: it stands where a drive has the node, and is named beside no other.
    within: (domains) =>
      at.some(({ domain }) => domains.includes(domain))
        ? { reading: place.reading, face: settingsIn(place.face, domains) }
        : null,
  };
}

const NO_DEVICE: Live<null> = { get: () => null, subscribe: () => () => {} };

export function DevicesPlace({ at }: Pick<NodeSlotProps, "at">) {
  const desktop = usePlatformStore((state) => state.disclosure === null);
  const device = useSignal<DeviceRead | null>(desktop ? deviceSignal : NO_DEVICE);
  const settings = useSettingsHere(ID);
  const vm = useMemo(() => devicesVm({ device, at, settings }), [device, at, settings]);
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
