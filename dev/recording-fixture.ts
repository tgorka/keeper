/**
 * An audio recording without Rust (epic-journey-places, story 5): what `recording_audio.rs` and
 * the session behind it answer, played by the clock of the page. A start is `preflight` for a
 * moment and then records; Pause closes a segment and the clock stands; Resume opens the next;
 * Finish is `stopping` and then `finalized`, until it is acknowledged.
 *
 * `?audio=live` finds a recording under way, `?audio=paused` a paused one, `?audio=mac` a machine
 * that cannot pause, `?audio=none` one that cannot record, `?audio=lost` a microphone pulled out
 * eight seconds after the start, `?audio=one` a device where the first drive takes no recording,
 * `?audio=unplugged` one with no microphone and nothing else to hear, and `?audio=lid` a laptop with
 * its lid closed.
 */
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import type {
  RecordingProfileVm,
  RecordingSessionMetaVm,
  RecordingSourcesVm,
  RecordingStatusVm,
} from "@/lib/ipc/client";
import type { RecordingAudioDestinationVm } from "@/lib/ipc/gen/RecordingAudioDestinationVm";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import type { RecordingAudioStartVm } from "@/lib/ipc/gen/RecordingAudioStartVm";

/** AAC as `recorder_linux.rs` asks for it: 128 kbit a second. */
const BYTES_A_MS = 16;

/**
 * What a drive is called by itself: the same in every domain, as on the owner's devices. A place
 * that names a drive by it says `main` twice, and the rig shows it.
 */
export const MOCK_OWN_NAME = "main";

export const DESTINATIONS: RecordingAudioDestinationVm[] = [
  {
    profileId: "files-7467647269766574676472697665",
    domain: "tgdrive",
    drive: MOCK_OWN_NAME,
    name: MOCK_OWN_NAME,
    folder: "40-media/recordings",
  },
  {
    profileId: "files-6e65757261647269766574676472",
    domain: "neuradrive",
    drive: MOCK_OWN_NAME,
    name: MOCK_OWN_NAME,
    folder: "40-media/recordings",
  },
];

/** The page's home, which every folder below is in. */
const HOME = "/Users/tgorka";

/** The same drives as the destination picker lists them: Rust reads both from one table. */
export const RECORDING_MOCK_PROFILES: RecordingProfileVm[] = DESTINATIONS.map(
  ({ profileId, domain, name, folder }) => ({
    id: profileId,
    name,
    recordingsRoot: `${HOME}/${domain}/${folder}`,
    subfolder: folder,
  }),
);

/** Somebody speaking at `now`: words around the middle, and a breath every few seconds. */
function speech(now: number): number {
  const t = now / 1000;
  const breath = Math.min(1, Math.max(0, 2 * Math.sin(t * 1.1) + 1.4));
  const words = 0.5 + 0.16 * Math.sin(t * 7.3) + 0.09 * Math.sin(t * 17.9);
  return Math.min(1, Math.max(0, 0.06 + (words - 0.06) * breath));
}

interface Session {
  state: RecordingStatusVm["state"];
  startedAt: number;
  /** Recorded before the run that began at `since`; `null` while paused. */
  recordedMs: number;
  since: number | null;
  segments: number;
  folder: string;
  warning: string | null;
  /** The microphone sends only zeros (`?audio=silent`), until the person says that they know. */
  alarm?: RecordingStatusVm["alarm"];
}

function refuse(message: string): never {
  throw { code: "internal", message, accountId: null, retriable: false };
}

