/**
 * The recording device another program serves on this computer (`docs/device-source.md`), as rows of the
 * Devices stone: what it does now or how its last run went, *Sync now* and the switch for runs by
 * themselves, and under it its battery. Every fact and every sentence about a run is Rust's; this words
 * the times. Where none is set up there is no row.
 */
import type {
  PlaceAct,
  PlaceFace,
  PlaceIcon,
  PlaceRow,
  PlaceTone,
} from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";
import {
  deviceSource,
  deviceSourceAutomatic,
  deviceSourceSeen,
  deviceSourceSync,
} from "@/lib/ipc/client";
import type { DeviceRoomVm } from "@/lib/ipc/gen/DeviceRoomVm";
import type { DeviceSourceAnswerVm } from "@/lib/ipc/gen/DeviceSourceAnswerVm";
import type { DeviceSourceVm } from "@/lib/ipc/gen/DeviceSourceVm";
import type { DeviceWarningVm } from "@/lib/ipc/gen/DeviceWarningVm";
import { isIpcError } from "@/lib/panel-kinds";
import { ago } from "./ago";
import { polled, shared } from "./signals";

const ID = "source";

export const SOURCE_EVERY_MS = 5_000;
const WARNINGS_EVERY_MS = 60_000;

const NONE: DeviceSourceAnswerVm = { device: null, problem: null };

/** Read again right after an act, so that what it did is on the stone at once. */
let readAgain: (() => Promise<void>) | null = null;

export interface SourceRead {
  answer: DeviceSourceAnswerVm;
  nowMs: number;
}

export const NO_SOURCE: SourceRead = { answer: NONE, nowMs: 0 };

export const deviceSourceSignal = shared<SourceRead>(NO_SOURCE, (say) => {
  // Whether there is a device here at all: a question that fails says nothing of that, and most have none.
  let known = false;
  // A window that may not ask, or a service from before, fails each time alike: that is said once.
  let failed = false;
  const ask = async () => {
    try {
      const answer = await deviceSource();
      known = answer.device !== null || answer.problem !== null;
      failed = false;
      say({ answer, nowMs: Date.now() });
    } catch (raw: unknown) {
      const unsupported = isIpcError(raw) && raw.code === "unsupported";
      if (!unsupported && !failed) logFailure("places.deviceSource")(raw);
      failed = true;
      if (unsupported || !known) {
        say({ answer: NONE, nowMs: Date.now() });
        return;
      }
      const problem = "What it does now could not be read.";
      say({ answer: { device: null, problem }, nowMs: Date.now() });
    }
  };
  readAgain = ask;
  const stop = polled(["devices"], SOURCE_EVERY_MS, ask, () => {});
  // Its warnings stand in Notifications, whose flag is always there: how a run goes is not looked at for it.
  const stopSlow = polled(["notifications"], WARNINGS_EVERY_MS, ask, () => {});
  return () => {
    readAgain = null;
    stop();
    stopSlow();
  };
});

async function told(act: Promise<string | null>): Promise<string | null> {
  const refused = await act;
  await readAgain?.();
  return refused;
}

/** `every 2 hours`, `every 90 minutes`. */
export function everyWords(minutes: number): string {
  if (minutes % 60 !== 0) return `every ${minutes} minutes`;
  return minutes === 60 ? "every hour" : `every ${minutes / 60} hours`;
}

