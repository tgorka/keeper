/**
 * What the fills of Recordings know together (graph-modules E03 S3): the view (`recordings.tsx`), which
 * reads and publishes; the new action (`recordings-create.ts`), whose code comes later; what opens a
 * recording (`recordings-open.tsx`) and what finds one (`recordings-stone-body.tsx`), whose code comes
 * with the press; and `open-recording.ts`, which starts one from anywhere in keeper and shows it here. It
 * is the open map's: closing the map forgets it.
 */
import { createStore } from "zustand/vanilla";
import { isLiveRecording } from "@/hooks/use-recording-session";
import { logFailure } from "@/lib/failure";
import {
  type RecordingProfileVm,
  type RecordingStatusVm,
  recordingAudioSetup,
} from "@/lib/ipc/client";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import type { DriveAsked, DriveFolder } from "./drive-folders";
import type { SavedRecording } from "./recordings";

/** Rust's own words for what went wrong, as a sentence; keeper's name keeps its small letter. */
export function sentence(text: string): string {
  const said = text.trim();
  if (said === "") return "";
  const capital = said.startsWith("keeper") ? said : said[0].toUpperCase() + said.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

/**
 * Why the last recording asked for from elsewhere in keeper did not begin. It holds until the next one is
 * asked for ({@link asksForOne}), until the session it speaks of ends ({@link stillHolds}) or until the stone
 * is left, and every face of the stone says it.
 */
export interface Refused {
  readonly text: string;
  /** Which attempt it was. */
  readonly at: number;
  /** What there was of a session as Rust refused it; `null` where that could not be read. */
  readonly of: string | null;
}

export interface RecordingsHere {
  /** Each drive's recordings folder, where it has one. */
  folders: readonly DriveFolder[];
  /** Every drive keeper knows here, also one with no folder on this device; empty until they were read. */
  drives: readonly DriveAsked[];
  /** What this device can record; `null` until it answered. */
  setup: RecordingAudioSetupVm | null;
  /** The session started from the stone, as Rust answered the start. */
  started: RecordingStatusVm | null;
  /** How often one was asked for from elsewhere in keeper, to be seen on the stone: it looks for it at once. */
  awaited: number;
  refused: Refused | null;
  /** The recordings the stone lists. */
  listed: readonly SavedRecording[];
  /** The one opened from `Find`, which the stone need not list. */
  found: SavedRecording | null;
  /** The recordings' folder of each drive on this disk. */
  profiles: readonly RecordingProfileVm[];
  /** The place stands on the map, said by its own feed: a session is in sight there as soon as it runs. */
  stands: boolean;
}

const NOTHING: RecordingsHere = {
  setup: null,
  folders: [],
  drives: [],
  started: null,
  awaited: 0,
  refused: null,
  listed: [],
  found: null,
  profiles: [],
  stands: false,
};

export const recordingsHere = createStore<RecordingsHere>(() => NOTHING);

/** What there is of a session, as far as a refusal can speak of it: the one that runs, the one that failed, or none. */
export function sessionOf(status: RecordingStatusVm): string {
  if (isLiveRecording(status)) return `runs ${status.outputPath}`;
  return status.state === "failed" ? `failed ${status.error}` : "none";
}

/** Whether the session failed for the very reason its start was refused with: Rust says both. */
export const failedFor = (text: string, { state, error }: RecordingStatusVm): boolean =>
  state === "failed" && error !== null && sentence(error) === text;

/** Whether `refused` is still so, now that Rust says `status`: that session is there yet, and no later one. */
export const stillHolds = ({ text, of }: Refused, status: RecordingStatusVm): boolean =>
  of === null || of === sessionOf(status) || failedFor(text, status);

let attempts = 0;

/** A recording is asked for, from anywhere: what an earlier one was refused for is over. */
export function asksForOne(): { at: number; isLatest: () => boolean } {
  attempts += 1;
  const at = attempts;
  if (recordingsHere.getState().refused !== null) recordingsHere.setState({ refused: null });
  return { at, isLatest: () => at === attempts };
}

/** The questions asked, and the newest one answered: an older answer that comes later says nothing. */
let asked = 0;
let answered = 0;

/** The map was closed: what is still being asked says nothing either. */
export function forgetRecordingsHere(): void {
  asked += 1;
  answered = asked;
  recordingsHere.setState(NOTHING, true);
}

/** Ask this device what it can record, and into which drives. */
export function readRecordingSetup(): void {
  asked += 1;
  const turn = asked;
  recordingAudioSetup().then(
    (setup) => {
      if (turn < answered) return;
      answered = turn;
      recordingsHere.setState({ setup });
    },
    (raw: unknown) => {
      logFailure("places.recordings.setup")(raw);
      // What it said before stands; a device that never answered cannot record from here.
      if (turn < answered || recordingsHere.getState().setup !== null) return;
      recordingsHere.setState({
        setup: {
          available: false,
          sentence: "keeper could not ask this device what it can record.",
          systemAudio: false,
          sources: [],
          destinations: [],
          lastProfileId: null,
        },
      });
    },
  );
}