/** The recording commands' answers, over one session of this page. */
export function recordingMockHandlers(
  audio = new URLSearchParams(window.location.search).get("audio"),
): Record<string, (payload: Record<string, unknown>) => unknown> {
  const canPause = audio !== "mac";
  const open = audio === "one" ? DESTINATIONS.slice(1) : DESTINATIONS;
  let last: string | null = open[0].profileId;
  let session: Session | null = null;

  /** End the present run: what it recorded is a closed segment. */
  const close = (live: Session) => {
    if (live.since !== null) {
      live.recordedMs += Date.now() - live.since;
      live.since = null;
      live.segments += 1;
    }
  };
  const begin = (folder: string): Session => {
    const live: Session = {
      state: "preflight",
      startedAt: Date.now(),
      recordedMs: 0,
      since: null,
      segments: 0,
      folder,
      warning: null,
    };
    session = live;
    setTimeout(() => {
      if (live.state === "preflight") {
        live.state = "recording";
        live.since = Date.now();
      }
    }, 350);
    if (audio === "silent") {
      setTimeout(() => {
        if (live.since === null) return;
        live.alarm = {
          kind: "micSilent",
          message:
            "“MacBook Air Microphone” sends no sound: your voice is missing. The closed lid switches it off. Open the lid, or stop and start again with another microphone",
          sinceEpochMs: Date.now(),
          quiet: false,
        };
      }, 3_350);
    }
    if (audio === "lost") {
      setTimeout(() => {
        if (live.since !== null) {
          close(live);
          live.warning = "The microphone was disconnected, the recording is paused";
        }
      }, 8_000);
    }
    return live;
  };
  if (audio === "live" || audio === "paused" || audio === "silent") {
    const live = begin(`${HOME}/tgdrive/40-media/recordings/2026/2026-12-22 1012 Harbor call`);
    live.state = "recording";
    live.startedAt = Date.now() - 761_000;
    live.recordedMs = audio === "paused" ? 761_000 : 721_000;
    live.since = audio === "paused" ? null : Date.now() - 40_000;
    live.segments = 1;
  }

  const status = (): RecordingStatusVm => {
    if (session === null) {
      return IDLE_RECORDING_STATUS;
    }
    const { state, recordedMs, since, segments, folder, warning, alarm, startedAt } = session;
    const run = since === null ? 0 : Date.now() - since;
    const began = state !== "preflight";
    return {
      ...IDLE_RECORDING_STATUS,
      state,
      segmentsClosed: segments,
      startedAtEpochMs: began ? startedAt : null,
      outputPath: folder,
      warning,
      alarm,
      onDiskBytes: (recordedMs + run) * BYTES_A_MS,
      currentSegmentBytes: run * BYTES_A_MS,
      segmentCapMb: 500,
      ...(began && {
        clock: {
          recordedMs,
          runningSinceEpochMs: since,
          canPause: canPause && state === "recording",
          // A Mac's recorder does not say how loud it is.
          level: since === null || audio === "mac" ? null : speech(Date.now()),
        },
      }),
    };
  };
  /** The live session, or what Rust says when there is none to pause. */
  const pausable = (): Session => {
    if (session === null || ["finalized", "failed"].includes(session.state)) {
      return refuse("Nothing is being recorded.");
    }
    if (!canPause) {
      return refuse("This recording cannot be paused on this device, only finished.");
    }
    if (session.state === "stopping") {
      return refuse("This recording has ended.");
    }
    return session;
  };

  const microphones = [
    {
      id: "alsa_input.pci-0000_00_1f.3.analog-stereo",
      name: "Built-in Audio Analog Stereo",
      isDefault: true,
      ...(audio === "lid" && { isOff: true }),
    },
    { id: "alsa_input.usb-Desk", name: "Desk microphone", isDefault: false },
  ];

  return {
    // What the Recording view offers.
    recording_list_sources: (): RecordingSourcesVm => ({
      displays: [
        { id: 1, width: 1728, height: 1117, pixelWidth: 3456, pixelHeight: 2234, isMain: true },
      ],
      applications: [],
      microphones,
      cameras: [],
    }),
    recording_audio_setup: (): RecordingAudioSetupVm => {
      const available = audio !== "none";
      const hears = available && audio !== "unplugged";
      return {
        available,
        sentence: available
          ? null
          : "No sound server answers. keeper records through PipeWire (with its PulseAudio service) or PulseAudio.",
        systemAudio: hears,
        sources: hears ? microphones : [],
        destinations: open,
        lastProfileId: last,
      };
    },
    recording_audio_start: (payload) => {
      const { profileId, title } = payload.start as RecordingAudioStartVm;
      const into = open.find((one) => one.profileId === profileId);
      if (into === undefined) {
        return refuse("That drive is not on this device now. Choose another one.");
      }
      if (session !== null && !["finalized", "failed"].includes(session.state)) {
        return refuse("a recording is already running");
      }
      last = profileId;
      const name = ["2026-12-22 1012", title?.trim()].filter(Boolean).join(" ");
      begin(`${HOME}/${into.domain}/${into.folder}/2026/${name}`);
      return status();
    },
    // `New Recording`: what is recorded is the shell's own choice, which this mock only takes.
    recording_start: () => {
      if (session !== null && !["finalized", "failed"].includes(session.state)) {
        return refuse("a recording is already running");
      }
      begin(`${HOME}/tgdrive/40-media/recordings/2026/2026-12-22 1012 screen`);
      return { ...status(), sessionId: "01JSTARTED", linked: false };
    },
    recording_pause: () => {
      close(pausable());
      return status();
    },
    recording_resume: () => {
      const live = pausable();
      if (live.since === null) {
        live.since = Date.now();
        // "The recording is paused" is over.
        live.warning = null;
      }
      return status();
    },
    recording_status: status,
    // What its manifest says: the folder is named by the moment and the title.
    recording_session_meta: ({ folder }): RecordingSessionMetaVm => ({
      title: String(folder).split("/").pop()?.slice("2026-12-22 1012 ".length) ?? "",
      participants: "",
      note: "",
      tags: "",
      custom: [],
    }),
    recording_stop: () => {
      const live = session;
      if (live !== null && !["stopping", "finalized", "failed"].includes(live.state)) {
        close(live);
        live.state = "stopping";
        setTimeout(() => {
          live.state = "finalized";
        }, 400);
      }
      return null;
    },
    recording_quiet_alarm: () => {
      if (session?.alarm !== undefined) session.alarm = { ...session.alarm, quiet: true };
      return status();
    },
    recording_acknowledge: () => {
      if (session !== null && ["finalized", "failed"].includes(session.state)) {
        session = null;
      }
      return status();
    },
  };
}