/** `in 40 minutes`; a run that is due starts with the next look at the clock. */
function nextWords(ms: number): string {
  const minutes = Math.ceil(ms / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return minutes === 1 ? "in a minute" : `in ${minutes} minutes`;
  const hours = Math.round(minutes / 60);
  return hours === 1 ? "in an hour" : `in ${hours} hours`;
}

/** `About 28 of 31 hours free`: reckoned, since nobody can ask a device that is away. */
function roomWords({ freeSeconds, capacitySeconds }: DeviceRoomVm): string {
  const all = `${Math.round(capacitySeconds / 3_600)} hours`;
  if (freeSeconds < 3_600) return `Less than an hour of ${all} free`;
  return `About ${Math.round(freeSeconds / 3_600)} of ${all} free`;
}

function runWords({ running, last }: DeviceSourceVm): string {
  if (running !== null) {
    return running.percent === null ? running.words : `${running.words}, ${running.percent}%`;
  }
  return last?.sentence ?? "Not synced yet.";
}

/** A background service from before does not say whether it takes; those all did what they were set to. */
const takes = ({ take }: DeviceSourceVm): boolean => take ?? true;

/** Its one act. Where a run may only look the button says so: nobody is to think that something came. */
const syncAct = (device: DeviceSourceVm, sync: string, look: string): PlaceAct => ({
  id: "sync-source",
  label: takes(device) ? sync : look,
  icon: takes(device) ? "sync" : "search",
  off: device.running === null ? null : "It is under way already.",
  run: () => told(deviceSourceSync()),
});

/** What the person must know of whatever the last run did. A background service from before has no such list. */
const warned = ({ warnings }: DeviceSourceVm): DeviceWarningVm[] => warnings ?? [];

/** What is so, and what of it: a warning is two short sentences, and a row and a notice have a line for each. */
function twoLines({ sentence }: DeviceWarningVm): [string, string] {
  const [first = sentence, rest = ""] = sentence.split(/\. (.*)/);
  return [first, rest];
}

/** The device's warnings for Notifications and its flag, first the one that weighs most. */
export const sourceWarnings = ({ answer: { device } }: SourceRead) =>
  device === null
    ? []
    : warned(device).map((warning) => {
        const [first, rest] = twoLines(warning);
        return { ...warning, name: device.name, first, rest };
      });

function warningRow(warning: DeviceWarningVm): PlaceRow {
  const { kind, atMs } = warning;
  const [first, rest] = twoLines(warning);
  const seen: PlaceAct = {
    id: "seen",
    label: "Seen",
    icon: "check",
    run: () => told(deviceSourceSeen(kind, atMs)),
  };
  return {
    id: `source:${kind}`,
    title: first,
    detail: rest,
    icon: "warning",
    tone: "warn",
    inset: true,
    // The others go by themselves, once a run knows better.
    ...(kind === "missing" || kind === "overwritten" ? { actsStay: true, acts: [seen] } : {}),
  };
}

/** How its first row stands: what it does, how the last run went, why it cannot be shown. */
function stands({ answer: { device, problem } }: SourceRead): PlaceRow | null {
  if (device === null) {
    if (problem === null) return null;
    return { id: ID, title: "Recorder", detail: problem, icon: "mic", tone: "warn" };
  }
  const { name, running, last } = device;
  const failed = last?.end === "failed" || last?.end === "partly" || warned(device).length > 0;
  return {
    id: ID,
    title: name,
    detail: runWords(device),
    icon: "mic",
    tone: running !== null ? "live" : failed ? "warn" : "quiet",
  };
}

/** `words` for a line that has `name` before it and little room: the first sentence, without the name. */
function shortly(name: string, words: string): string {
  const first = /^.*?\.(?= |$)/.exec(words)?.[0] ?? words;
  if (!first.startsWith(`${name} `)) return first;
  const rest = first.slice(name.length + 1);
  return rest.charAt(0).toUpperCase() + rest.slice(1);
}

/** `2 h 15 min`, `39 min`. */
function lengthWords(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  if (seconds < 60) return "under a minute";
  if (minutes < 60) return `${minutes} min`;
  const rest = minutes % 60;
  return `${Math.floor(minutes / 60)} h${rest === 0 ? "" : ` ${rest} min`}`;
}

/** How strong a device is heard, as phones say it. */
function signalWords(dbm: number): string {
  const how = dbm >= -67 ? "good" : dbm >= -80 ? "fair" : "weak";
  return `signal ${how} (${dbm} dBm)`;
}

const since = (nowMs: number, atMs: number): string => ago(Math.max(0, nowMs - atMs));

/** What there is to know of the device, a line each: `short` for the strip, `detail` for its own row. */
interface Fact {
  id: string;
  title: string;
  icon: PlaceIcon;
  short: string;
  name?: string;
  detail: string;
  tone?: PlaceTone;
}

/**
 * Whether it is connected. keeper connects for the seconds of a run and lets go: a device that is held
 * stores nothing it hears, and both batteries last longer. Without a word of that it looks broken.
 */
function connection(device: DeviceSourceVm, nowMs: number): Fact | null {
  const { running, last, said, batteryMs } = device;
  const base = { id: "source:connection", icon: "moon" as const, name: "Bluetooth" };
  const held = warned(device).some(({ kind }) => kind === "connected");
  if (running !== null) {
    // Whoever saves may have let go of it already, and a background service from before says nothing of it.
    if (running.connected == null || (held && !running.connected)) return null;
    return running.connected
      ? {
          ...base,
          icon: "sync",
          title: "Connected now",
          short: "Connected now",
          detail: "keeper lets go of it as soon as this is done",
          tone: "live",
        }
      : {
          ...base,
          icon: "sync",
          title: "Connecting",
          short: "Connecting",
          detail: "It must be near, and no other app may hold it",
          tone: "live",
        };
  }
  if (held) {
    return {
      ...base,
      title: "Still connected",
      short: "Still connected",
      detail: "keeper let go of it, and this computer did not",
      tone: "warn",
    };
  }
  const why = `keeper connects only to ${takes(device) ? "sync" : "look"}`;
  const reached = Math.max(said?.atMs ?? 0, batteryMs ?? 0);
  const when = reached === 0 ? null : since(nowMs, reached);
  // Such a run may have lost it: nobody let go of it on purpose then.
  const cut = last?.end === "failed" || last?.end === "partly";
  const title = cut ? "Not connected" : "Not connected, on purpose";
  return {
    ...base,
    title,
    short: when === null ? title : `${cut ? title : "Let go on purpose"}, in reach ${when}`,
    detail: when === null ? `${why}, to save its battery` : `In reach ${when}. ${why}`,
  };
}

/** What it said of itself and what keeper reckons, each only where it is known. */
function factsOf(device: DeviceSourceVm, nowMs: number): Fact[] {
  const { running, said, batteryPct, batteryMs, room, fetched, automatic, nextMs } = device;
  const facts: Fact[] = [];
  const link = connection(device, nowMs);
  if (link !== null) facts.push(link);
  if (batteryPct !== null) {
    const charging = said?.charging === true ? ", charging" : "";
    const age = batteryMs === null ? "" : `, ${since(nowMs, batteryMs)}`;
    const detail = `${batteryPct}%${charging}${age}`;
    facts.push({ id: "source:battery", title: "Battery", icon: "pulse", short: detail, detail });
  }
  // A run that copies says itself how much there is.
  if (running === null && said?.waitingSeconds != null) {
    const sound =
      said.waitingSeconds === 0 ? "No sound" : `${lengthWords(said.waitingSeconds)} of sound`;
    const detail = `${sound}, ${since(nowMs, said.atMs)}`;
    facts.push({
      id: "source:waiting",
      title: `Waiting on ${device.name}`,
      name: "Waiting",
      icon: "mic",
      short: detail,
      detail,
    });
  }
  // A background service from before says nothing of it.
  if (room != null) {
    const detail = roomWords(room);
    facts.push({
      id: "source:room",
      title: "Room for sound",
      name: "Room",
      icon: "disk",
      short: detail,
      detail,
    });
  }
  if (takes(device) && fetched != null) {
    const when = since(nowMs, fetched.endedMs);
    facts.push({
      id: "source:fetched",
      title: `Last sync, ${when}`,
      name: "Last sync",
      icon: "download",
      short: when,
      detail: fetched.sentence,
    });
  }
  if (automatic && nextMs !== null) {
    const detail = `${everyWords(device.everyMinutes)}, next ${nextWords(nextMs - nowMs)}`;
    facts.push({
      id: "source:next",
      title: "Next",
      icon: "clock",
      short: nextWords(nextMs - nowMs),
      detail,
    });
  }
  return facts;
}

/** The model, its versions and how well it was heard; `null` while it said none of it. */
function itselfRow({ said }: DeviceSourceVm): PlaceRow | null {
  if (said == null) return null;
  const { model, firmware, hardware, signalDbm } = said;
  const parts = [
    firmware === null ? null : `Firmware ${firmware}`,
    hardware === null ? null : `hardware ${hardware}`,
    signalDbm == null ? null : signalWords(signalDbm),
  ].filter((part) => part !== null);
  if (model === null && parts.length === 0) return null;
  return {
    id: "source:itself",
    title: model ?? "The device",
    detail: parts.join(", "),
    icon: "gear",
    inset: true,
  };
}

/**
 * `face` for the strip on the Devices folder, which draws acts and, of the rows, only the parts: the
 * device has a line of its own there, for it is no figure of this computer's, then what is known of it.
 */
export function withSource(face: PlaceFace, source: SourceRead | null): PlaceFace {
  const row = source === null ? null : stands(source);
  if (source === null || row === null) return face;
  const { device } = source.answer;
  // One line for all of it: what went wrong before how the last run went.
  const words = device?.running === null ? warned(device)[0]?.sentence : undefined;
  const target = { to: "place" as const, id: "devices", own: true };
  const facts = device === null ? [] : factsOf(device, source.nowMs);
  return {
    ...face,
    acts:
      device === null
        ? face.acts
        : [syncAct(device, `Sync ${device.name}`, `Look at ${device.name}`), ...face.acts],
    rows: [
      // Strip the full `source*` rows already summarized as `part` lines below so FolderRows never duplicates them.
      ...face.rows.filter(({ id }) => id !== ID && !id.startsWith(`${ID}:`)),
      { ...row, detail: shortly(row.title, words ?? row.detail ?? ""), part: ID, target },
      ...facts.map(
        ({ id, title, name = title, icon, short, tone }): PlaceRow => ({
          id,
          title: name,
          detail: short,
          icon,
          tone,
          part: id,
          target,
        }),
      ),
    ],
  };
}

/** The device's rows; none where none is set up. */
export function sourceRows(source: SourceRead): PlaceRow[] {
  const { answer, nowMs } = source;
  const { device } = answer;
  const row = stands(source);
  if (row === null) return [];
  if (device === null) return [row];
  const { running, last, automatic, everyMinutes } = device;
  const itself = itselfRow(device);
  return [
    {
      ...row,
      atMs: running === null ? (last?.endedMs ?? null) : null,
      actsStay: true,
      acts: [syncAct(device, "Sync now", "Look now")],
    },
    ...warned(device).map(warningRow),
    ...(takes(device)
      ? []
      : [
          {
            id: "source:looks",
            title: "Set up to look only",
            detail: "A look reads its battery and takes nothing off it",
            icon: "search" as const,
            inset: true,
          },
        ]),
    ...factsOf(device, nowMs)
      // The switch below says when it goes next.
      .filter(({ id }) => id !== "source:next")
      .map(
        ({ id, title, detail, icon, tone }): PlaceRow => ({
          id,
          title,
          detail,
          icon,
          tone,
          inset: true,
        }),
      ),
    {
      id: "source:automatic",
      title: "Automatic",
      detail: automatic
        ? [
            everyWords(everyMinutes),
            device.nextMs === null ? null : `next ${nextWords(device.nextMs - nowMs)}`,
          ]
            .filter(Boolean)
            .join(", ")
        : `Off. When on, ${everyWords(everyMinutes)}`,
      icon: "clock",
      inset: true,
      actsStay: true,
      acts: [
        {
          id: "automatic",
          label: automatic ? "Turn off" : "Turn on",
          icon: "clock",
          run: () => told(deviceSourceAutomatic(!automatic)),
        },
      ],
    },
    ...(itself === null ? [] : [itself]),
  ];
}
