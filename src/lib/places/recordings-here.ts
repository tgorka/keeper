/**
 * What the two fills of Recordings know together (graph-modules E03 S3): the view (`recordings.tsx`),
 * which reads and publishes, and the new action (`recordings-create.ts`), whose code comes later. It is
 * the open map's: closing the map forgets it.
 */
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import { type RecordingStatusVm, recordingAudioSetup } from "@/lib/ipc/client";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import type { DriveAsked, DriveFolder } from "./drive-folders";

export interface RecordingsHere {
  /** Each drive's recordings folder, where it has one. */
  folders: readonly DriveFolder[];
  /** Every drive on this device; empty until they were read. */
  drives: readonly DriveAsked[];
  /** What this device can record; `null` until it answered. */
  setup: RecordingAudioSetupVm | null;
  /** The session started from the stone, as Rust answered the start. */
  started: RecordingStatusVm | null;
}

const NOTHING: RecordingsHere = { setup: null, folders: [], drives: [], started: null };

export const recordingsHere = createStore<RecordingsHere>(() => NOTHING);

/** Which opening of the map an answer belongs to: one that comes after it was closed says nothing. */
let opening = 0;

export function forgetRecordingsHere(): void {
  opening += 1;
  recordingsHere.setState(NOTHING, true);
}

/** Ask this device what it can record, and into which drives. */
export function readRecordingSetup(): void {
  const mine = opening;
  recordingAudioSetup().then(
    (setup) => {
      if (mine === opening) recordingsHere.setState({ setup });
    },
    (raw: unknown) => {
      logFailure("places.recordings.setup")(raw);
      // What it said before stands; a device that never answered cannot record from here.
      if (mine !== opening || recordingsHere.getState().setup !== null) return;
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
