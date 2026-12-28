/**
 * The one thing that needs the person now (all-in-river E04-REQ-02): what the line at the right of a bar
 * says, wherever they are. The gravest first: a recording that runs, or runs and hears nothing, one that stands by itself, a sync in
 * trouble, incognito. On an ordinary day there is none.
 *
 * {@link needOf} is the whole of the choice, over what the feeds read already. A clock is never part of
 * the words: whoever hears the screen is told of a change once, and not of every second.
 */
import type { PlaceAct, PlaceClock, PlaceVm } from "@/components/graph-journey/places/contract";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import { type SyncRead, syncReading } from "./sync-state";

export interface Need {
  what: "recording" | "silent" | "stands" | "sync" | "incognito";
  /** Words that stand alone. */
  text: string;
  clock?: PlaceClock;
  /** Ends the recording and saves it. */
  stop?: PlaceAct;
}

export interface Needing {
  /** The place Recordings as it is published, where this device has it. */
  recordings?: Pick<PlaceVm, "reading" | "face">;
  sync: SyncRead;
  /** For every chat, as Settings has it. */
  incognito: boolean;
}

export function needOf({ recordings, sync, incognito }: Needing): Need | null {
  return (
    recordingNeed(recordings) ??
    syncNeed(sync) ??
    (incognito ? { what: "incognito", text: "Incognito" } : null)
  );
}

function recordingNeed(place: Needing["recordings"]): Need | null {
  if (place === undefined) return null;
  const { reading, face } = place;
  const { clock, tone } = reading;
  const stop = face.acts.find(({ id }) => id === "finish");
  if (tone === "warn") {
    // One that failed has ended, and a notice says so.
    if (clock === undefined) return null;
    if (clock.sinceMs === null)
      return { what: "stands", text: "Recording paused by itself", clock };
    // It runs and loses something with each second, as its flag says: those words, and no time beside them.
    return { what: "silent", text: reading.text, stop };
  }
  if (tone !== "live") return null;
  // It begins or is being saved: there is nothing to stop yet, or any more.
  if (clock === undefined)
    return { what: "recording", text: `Recording: ${reading.text.toLowerCase()}` };
  const text = clock.sinceMs === null ? "Recording paused" : "Recording";
  return { what: "recording", text, clock, stop };
}

function syncNeed(read: SyncRead): Need | null {
  const { tone, text } = syncReading({ ...read, vm: read.vm && pressing(read.vm, read.offline) });
  if (tone !== "warn") return null;
  // A drive's own name keeps its letters.
  const said = /^(Offline|Not checked)$/.test(text) ? text.toLowerCase() : text;
  return { what: "sync", text: `Sync: ${said}` };
}

/**
 * What of `vm` cannot wait. A link that drops for a moment is no trouble, as it is no notice: only what is offline for long is offline
 * here. Nor is a file in two versions: nothing is lost and nothing stops, it may lie there for weeks, and the line would say so every day.
 * The flag of Sync, its row under `Places` and the notices say it.
 */
const pressing = (vm: DrivesSyncVm, offline: SyncRead["offline"]): DrivesSyncVm => ({
  ...vm,
  domains: vm.domains.map((domain) => ({
    ...domain,
    link:
      domain.link === "offline" && offline[domain.domain] === undefined
        ? "connecting"
        : domain.link,
    drives: domain.drives.map(({ card, ...drive }) => ({
      ...drive,
      card: { ...card, writeBack: card.writeBack && { ...card.writeBack, conflicts: [] } },
    })),
  })),
});
