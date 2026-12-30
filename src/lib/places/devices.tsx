/**
 * The person's devices on the river map (graph-modules E05 S1 to S3): this one first, with what it and
 * keeper use of it, then the others by name, each with the figures it shares now. They stand on the nodes
 * of the module `devices` in the person's own drive alone, never in one of several people (D-86). A figure
 * that could not be read says so; it is never a zero. The figures here are read for this window alone
 * (D-82). They leave this device only while the person shares them, and never by way of this stone (D-91).
 */
import { useEffect, useMemo } from "react";
import type { Live, PlaceRow, PlaceVm } from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { formatFileSize } from "@/lib/file-size";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import type { DeviceFiguresVm } from "@/lib/ipc/gen/DeviceFiguresVm";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import type { HqSharing } from "@/lib/ipc/gen/HqSharing";
import { usePlatformStore } from "@/lib/stores/platform";
import { ago } from "./ago";
import {
  deviceSourceSignal,
  type SourceRead,
  sourceRows,
  sourceWarnings,
  withSource,
} from "./device-source";
import { type MyDevices, myDevicesSignal, useOwnNodes } from "./devices-signal";
import { DEVICES_SIGN } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import { publishPlace } from "./published";
import { type DeviceRead, deviceSignal, type Heard, useSignal } from "./signals";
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

/** What a device uses, this one's or another's. Of keeper it is all its programs together. */
type Figures = Omit<DeviceFiguresVm, "atMs">;

const NO_FIGURES: Figures = {
  cpuPercent: null,
  memoryUsedBytes: null,
  memoryTotalBytes: null,
  diskFreeBytes: null,
  diskTotalBytes: null,
  keeperCpuPercent: null,
  keeperMemoryBytes: null,
};

/** The app and its background service together; not known when neither could be found. */
function figuresOf({ keeper, ...device }: DeviceFactsVm): Figures {
  const sum = (of: (one: DeviceFactsVm["keeper"][number]) => number) =>
    keeper.length === 0 ? null : keeper.reduce((total, one) => total + of(one), 0);
  return {
    ...device,
    keeperCpuPercent: sum(({ cpuPercent }) => cpuPercent),
    keeperMemoryBytes: sum(({ memoryBytes }) => memoryBytes),
  };
}

const keeperWords = (cpu: number | null, memory: number | null): string | null =>
  cpu === null || memory === null
    ? null
    : `${percent(cpu)} of the processor, ${memoryWords(memory)} of memory`;

/** What a device uses, under its row; `none` stands for a figure that is not there. */
function figureRows(device: string, figures: Figures, none = NOT_KNOWN): PlaceRow[] {
  const { cpuPercent, memoryUsedBytes: used, memoryTotalBytes: total } = figures;
  const { diskFreeBytes: free, diskTotalBytes: disk } = figures;
  const rows: PlaceRow[] = [
    {
      id: `${device}:cpu`,
      title: "Processor",
      detail: cpuPercent === null ? none : `${percent(cpuPercent)} in use`,
      icon: "pulse",
    },
    {
      id: `${device}:memory`,
      title: "Memory",
      detail: used === null ? none : `${usedWords(used, total)} in use`,
      icon: "memory",
    },
    {
      id: `${device}:disk`,
      title: "Disk",
      detail:
        free === null
          ? none
          : `${formatFileSize(free)} free${disk === null ? "" : ` of ${formatFileSize(disk)}`}`,
      icon: "disk",
    },
    {
      id: `${device}:keeper`,
      title: "keeper",
      detail: keeperWords(figures.keeperCpuPercent, figures.keeperMemoryBytes) ?? none,
      icon: "computer",
    },
  ];
  return rows.map((row) => ({ ...row, inset: true }));
}

const ownRows = ({ facts, failed }: DeviceRead): PlaceRow[] =>
  figureRows(
    "device",
    facts === null ? NO_FIGURES : figuresOf(facts),
    facts === null && !failed ? READING : NOT_KNOWN,
  );

const THIS = "This device";

/** This device: by the name the server has for it, and before it has one as what it is. */
function thisRow(mine: MyDevices | null): PlaceRow {
  const own = mine?.devices.find(({ thisDevice }) => thisDevice);
  const name = own?.name ?? mine?.here ?? null;
  const removed = own?.revoked === true;
  const unknown = !removed && mine?.phase === "removed";
  const said = [
    name === null ? null : THIS,
    removed ? "Removed" : null,
    unknown ? "Not recognised by your agents server" : null,
    !removed && !unknown && own?.sharing === "shares" ? "shares its figures" : null,
  ].filter(Boolean);
  return {
    id: "device:this",
    title: name ?? THIS,
    detail: said.join(", ") || null,
    icon: "computer",
  };
}

/** Why no figure stands under another device (E05-REQ-10). It is told by nobody whether one that fell silent is off. */
const SILENT: Record<HqSharing, string> = {
  unknown: "Its figures are not known now",
  nothing: "Shares no figures",
  away: "Away, or no longer sharing",
  shares: "Shares figures only a newer keeper reads",
};

