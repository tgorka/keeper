/**
 * Recordings on the river map (epic-journey-places, E06-REQ-14): start an audio recording into a
 * chosen drive, pause it and go on, finish it, and open what was recorded.
 *
 * {@link recordingsVm} is the whole of what the place says, over plain values;
 * {@link RecordingsPlace} reads them and publishes. The live session is Rust's, asked for through
 * the same hook as the Recording view, so what was started anywhere in keeper reads the same here.
 * Nothing starts from the flag: starting asks where it goes, on the stone.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  PlaceAct,
  PlaceChoice,
  PlaceField,
  PlaceLink,
  PlaceReading,
  PlaceRow,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import {
  clearRecordingSessionMove,
  IDLE_RECORDING_STATUS,
  isLiveRecording,
  recordedMsAt,
  useRecordingSession,
} from "@/hooks/use-recording-session";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure, sayFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import {
  listenRecordingRemoved,
  listenRecordingsReconciled,
  type RecordingHitVm,
  type RecordingProfileVm,
  type RecordingStatusVm,
  recordingAcknowledge,
  recordingAudioSetup,
  recordingAudioStart,
  recordingDestinationProfiles,
  recordingOpenPath,
  recordingPause,
  recordingResume,
  recordingSessionMeta,
  recordingStatus,
  recordingStop,
  revealPath,
  searchRecordings,
} from "@/lib/ipc/client";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import type { RecordingClockVm } from "@/lib/ipc/gen/RecordingClockVm";
import { formatSize } from "@/lib/recording-format";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { REVEAL_LABEL } from "@/lib/stores/platform";
import { syncErrorMessage } from "@/lib/stores/sync";
import { type DriveFolder, findRecordingsFolders, useDriveFolders } from "./drive-folders";
import { type DriveHere, driveName } from "./drive-name";
import { type NodeAt, stonesOf } from "./module-nodes";
import { publishPlace } from "./published";
import { useSeen, useViewsHere } from "./views-here";

const ID = "recordings";

/** How often keeper is asked whether a recording runs while none does, as the hidden banner asks. */
export const IDLE_POLL_MS = 5_000;
/** How long after a press keeper is asked every second. */
const PRESSED_MS = 10_000;
/** The newest recordings the stone lists. */
export const ROWS_READ = 50;
/**
 * How far the spoken time may be behind while one runs. The clock drawn in its place ticks by
 * itself, so the place is not said again for a second that passed.
 */
export const SPOKEN_LAG_MS = 15_000;
/** How long a finished recording is `Just saved`. */
export const JUST_SAVED_MS = 10 * 60_000;
/** The index hears of a finished recording a moment after it is saved: asked again after these. */
const INDEX_WAITS_MS = [1_000, 3_000, 10_000];

// ── What it says ─────────────────────────────────────────────────────────────────────────────

/** A recording in the archive, and the drive's id it is kept in (`null`: a plain folder). */
export interface SavedRecording extends RecordingHitVm {
  profileId: string | null;
}

export interface SavedRecordings {
  rows: readonly SavedRecording[];
  /** In the whole archive, which may be more than `rows`. */
  total: number;
}

/** What the person has chosen so far for the recording they are about to start. */
export interface RecordingAsk {
  /** What it is called; it may stay empty. */
  title: string;
  /** `null`: the one recorded into last. */
  profileId: string | null;
  /** `null`: the default microphone. */
  sourceId: string | null;
  systemAudio: boolean;
}

/** What the stone does. A sentence is a refusal. */
export interface RecordingsDo {
  ask(): null;
  change(part: Partial<RecordingAsk>): void;
  cancel(): void;
  start(): Promise<string | null>;
  pause(): Promise<string | null>;
  resume(): Promise<string | null>;
  finish(): Promise<string | null>;
  dismiss(): Promise<string | null>;
  play(path: string): void;
  reveal(path: string): Promise<string | null>;
  openAll(): null;
}

export interface RecordingsState {
  status: RecordingStatusVm;
  /** Recorded so far, pauses left out; `null` before the first sound. */
  recordedMs: number | null;
  /** How loud it is now, 0 to 1; `null` when this device does not say. */
  level: number | null;
  /** What went wrong while it went on, and whether it stands because of that. */
  warning: { text: string; stands: boolean } | null;
  /** The session's title, where it has one. */
  title: string | null;
  /**
   * The drives that keep recordings, with their roots on this device; `null` until read, `failed`
   * when they could not be.
   */
  profiles: readonly RecordingProfileVm[] | "failed" | null;
  /** Where each drive keeps them. */
  folders: readonly DriveFolder[];
  /** The node of the module `recordings` in each drive that has one: there it stands on that. */
  at?: readonly NodeAt[];
  /** Every drive on this device: a domain with several here is said with the drive's own name. */
  drives: readonly DriveHere[];
  /** What this device can record; `null` until it answered. */
  setup: RecordingAudioSetupVm | null;
  /** `null` until it was read; `failed` when it could not be. */
  saved: SavedRecordings | "failed" | null;
  ask: RecordingAsk | null;
  /** keeper has its Recordings view on this device: the whole archive, with its search. */
  archive: boolean;
  canReveal: boolean;
  nowMs: number;
  do: RecordingsDo;
}

