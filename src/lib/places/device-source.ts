/**
 * The recording device another program serves on this computer (`docs/device-source.md`), as rows of the
 * Devices stone: what it does now or how its last run went, *Sync now* and the switch for runs by
 * themselves, and under it its battery. Every fact and every sentence about a run is Rust's; this words
 * the times. Where none is set up there is no row.
 */
import type { PlaceAct, PlaceFace, PlaceRow } from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";
import { deviceSource, deviceSourceAutomatic, deviceSourceSync } from "@/lib/ipc/client";
import type { DeviceSourceAnswerVm } from "@/lib/ipc/gen/DeviceSourceAnswerVm";
import type { DeviceSourceVm } from "@/lib/ipc/gen/DeviceSourceVm";
import { isIpcError } from "@/lib/panel-kinds";
import { ago } from "./ago";
import { polled, shared } from "./signals";

const ID = "source";

export const SOURCE_EVERY_MS = 5_000;

const NONE: DeviceSourceAnswerVm = { device: null, problem: null };

/** Read again right after an act, so that what it did is on the stone at once. */
let readAgain: (() => Promise<void>) | null = null;

export interface SourceRead {
  answer: DeviceSourceAnswerVm;
  nowMs: number;
}

export const deviceSourceSignal = shared<SourceRead>({ answer: NONE, nowMs: 0 }, (say) => {
  // Whether there is a device here at all: a question that fails says nothing of that, and most have none.
  let known = false;
  const ask = async () => {
    try {
      const answer = await deviceSource();
      known = answer.device !== null || answer.problem !== null;
      say({ answer, nowMs: Date.now() });
    } catch (raw: unknown) {
      const unsupported = isIpcError(raw) && raw.code === "unsupported";
      if (!unsupported) logFailure("places.deviceSource")(raw);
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
  return () => {
    readAgain = null;
    stop();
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

function runWords({ running, last }: DeviceSourceVm): string {
  if (running !== null) {
    return running.percent === null ? running.words : `${running.words}, ${running.percent}%`;
  }
  return last?.sentence ?? "Not synced yet.";
}

const syncAct = ({ running }: DeviceSourceVm, label: string): PlaceAct => ({
  id: "sync-source",
  label,
  icon: "sync",
  off: running === null ? null : "It is syncing already.",
  run: () => told(deviceSourceSync()),
});

/** How its first row stands: what it does, how the last run went, why it cannot be shown. */
function stands({ answer: { device, problem } }: SourceRead): PlaceRow | null {
  if (device === null) {
    if (problem === null) return null;
    return { id: ID, title: "Recorder", detail: problem, icon: "mic", tone: "warn" };
  }
  const { name, running, last } = device;
  const failed = running === null && (last?.end === "failed" || last?.end === "partly");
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

/**
 * `face` for the strip on the Devices folder, which draws acts and, of the rows, only the parts: the
 * device has a line of its own there, for it is no figure of this computer's, and its *Sync*.
 */
export function withSource(face: PlaceFace, source: SourceRead | null): PlaceFace {
  const row = source === null ? null : stands(source);
  if (source === null || row === null) return face;
  const { device } = source.answer;
  return {
    ...face,
    acts: device === null ? face.acts : [syncAct(device, `Sync ${device.name}`), ...face.acts],
    rows: [
      ...face.rows,
      {
        ...row,
        detail: shortly(row.title, row.detail ?? ""),
        part: ID,
        target: { to: "place", id: "devices" },
      },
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
  const { running, last, automatic, everyMinutes, nextMs, batteryPct, batteryMs } = device;
  const rows: PlaceRow[] = [
    {
      ...row,
      atMs: running === null ? (last?.endedMs ?? null) : null,
      actsStay: true,
      acts: [syncAct(device, "Sync now")],
    },
    {
      id: "source:automatic",
      title: "Automatic",
      detail: automatic
        ? [everyWords(everyMinutes), nextMs === null ? null : `next ${nextWords(nextMs - nowMs)}`]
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
  ];
  if (batteryPct !== null) {
    const age = batteryMs === null ? "" : `, ${ago(Math.max(0, nowMs - batteryMs))}`;
    rows.push({
      id: "source:battery",
      title: "Battery",
      detail: `${batteryPct}%${age}`,
      icon: "pulse",
      inset: true,
    });
  }
  return rows;
}