/** Another device, and under it what it shares now, with how old that is. */
function otherRows({ clientId, name, revoked, sharing, figures }: HqDeviceVm): PlaceRow[] {
  const id = `device:of:${clientId}`;
  const row: PlaceRow = { id, title: name, icon: "computer" };
  if (revoked) return [{ ...row, detail: "Removed" }];
  if (figures === null) return [{ ...row, detail: SILENT[sharing] }];
  return [{ ...row, detail: "Shares its figures", atMs: figures.atMs }, ...figureRows(id, figures)];
}

const others = (mine: MyDevices | null): HqDeviceVm[] =>
  (mine?.devices ?? []).filter(({ thisDevice }) => !thisDevice);

/** Why no other device is listed, or how old the list is; `null` where it is whole. */
export function missingWords({ value: mine, failed }: Heard<MyDevices>): string | null {
  if (failed !== null) return failed;
  if (mine === null) return "Your other devices are not known yet.";
  const removed = "your agents server does not recognise this device";
  if (others(mine).length > 0) {
    return mine.phase === "removed" ? `The others as last known: ${removed}.` : null;
  }
  const missing = (why: string) => `Your other devices are not known: ${why}.`;
  switch (mine.phase) {
    case "noServer":
      return missing("no agents server is set");
    case "refused":
      return missing("keeper will not contact the address of your agents server");
    case "keyringClosed":
      return missing("your desktop keyring is closed");
    case "notPaired":
      return missing("this device is not connected to your agents server");
    case "removed":
      return missing(removed);
    case "paired":
      // The directory that has this one has them all; until it is here nobody knows of others.
      return mine.devices.length > 0 ? null : "Your other devices are not known yet.";
  }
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

/** Who gets to see what this device uses, now. */
const leadWords = (device: DeviceRead | null, mine: MyDevices | null): string => {
  if (device === null) return "Your devices.";
  const shared = mine?.devices.some(
    ({ thisDevice, sharing }) => thisDevice && sharing === "shares",
  );
  const who = shared
    ? "It tells your other devices, by way of your own drive."
    : "Only you see it, here.";
  return `Your devices, and what this one uses now. ${who}`;
};

export interface DevicesState {
  /** `null` where keeper cannot ask: a phone does not say what it uses. */
  device: DeviceRead | null;
  mine: Heard<MyDevices>;
  /** The recording device a program serves on this computer. */
  source?: SourceRead | null;
  /** Its nodes on the person's own drives. */
  at?: readonly NodeAt[];
  settings?: SettingsHere | null;
}

/** The person's devices on the map now; `null` on a phone that knows no other and has no node for them. */
export function devicesVm({
  device,
  mine,
  source = null,
  at = [],
  settings = null,
}: DevicesState): PlaceVm | null {
  const more = others(mine.value);
  if (device === null && at.length === 0 && more.length === 0) return null;
  const warning = source === null ? undefined : sourceWarnings(source)[0];
  const used = device === null ? "A phone does not tell keeper what it uses." : ageWords(device);
  const place: PlaceVm = {
    ...DEVICES_SIGN,
    folders: stonesOf(at, []),
    reading:
      warning === undefined
        ? {
            tone: "quiet",
            text: device === null ? "Not read here" : figureWords(device),
            icon: "computer",
          }
        : { tone: "warn", text: warning.first, icon: "warning" },
    face: settings?.face ?? {
      lead: leadWords(device, mine.value),
      acts: settings === null ? [] : [settings.act],
      rows: [
        thisRow(mine.value),
        ...(device === null ? [] : ownRows(device)),
        ...(source === null ? [] : sourceRows(source)),
        ...more.flatMap(otherRows),
      ],
      empty: "",
      links: [],
      note: [used, missingWords(mine)].filter(Boolean).join(" ") || null,
    },
    ties: [],
  };
  return {
    ...place,
    // It is no drive's: it stands where the person's own has the node, and is named beside no other.
    within: (domains) =>
      at.some(({ domain }) => domains.includes(domain))
        ? {
            reading: place.reading,
            face: withSource(settingsIn(place.face, domains), source),
            more: false,
          }
        : null,
  };
}

const NO_DEVICE: Live<null> = { get: () => null, subscribe: () => () => {} };

export function DevicesPlace({ at: all }: Pick<NodeSlotProps, "at">) {
  const at = useOwnNodes(all);
  const mine = useSignal(myDevicesSignal);
  const desktop = usePlatformStore((state) => state.disclosure === null);
  const device = useSignal<DeviceRead | null>(desktop ? deviceSignal : NO_DEVICE);
  const source = useSignal<SourceRead | null>(desktop ? deviceSourceSignal : NO_DEVICE);
  const settings = useSettingsHere(ID);
  const vm = useMemo(
    () => devicesVm({ device, mine, source, at, settings }),
    [device, mine, source, at, settings],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