const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** `12 minutes 41 seconds`: a clock as it is spoken. */
export function spokenTime(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const parts = [
    hours > 0 ? plural(hours, "hour") : null,
    minutes > 0 ? plural(minutes, "minute") : null,
    seconds > 0 || total === 0 ? plural(seconds, "second") : null,
  ];
  return parts.filter((part) => part !== null).join(" ");
}

/** `48 min`: how long a saved recording is. */
export function lengthOf(ms: number): string {
  if (ms < 60_000) return `${Math.max(1, Math.round(ms / 1000))} sec`;
  const minutes = Math.round(ms / 60_000);
  if (minutes < 60) return `${minutes} min`;
  const rest = minutes % 60;
  return rest === 0 ? `${minutes / 60} h` : `${Math.floor(minutes / 60)} h ${rest} min`;
}

/** Rust's own words for what went wrong, as a sentence; keeper's name keeps its small letter. */
function sentence(text: string): string {
  const said = text.trim();
  if (said === "") return "";
  const capital = said.startsWith("keeper") ? said : said[0].toUpperCase() + said.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

/** `Dec 18, 2:03 PM`, with its year once that is not this one. */
function whenLabel(ms: number): string {
  const at = new Date(ms);
  return at.toLocaleString(undefined, {
    year: at.getFullYear() === new Date().getFullYear() ? undefined : "numeric",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

/** Its title, else when it was made: an untitled recording is never a blank line. */
export function titleOf(title: string | null, startedMs: number | null, folder: string): string {
  const said = title?.trim() ?? "";
  if (said !== "") return said;
  if (startedMs !== null) return `Recording of ${whenLabel(startedMs)}`;
  return folder.split("/").filter(Boolean).pop() ?? "Recording";
}

/** In the list of them an untitled one is its moment alone: the words before it would be all the
 * same, and cut the moment off where the stone is narrow. */
const listedAs = (title: string | null, startedMs: number | null, folder: string): string =>
  startedMs !== null && !title?.trim() ? whenLabel(startedMs) : titleOf(title, startedMs, folder);

/** Whether `path` is inside `root`. Rust composed both; this only tells which root it is. */
function isIn(root: string, path: string): boolean {
  return path === root || path.startsWith(root.endsWith("/") ? root : `${root}/`);
}

/** Where recordings are kept: the drive as a person knows it, and the folder in it. */
interface Destination {
  /** `null` while which drive it is is still being asked. */
  name: string | null;
  folder: string;
  domain: string | null;
  /** Its stone, when the map has one. */
  link: string | null;
}

/** The drive keeper keys as `id`, as either list that names both says. */
function driveAt({ folders, setup }: RecordingsState, id: string | null): DriveHere | null {
  if (id === null) return null;
  return (
    [...folders, ...(setup?.destinations ?? [])].find(({ profileId }) => profileId === id) ?? null
  );
}

/** What a drive is called here: the device's drives, and those a recording can go to. */
const called = ({ drives, setup }: RecordingsState, at: DriveHere): string =>
  driveName(at, [...drives, ...(setup?.destinations ?? [])]);

/** Where the session on this device goes, by the root that holds it; `null` for a plain folder. */
function destinationOf(state: RecordingsState): Destination | null {
  const { outputPath } = state.status;
  if (outputPath === null || state.profiles === null || state.profiles === "failed") return null;
  const profile = state.profiles
    .filter(({ recordingsRoot }) => isIn(recordingsRoot, outputPath))
    .sort((a, b) => b.recordingsRoot.length - a.recordingsRoot.length)[0];
  if (profile === undefined) return null;
  const drive = driveAt(state, profile.id);
  // The profile's own name is the drive's, `main` in all of them: only when nothing else is known.
  const unnamed = state.setup === null ? null : profile.name;
  return {
    name: drive === null ? unnamed : called(state, drive),
    folder: profile.subfolder,
    domain: drive?.domain ?? null,
    link: state.folders.find(({ profileId }) => profileId === profile.id)?.link ?? null,
  };
}

/** What is true of where a session goes when no drive that was read holds its folder. */
function inNoDrive(profiles: RecordingsState["profiles"]): string {
  if (profiles === null) return "";
  if (profiles === "failed") return "the drive it goes into is not known";
  // Rust answers no drive at all, too, when it could not read them: only what is sure is said.
  return profiles.length === 0
    ? "into a folder of this device"
    : "into a folder of this device, not into a drive";
}

const steps = (folder: string): string[] => folder.split("/").filter(Boolean);

/** `tgdrive › 40-media › recordings` */
const trail = (name: string, folder: string): string => [name, ...steps(folder)].join(" › ");

/** The folder they are kept in, as a neighbour: called what it is called, with the way to it. */
function folderLink(
  { name, folder, domain, link }: Destination,
  id: string,
  verb: string,
): PlaceLink[] {
  if (link === null) return [];
  const way = [name, ...steps(folder)].filter((step) => step !== null);
  return [
    {
      id,
      verb,
      title: way[way.length - 1],
      detail: way.slice(0, -1).join(" › "),
      icon: "folder",
      drive: driveOf(domain),
      target: { to: "node", link },
    },
  ];
}

const driveOf = (domain: string | null | undefined) =>
  domain === null || domain === undefined ? null : { domain };

/** Whether the session stands. Its state stays `recording`; its clock says it, and so it does after the end. */
const isPaused = ({ state, clock }: RecordingStatusVm): boolean =>
  (state === "recording" || state === "rotating") && clock?.runningSinceEpochMs === null;

/** Whether the archive's row is the session on this device. */
const isSession = (hit: RecordingHitVm, status: RecordingStatusVm): boolean =>
  status.outputPath !== null &&
  (hit.absolutePath === status.outputPath || status.outputPath.endsWith(`/${hit.relativePath}`));

function savedRow(state: RecordingsState, hit: SavedRecording): PlaceRow {
  const { playablePath } = hit;
  return {
    id: hit.sessionId,
    title: listedAs(hit.title, hit.startedTs, hit.relativePath),
    detail: hit.durationMs === null ? formatSize(hit.totalBytes) : lengthOf(hit.durationMs),
    icon: "play",
    drive: driveOf(driveAt(state, hit.profileId)?.domain),
    atMs: hit.startedTs,
    target:
      playablePath === null
        ? undefined
        : { to: "elsewhere", run: () => state.do.play(playablePath) },
    acts: state.canReveal
      ? [
          {
            id: "reveal",
            label: REVEAL_LABEL,
            icon: "folder",
            run: () => state.do.reveal(hit.absolutePath),
          },
        ]
      : [],
  };
}

/** The archive as rows, the session that just ended first and marked, one that runs left out. */
function rowsOf(state: RecordingsState): { rows: PlaceRow[]; total: number } {
  const { status, saved } = state;
  const { rows: hits, total } =
    saved === null || saved === "failed" ? { rows: [], total: 0 } : saved;
  const own = hits.find((hit) => isSession(hit, status));
  const others = hits.filter((hit) => hit !== own).map((hit) => savedRow(state, hit));
  if (status.outputPath === null) return { rows: others, total };
  if (isLiveRecording(status)) {
    return { rows: others, total: own === undefined ? total : total - 1 };
  }
  const failed = status.state === "failed";
  if (own !== undefined) {
    const row = savedRow(state, own);
    if (failed) {
      row.detail = `Kept until it failed · ${row.detail}`;
      row.tone = "warn";
    } else if (own.endedTs === null || state.nowMs - own.endedTs < JUST_SAVED_MS) {
      row.detail = `Just saved · ${row.detail}`;
      row.fresh = true;
    }
    return { rows: [row, ...others], total };
  }
  if (failed) return { rows: others, total };
  // Saved a moment ago: the archive does not hold it yet, the disk does.
  const just: PlaceRow = {
    id: `session:${status.outputPath}`,
    title: listedAs(state.title, status.startedAtEpochMs, status.outputPath),
    detail: "Just saved",
    icon: "check",
    drive: driveOf(destinationOf(state)?.domain),
    atMs: status.startedAtEpochMs,
    fresh: true,
  };
  return { rows: [just, ...others], total: total + 1 };
}

/** The start's choices, and the one act that needs them. Taking it back is the stone's to offer. */
function asking(
  state: RecordingsState,
  ask: RecordingAsk,
  setup: RecordingAudioSetupVm,
): {
  lead: string;
  fields: PlaceField[];
  choices: PlaceChoice[];
  acts: PlaceAct[];
  cancel: () => void;
} {
  const { change } = state.do;
  const at = chosenDestination(ask, setup);
  const microphone =
    setup.sources.find(({ id }) => id === ask.sourceId) ??
    setup.sources.find(({ isDefault }) => isDefault) ??
    setup.sources[0];
  const choices: PlaceChoice[] = [
    {
      id: "drive",
      label: "Keep it in",
      value: at?.profileId ?? null,
      options: setup.destinations.map((one) => ({
        id: one.profileId,
        label: called(state, one),
        drive: { domain: one.domain },
      })),
      choose: (profileId) => change({ profileId }),
    },
  ];
  if (setup.sources.length > 1) {
    choices.push({
      id: "microphone",
      label: "Microphone",
      value: microphone?.id ?? null,
      options: setup.sources.map(({ id, name }) => ({ id, label: name })),
      choose: (sourceId) => change({ sourceId }),
    });
  }
  if (setup.systemAudio) {
    choices.push({
      id: "computer-sound",
      label: "The computer's sound too",
      value: ask.systemAudio ? "yes" : "no",
      options: [
        { id: "no", label: "No" },
        { id: "yes", label: "Yes" },
      ],
      choose: (id) => change({ systemAudio: id === "yes" }),
    });
  }
  return {
    lead:
      at === undefined
        ? "Choose where it goes."
        : `It goes into ${trail(called(state, at), at.folder)}.`,
    fields: [
      {
        id: "title",
        label: "Title",
        value: ask.title,
        placeholder: "May stay empty",
        change: (title) => change({ title }),
      },
    ],
    choices,
    cancel: state.do.cancel,
    acts: [
      {
        id: "start",
        label: "Start",
        icon: "mic",
        main: true,
        off: off(setup),
        run: state.do.start,
      },
    ],
  };
}

/** The drive a start would record into: the one chosen, else the last one used, else the first. */
export function chosenDestination(ask: RecordingAsk, setup: RecordingAudioSetupVm) {
  const by = (id: string | null) => setup.destinations.find(({ profileId }) => profileId === id);
  return by(ask.profileId) ?? by(setup.lastProfileId) ?? setup.destinations[0];
}

/** Why nothing can be recorded now, or `null`. */
function off(setup: RecordingAudioSetupVm | null): string | null {
  if (setup === null) return "Asking this device what it can record.";
  if (!setup.available) return sentence(setup.sentence ?? "This device cannot record audio");
  if (setup.destinations.length === 0) {
    return "No drive here keeps recordings. Give one a recordings folder in Files.";
  }
  return null;
}

/** What Recordings is on the map now; `null` where this device has nothing of it. */
export function recordingsVm(state: RecordingsState): PlaceVm | null {
  const { status, setup, saved, title } = state;
  const live = isLiveRecording(status);
  const failed = status.state === "failed";
  const { rows, total } = rowsOf(state);
  // Nothing to record with, and nothing recorded: Recordings is not on this device.
  if (!live && !failed && total === 0) {
    if (setup === null || saved === null) return null;
    if (!setup.available && saved !== "failed") return null;
  }

  const into = live ? destinationOf(state) : null;
  const place = {
    id: ID,
    title: "Recordings",
    icon: "mic" as const,
    cloth: "red" as const,
    folders: stonesOf(state.at ?? [], state.folders),
  };
  const links = live
    ? into === null
      ? []
      : folderLink(into, "into", "Records into")
    : state.folders.flatMap((at) =>
        folderLink(
          { name: called(state, at), folder: at.path, domain: at.domain, link: at.link },
          at.link ?? "",
          "Keeps them in",
        ),
      );
  const empty =
    saved === "failed"
      ? "What was recorded could not be read."
      : saved === null
        ? "Reading what was recorded."
        : "Nothing recorded yet.";

  if (live) {
    const { reading, ...says } = session(state, into);
    return {
      ...place,
      reading,
      face: { ...says, rows, empty, links },
      ties: into?.link ? [{ link: into.link, verb: "Records into" }] : [],
    };
  }

  const resting: PlaceReading = failed
    ? { tone: "warn", text: "Not saved", icon: "warning" }
    : saved === "failed"
      ? { tone: "warn", text: "Not checked", icon: "warning" }
      : saved === null
        ? { tone: "quiet", text: "Not read yet" }
        : total > 0
          ? { tone: "quiet", text: `${total.toLocaleString()} saved` }
          : { tone: "quiet", text: "New", icon: "plus" };

  if (state.ask !== null && setup !== null) {
    return {
      ...place,
      reading: resting,
      // The question has the stone to itself: what was saved stands there again after it.
      face: { ...asking(state, state.ask, setup), rows: [], empty: "", links: [] },
      ties: [],
    };
  }

  const acts: PlaceAct[] = [
    {
      id: "new",
      label: "New recording",
      icon: "mic",
      main: true,
      off: off(setup),
      run: state.do.ask,
    },
  ];
  if (failed) acts.push({ id: "dismiss", label: "Dismiss", icon: "check", run: state.do.dismiss });
  if (state.archive && total > 0) {
    acts.push({ id: "all", label: "Open Recordings", icon: "arrow", run: state.do.openAll });
  }
  const kept = failed && (status.segmentsClosed > 0 || status.onDiskBytes > 0);
  const lead = failed
    ? [
        title === null || title.trim() === "" ? null : `${title.trim()} was not saved.`,
        sentence(status.error ?? "The recording stopped and keeper does not know why"),
        kept ? "What was recorded until then is kept." : null,
      ]
        .filter((part) => part !== null)
        .join(" ")
    : // A control that is off says why where it is read, not only when it is pointed at.
      setup === null
      ? null
      : off(setup);
  return {
    ...place,
    reading: resting,
    face: {
      lead,
      acts,
      rows,
      total,
      empty,
      links,
      note:
        total > rows.length && rows.length > 0
          ? `The ${rows.length} newest of ${total.toLocaleString()}.`
          : null,
    },
    ties: [],
  };
}

/**
 * The recording that runs now: starting, live, paused or finishing. The reading says which, on the
 * flag and on the stone; the lead says only what it is and where it goes.
 */
function session(
  { status, recordedMs, level, warning, title, profiles, do: act }: RecordingsState,
  into: Destination | null,
): {
  reading: PlaceReading;
  lead: string | null;
  acts: PlaceAct[];
  level: number | null;
  note: string | null;
} {
  const name = title?.trim() ?? "";
  const where =
    into !== null
      ? into.name === null
        ? ""
        : `into ${trail(into.name, into.folder)}`
      : status.outputPath !== null
        ? inNoDrive(profiles)
        : "";
  const said = [name, where].filter(Boolean).join(", ");
  const whither = said === "" ? null : said[0].toUpperCase() + said.slice(1);
  if (status.state === "preflight" || recordedMs === null || status.state === "stopping") {
    // The clock may be there and stand: nothing is paused, it has not begun or it has ended.
    const text = status.state === "stopping" ? "Saving" : "Starting";
    return {
      reading: { tone: "live", text, icon: "mic" },
      lead: whither,
      acts: [],
      level: null,
      note: null,
    };
  }
  const { clock } = status;
  const paused = isPaused(status);
  const stands = warning?.stands === true;
  const finish: PlaceAct = {
    id: "finish",
    label: "Finish and save",
    icon: "stop",
    main: true,
    run: act.finish,
  };
  const flagAct: PlaceAct = paused
    ? { id: "resume", label: "Go on recording", icon: "play", run: act.resume }
    : { id: "pause", label: "Pause recording", icon: "pause", run: act.pause };
  // Without a clock this keeper has no pause to offer; with one, it says itself whether it can.
  const canPause = clock?.canPause === true;
  return {
    reading: {
      // Nobody paused it: a person who thinks it goes on has to be told that it does not.
      tone: stands ? "warn" : "live",
      text: stands
        ? "Paused by itself"
        : `${paused ? "Paused" : "Recording"}, ${spokenTime(recordedMs)}`,
      icon: stands ? "warning" : paused ? "pause" : "mic",
      clock: clock
        ? { baseMs: clock.recordedMs, sinceMs: clock.runningSinceEpochMs }
        : { baseMs: 0, sinceMs: status.startedAtEpochMs },
      act: canPause ? flagAct : undefined,
    },
    // What went wrong comes first, and where it goes after it: the strip on a folder's stone shows
    // the lead alone.
    lead: warning === null ? whither : sentence(warning.text),
    level: paused ? null : level,
    acts: canPause ? [{ ...flagAct, label: paused ? "Go on" : "Pause" }, finish] : [finish],
    note:
      warning !== null
        ? whither
        : clock !== undefined && !clock.canPause
          ? "A recording cannot be paused on this device yet."
          : null,
  };
}

// ── What it reads ────────────────────────────────────────────────────────────────────────────

/**
 * `status` without what moves with every byte written: the place says only whether there is any, so
 * it is said again when it changed and not at every poll.
 */
function steady(status: RecordingStatusVm): RecordingStatusVm {
  const { clock } = status;
  return {
    ...status,
    segmentsClosed: Math.sign(status.segmentsClosed),
    onDiskBytes: Math.sign(status.onDiskBytes),
    currentSegmentBytes: 0,
    durability: IDLE_RECORDING_STATUS.durability,
    clock: clock && {
      recordedMs: clock.recordedMs,
      runningSinceEpochMs: clock.runningSinceEpochMs,
      canPause: clock.canPause,
    },
  };
}

/**
 * How loud it is, in tenths: a bar shows no finer, and a silent room is not said again every second.
 * `null` where the recorder does not measure it.
 */
export function levelOf({ clock }: RecordingStatusVm): number | null {
  const heard: (RecordingClockVm & { level?: number | null }) | undefined = clock;
  const level = heard?.level;
  if (typeof level !== "number" || !Number.isFinite(level)) return null;
  return Math.round(Math.min(1, Math.max(0, level)) * 10) / 10;
}

/** `value` as it was while it says the same, so a poll that brought nothing new publishes nothing. */
function useSame<T>(value: T): T {
  const kept = useRef(value);
  if (JSON.stringify(kept.current) !== JSON.stringify(value)) kept.current = value;
  return kept.current;
}

/** The newest recordings and which drive each is in: the archive answers that a drive at a time. */
async function readSaved(profiles: readonly RecordingProfileVm[]): Promise<SavedRecordings> {
  const every = {
    query: "",
    tags: [],
    participant: null,
    startTs: null,
    endTs: null,
    durability: null,
    profileId: null,
    limit: ROWS_READ,
  };
  const { rows, total } = await searchRecordings(every);
  if (rows.length === 0) return { rows: [], total };
  const keptIn = new Map<string, string>();
  await Promise.all(
    profiles.map(async ({ id }) => {
      try {
        const inDrive = await searchRecordings({ ...every, profileId: id });
        for (const { sessionId } of inDrive.rows) keptIn.set(sessionId, id);
      } catch (raw) {
        // The recordings are listed without that drive's mark.
        logFailure("places.recordings.drive")(raw);
      }
    }),
  );
  return {
    rows: rows.map((hit) => ({ ...hit, profileId: keptIn.get(hit.sessionId) ?? null })),
    total,
  };
}

const NEW_ASK: RecordingAsk = {
  title: "",
  profileId: null,
  sourceId: null,
  systemAudio: false,
};

/**
 * What the person did and was told of the session that runs. Outside the feed, as the session is:
 * Rust keeps a warning to the session's end, and River may close and open again under it.
 */
interface Known {
  /** The session's folder. */
  of: string | null;
  /** The person paused it from here. */
  paused: boolean;
  /** The warning it went on after: it is told, and what it says of a pause is over. */
  told: string | null;
}
const NOTHING_KNOWN: Known = { of: null, paused: false, told: null };
let known = NOTHING_KNOWN;

/** The session's warning, while it still has something to say. */
function useWarning(status: RecordingStatusVm): {
  warning: RecordingsState["warning"];
  /** The person's own pause is on its way, or was refused. */
  pausing(byPerson: boolean): void;
} {
  const [now, setNow] = useState(known);
  const { outputPath } = status;
  const paused = isPaused(status);
  const stood = useRef(false);
  const know = useCallback((next: Known) => {
    known = next;
    setNow(next);
  }, []);
  useEffect(() => {
    // Not asked yet, or none: what is known of the last session waits for its answer.
    if (outputPath === null) return;
    if (known.of !== outputPath) {
      know({ ...NOTHING_KNOWN, of: outputPath });
    } else if (!paused && (stood.current || known.paused)) {
      know({ of: outputPath, paused: false, told: status.warning });
    }
    stood.current = paused;
  }, [outputPath, paused, status.warning, know]);

  const mine = now.of === outputPath ? now : NOTHING_KNOWN;
  const stands = paused && !mine.paused;
  const { warning: text } = status;
  const warning = useMemo(
    () => (text === null || (!stands && text === mine.told) ? null : { text, stands }),
    [text, stands, mine.told],
  );
  const pausing = useCallback((paused: boolean) => know({ ...known, paused }), [know]);
  return { warning, pausing };
}

const NOWHERE: NodeSlotProps["at"] = [];

/**
 * Publishes Recordings while the map is on screen: the view of the module `recordings`, on the nodes
 * `at`, and on a drive without one in the folder of its `recordings` role.
 */
export function RecordingsPlace({ at = NOWHERE }: Partial<NodeSlotProps>) {
  const hidden = useHiddenViews().includes("recordings");
  return hidden ? null : <RecordingsHere at={at} />;
}

function RecordingsHere({ at }: Pick<NodeSlotProps, "at">) {
  // What a press answered, until the next poll says it (or more) itself.
  const [answered, setAnswered] = useState<{
    over: RecordingStatusVm;
    status: RecordingStatusVm;
  } | null>(null);
  // After a press the next poll comes soon: a start is live here before the idle poll knows.
  const [presses, setPresses] = useState(0);
  useEffect(() => {
    if (presses === 0) return;
    const timer = setTimeout(() => setPresses(0), PRESSED_MS);
    return () => clearTimeout(timer);
  }, [presses]);
  // Nobody sees the flag or the stone: nothing is asked but once, for whether there is a place.
  const seen = useSeen(ID);
  const polled = useRecordingSession(presses > 0 ? 1_000 : IDLE_POLL_MS, seen).status;
  const polledNow = useRef(polled);
  polledNow.current = polled;
  useEffect(() => {
    setAnswered((now) => (now !== null && now.over !== polled ? null : now));
  }, [polled]);
  const latest = answered !== null && answered.over === polled ? answered.status : polled;
  const status = useSame(steady(latest));
  const level = levelOf(latest);
  const { warning, pausing } = useWarning(status);
  const live = isLiveRecording(status);

  const [setup, setSetup] = useState<RecordingAudioSetupVm | null>(null);
  const [profiles, setProfiles] = useState<RecordingsState["profiles"]>(null);
  const [saved, setSaved] = useState<RecordingsState["saved"]>(null);
  const [title, setTitle] = useState<{ of: string; title: string | null } | null>(null);
  const [ask, setAsk] = useState<RecordingAsk | null>(null);
  const asked = useRef(ask);
  asked.current = ask;
  const setupNow = useRef(setup);
  setupNow.current = setup;
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const readSetup = useCallback(() => {
    recordingAudioSetup().then(
      (vm) => {
        if (mounted.current) setSetup(vm);
      },
      (raw: unknown) => {
        logFailure("places.recordings.setup")(raw);
        if (!mounted.current) return;
        // What it said before stands; a device that never answered cannot record from here.
        setSetup(
          (now) =>
            now ?? {
              available: false,
              sentence: "keeper could not ask this device what it can record.",
              systemAudio: false,
              sources: [],
              destinations: [],
              lastProfileId: null,
            },
        );
      },
    );
  }, []);

  const reading = useRef(0);
  const readArchive = useCallback(() => {
    reading.current += 1;
    const turn = reading.current;
    const current = () => mounted.current && turn === reading.current;
    recordingDestinationProfiles()
      .then(
        (next) => {
          if (current()) setProfiles(next);
          return next;
        },
        (raw: unknown) => {
          logFailure("places.recordings.profiles")(raw);
          // Those read before still keep recordings; without any, which drive it is is not known.
          if (current()) setProfiles((now) => now ?? "failed");
          return [];
        },
      )
      .then(async (next) => {
        const read = await readSaved(next);
        if (current()) setSaved(read);
      })
      .catch((raw: unknown) => {
        logFailure("places.recordings.saved")(raw);
        // What was read before is still what is there.
        if (current()) setSaved((now) => (now === null || now === "failed" ? "failed" : now));
      });
  }, []);

  useEffect(() => {
    readSetup();
    readArchive();
    const stops: (() => void)[] = [];
    let here = true;
    for (const listening of [
      listenRecordingsReconciled(readArchive),
      listenRecordingRemoved(readArchive),
    ]) {
      listening.then((stop) => {
        if (here) stops.push(stop);
        else stop();
      }, logFailure("places.recordings.listen"));
    }
    return () => {
      here = false;
      for (const stop of stops) stop();
    };
  }, [readSetup, readArchive]);

  // Somebody looks again: what could not be read, or could not record, may be there by now.
  const amiss = useRef({ setup: false, archive: false });
  amiss.current = {
    setup: setup !== null && off(setup) !== null,
    archive: profiles === "failed" || saved === "failed",
  };
  useEffect(() => {
    if (!seen) return;
    if (amiss.current.setup) readSetup();
    if (amiss.current.archive) readArchive();
  }, [seen, readSetup, readArchive]);

  // A session that ended is in the archive a moment later.
  const { outputPath } = status;
  const missing =
    !live &&
    status.state !== "idle" &&
    outputPath !== null &&
    saved !== null &&
    saved !== "failed" &&
    !saved.rows.some((hit) => isSession(hit, status));
  const waits = useRef(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each read that still lacks it waits again.
  useEffect(() => {
    if (!missing) {
      waits.current = 0;
      return;
    }
    if (waits.current >= INDEX_WAITS_MS.length) return;
    const timer = setTimeout(readArchive, INDEX_WAITS_MS[waits.current]);
    waits.current += 1;
    return () => clearTimeout(timer);
  }, [missing, saved, outputPath, readArchive]);

  // What the session is called: its manifest says, which a start writes after its folder.
  const { state } = status;
  // biome-ignore lint/correctness/useExhaustiveDependencies: each new state is a moment to ask again.
  useEffect(() => {
    if (outputPath === null) return;
    let here = true;
    recordingSessionMeta(outputPath).then((meta) => {
      if (here) setTitle({ of: outputPath, title: meta?.title.trim() || null });
    }, logFailure("places.recordings.title"));
    return () => {
      here = false;
    };
  }, [outputPath, state]);

  // One runs, whoever started it: the choices for another are closed.
  useEffect(() => {
    if (live) setAsk(null);
  }, [live]);

  const { folders, drives } = useDriveFolders(findRecordingsFolders);

  const act = useMemo<RecordingsDo>(() => {
    const refusal = (source: string, fallback: string) => (raw: unknown) => {
      logFailure(source)(raw);
      return sentence(syncErrorMessage(raw, fallback));
    };
    const settle = (next: RecordingStatusVm) => {
      if (mounted.current) {
        setAnswered({ over: polledNow.current, status: next });
        setPresses((n) => n + 1);
      }
      return null;
    };
    return {
      ask() {
        // A microphone may have been plugged in since: asked again as the choices open.
        readSetup();
        setAsk(NEW_ASK);
        return null;
      },
      change: (part) => setAsk((now) => (now === null ? now : { ...now, ...part })),
      cancel: () => setAsk(null),
      async start() {
        const [choice, can] = [asked.current, setupNow.current];
        if (choice === null || can === null) return null;
        const at = chosenDestination(choice, can);
        if (at === undefined) return off(can);
        try {
          const next = await recordingAudioStart({
            profileId: at.profileId,
            title: choice.title.trim() || null,
            sourceId: choice.sourceId,
            systemAudio: can.systemAudio && choice.systemAudio,
          });
          // The session before this one may have been renamed: that has nothing to say of this one.
          clearRecordingSessionMove();
          if (mounted.current) setAsk(null);
          return settle(next);
        } catch (raw) {
          return refusal("places.recordings.start", "keeper could not start the recording")(raw);
        }
      },
      pause() {
        // Said before it is done: a poll may bring the standing clock before the answer comes.
        pausing(true);
        return recordingPause().then(settle, (raw: unknown) => {
          pausing(false);
          return refusal("places.recordings.pause", "keeper could not pause the recording")(raw);
        });
      },
      resume: () =>
        recordingResume().then(
          settle,
          refusal("places.recordings.resume", "keeper could not go on with the recording"),
        ),
      finish: () =>
        recordingStop().then(
          // It ends by itself from here: said at once, not at the next poll.
          () =>
            recordingStatus().then(settle, (raw: unknown) => {
              logFailure("places.recordings.status")(raw);
              return null;
            }),
          refusal("places.recordings.finish", "keeper could not stop the recording"),
        ),
      dismiss: () =>
        recordingAcknowledge().then(
          settle,
          refusal("places.recordings.dismiss", "keeper could not dismiss it"),
        ),
      play: (path) => {
        recordingOpenPath(path).catch(
          sayFailure("places.recordings.play", "keeper could not open the recording."),
        );
      },
      reveal: (path) =>
        revealPath(path).then(
          () => null,
          refusal("places.recordings.reveal", "keeper could not show the recording's folder"),
        ),
      openAll() {
        goToView("recordings");
        return null;
      },
    };
  }, [readSetup, pausing]);

  const archive = useViewsHere().has("recordings");
  const canReveal = useCapabilitiesStore((s) => s.capabilities.revealInFileManager);
  // What time alone changes: the spoken length of one that runs, and what is no longer just saved.
  const running = live && status.clock?.runningSinceEpochMs !== null;
  const beat = Math.floor(Date.now() / (running ? SPOKEN_LAG_MS : 60_000));
  const sessionTitle = title !== null && title.of === outputPath ? title.title : null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: `beat` is when the time is read again.
  const vm = useMemo(
    () =>
      recordingsVm({
        status,
        recordedMs: live ? recordedMsAt(status, Date.now()) : null,
        level,
        warning,
        title: sessionTitle,
        profiles,
        folders,
        at,
        drives,
        setup,
        saved,
        ask,
        archive,
        canReveal,
        nowMs: Date.now(),
        do: act,
      }),
    [
      status,
      live,
      level,
      warning,
      beat,
      sessionTitle,
      profiles,
      folders,
      at,
      drives,
      setup,
      saved,
      ask,
      archive,
      canReveal,
      act,
    ],
  );
  useEffect(() => publishPlace(ID, vm), [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
