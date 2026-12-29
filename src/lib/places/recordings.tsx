/**
 * Recordings on the river map (epic-journey-places, E06-REQ-14): pause a recording and go on, finish
 * it, and list what was recorded. What starts one is the module's own fill (`recordings-create.ts`),
 * and stands on this stone beside the rows; what a row opens is another (`recordings-open.tsx`).
 *
 * {@link recordingsVm} is the whole of what the place says, over plain values;
 * {@link RecordingsPlace} reads them and publishes. The live session is Rust's, asked for through
 * the same hook as the Recording view, so what was started anywhere in keeper reads the same here.
 * Nothing starts from the flag: starting asks where it goes, on the stone (graph-modules E03 S3).
 * The whole archive, with its search and all that can be done with one, is `Find`: the Recordings view's
 * own list in place of the rows (`recordings-stone-body.tsx`, which comes with the press).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceLink,
  PlaceReading,
  PlaceReturn,
  PlaceRow,
  PlaceSaid,
  PlaceTarget,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import {
  IDLE_RECORDING_STATUS,
  isLiveRecording,
  recordedMsAt,
  useRecordingSession,
} from "@/hooks/use-recording-session";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { logFailure } from "@/lib/failure";
import { spelled } from "@/lib/folder-spelling";
import {
  type RecordingHitVm,
  type RecordingProfileVm,
  type RecordingStatusVm,
  recordingAcknowledge,
  recordingPause,
  recordingQuietAlarm,
  recordingResume,
  recordingSessionMeta,
  recordingStatus,
  recordingStop,
  revealPath,
} from "@/lib/ipc/client";
import type { RecordingAlarmKind } from "@/lib/ipc/gen/RecordingAlarmKind";
import type { RecordingAudioSetupVm } from "@/lib/ipc/gen/RecordingAudioSetupVm";
import type { RecordingClockVm } from "@/lib/ipc/gen/RecordingClockVm";
import type { RecordingsOf } from "@/lib/ipc/gen/RecordingsOf";
import { openRecording } from "@/lib/open-recording";
import { formatSize, outsideSaid, TIME_UNCERTAIN } from "@/lib/recording-format";
import { RECORDING_KINDS } from "@/lib/recording-kinds";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { REVEAL_LABEL } from "@/lib/stores/platform";
import { syncErrorMessage } from "@/lib/stores/sync";
import { drillOf, useDrill } from "./drill";
import { type DriveFolder, findRecordingsFolders, useDriveFolders } from "./drive-folders";
import { type DriveHere, driveName } from "./drive-name";
import { loadingPlace, RECORDINGS_SIGN } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import { createsStore, drawnStore, type NodeCreate, publishPlace, THE_LINE } from "./published";
import { titleOf, whenLabel } from "./recording-title";
import {
  failedFor,
  forgetRecordingsHere,
  type RecordingsHere as RecordingsHereStore,
  readRecordingSetup,
  recordingsHere,
  sentence,
  stillHolds,
} from "./recordings-here";
import type { Following } from "./recordings-saved";
import { landOnRiverNow } from "./requested-place";
import { useSeen, useViewsHere } from "./views-here";

export { sentence };

const ID = RECORDINGS_SIGN.id;
const FIND = "find";

/** Open on the stone: the archive with its search. */
const finding = drillOf<typeof FIND>(ID);

export const loadRecordingsStoneBody = () =>
  import("@/components/recordings/recordings-stone-body").then(
    (module) => module.RecordingsStoneBody,
  );

/** How often keeper is asked whether a recording runs while none does, as the hidden banner asks. */
export const IDLE_POLL_MS = 5_000;
/** How long after a press keeper is asked every second. */
const PRESSED_MS = 10_000;
/**
 * How far the spoken time may be behind while one runs. The clock drawn in its place ticks by
 * itself, so the place is not said again for a second that passed.
 */
export const SPOKEN_LAG_MS = 15_000;
/** How long a finished recording is `Just saved`. */
export const JUST_SAVED_MS = 10 * 60_000;

// ── What it says ─────────────────────────────────────────────────────────────────────────────

/**
 * A recording, and the drive's id it is kept in (`null`: a plain folder). One that this device's index
 * does not know, only its drive's rows, has no `absolutePath`.
 */
export interface SavedRecording extends RecordingHitVm {
  profileId: string | null;
  /** Its drive's, where that was read. */
  domain?: string;
  /** Its drive has it, and its files are not on this device. */
  elsewhere?: boolean;
  /** Its folder's entry in that drive, where the drive has it. */
  entry?: string;
  /** And where that is: the drive, the folder in it, and the entries of its sound and pictures. */
  inDrive?: { drive: string; folder: string; media: readonly string[] };
  /** Its meeting, or those it could be of, as rows under its own (D-69). */
  under?: PlaceRow[];
}

export interface SavedRecordings {
  rows: readonly SavedRecording[];
  /** All there are, which may be more than `rows`. */
  total: number;
  /** The one kind these are of, where not every one was asked for; and how many there are of all. */
  only?: RecordingsOf;
  all?: number;
  /** The folders left out of `rows` by that, as the drives name them. */
  leftOut?: readonly { domain: string; folder: string }[];
  /** How many keeper's index on this device holds, whatever is listed of them. */
  indexed?: number;
  /** Something has said of a recording here what kind it is. */
  sorted?: boolean;
  /** Whose could not be read, as one sentence; nothing when all were. */
  unread?: string;
}

/** What the stone does. A sentence is a refusal. */
export interface RecordingsDo {
  pause(): Promise<string | null>;
  resume(): Promise<string | null>;
  finish(): Promise<string | null>;
  dismiss(): Promise<string | null>;
  /** The person knows that the microphone is silent, and records on without it. */
  quiet(): Promise<string | null>;
  reveal(path: string): Promise<string | null>;
  /** The archive with its search, on the stone. */
  find(): null;
  /** Opens Find directly in drill state once the map routes to Recordings' own stone. */
  findOnStone?(): void;
  /** From there to the list, and away from the stone. */
  back(): void;
  leave(): void;
  /** Where a screen, an app or a camera is chosen to record. */
  room(): null;
  /** Lists only those of a kind, or all of them again. */
  only(kind: RecordingsOf | undefined): void;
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
  /** The one kind the person asked for: `saved` may still be of another. */
  only?: RecordingsOf;
  /** What can be started here, and what that asks; `null` while no fill says it. */
  create: NodeCreate | null;
  /** The settings of recordings, which an act opens here; none while no fill has them. */
  settings?: SettingsHere | null;
  /** keeper's index on this device holds some: what `Find` searches, on every desktop. */
  archive: boolean;
  /** That archive stands on the stone; and where the list goes on after it. */
  finds?: boolean;
  returnTo?: PlaceReturn | null;
  /** Why one asked for from elsewhere in keeper did not begin. */
  refused?: RecordingsHereStore["refused"];
  /** keeper has its Recording view here: this device records more than sound. */
  films?: boolean;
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

/** In the list of them an untitled one is its moment alone: the words before it would be all the
 * same, and cut the moment off where the stone is narrow. */
const listedAs = (title: string | null, startedMs: number | null, folder: string): string =>
  startedMs !== null && !title?.trim() ? whenLabel(startedMs) : titleOf(title, startedMs, folder);

/** Whether `path` is inside `root`. Rust composed both; this only tells which root it is. */
function isIn(root: string, path: string): boolean {
  return path === root || path.startsWith(root.endsWith("/") ? root : `${root}/`);
}

/** Whose recordings' folder holds `path`; `undefined` for a plain folder. */
export function profileOf(
  profiles: readonly RecordingProfileVm[],
  path: string,
): RecordingProfileVm | undefined {
  return profiles
    .filter(({ recordingsRoot }) => isIn(recordingsRoot, path))
    .sort((a, b) => b.recordingsRoot.length - a.recordingsRoot.length)[0];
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

/** What says where a session goes. */
type Where = Pick<RecordingsState, "status" | "profiles" | "folders" | "drives" | "setup">;

/** The drive keeper keys as `id`, as either list that names both says. */
function driveAt({ folders, setup }: Where, id: string | null): DriveHere | null {
  if (id === null) return null;
  return (
    [...folders, ...(setup?.destinations ?? [])].find(({ profileId }) => profileId === id) ?? null
  );
}

/** What a drive is called here: the device's drives, and those a recording can go to. */
const called = ({ drives, setup }: Where, at: DriveHere): string =>
  driveName(at, [...drives, ...(setup?.destinations ?? [])]);

/** Where the session on this device goes, by the root that holds it; `null` for a plain folder. */
function destinationOf(state: Where): Destination | null {
  const { outputPath } = state.status;
  if (outputPath === null || state.profiles === null || state.profiles === "failed") return null;
  const profile = profileOf(state.profiles, outputPath);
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
export const trail = (name: string, folder: string): string => [name, ...steps(folder)].join(" › ");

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

/** Whether the row is the session on this device. */
const isSession = (hit: RecordingHitVm, status: RecordingStatusVm): boolean =>
  status.outputPath !== null &&
  (hit.absolutePath === status.outputPath || status.outputPath.endsWith(`/${hit.relativePath}`));

/** Where no drive was read, the disk says whether its sound is here. */
const isElsewhere = ({ elsewhere, outside }: SavedRecording) =>
  elsewhere ?? outside?.here === false;

/** What a press on it leads to: `undefined` where nothing plays it. */
export function openedBy(hit: SavedRecording): PlaceTarget | undefined {
  // The index plays what is here; anything else that its drive has is opened by its entry there.
  if ((isElsewhere(hit) || hit.playablePath === null) && hit.inDrive === undefined) return;
  const title = titleOf(hit.title, hit.startedTs, hit.relativePath);
  return { to: "open", what: { module: ID, id: hit.sessionId, title } };
}

function savedRow(state: RecordingsState, hit: SavedRecording): PlaceRow {
  const { outside } = hit;
  const elsewhere = isElsewhere(hit);
  const detail = [
    elsewhere ? "On the server" : null,
    outside?.timeUncertain ? TIME_UNCERTAIN : null,
    hit.durationMs === null ? formatSize(hit.totalBytes) : lengthOf(hit.durationMs),
    ...(outside === undefined ? [] : outsideSaid(outside)),
  ]
    .filter((part) => part !== null)
    .join(" · ");
  return {
    id: hit.sessionId,
    title: listedAs(hit.title, hit.startedTs, hit.relativePath),
    detail,
    // No sign to play: a press on the row only selects it.
    icon: elsewhere ? "drive" : "mic",
    drive: driveOf(hit.domain ?? driveAt(state, hit.profileId)?.domain),
    atMs: hit.startedTs,
    target: openedBy(hit),
    acts:
      state.canReveal && hit.absolutePath !== ""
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

/** Whether only what is said to be of a kind is listed. Where silence is hidden, what nobody sorted stands. */
const isOfOneKind = ({ only }: SavedRecordings) => only !== undefined && only !== "spoken";

/**
 * Whether the session in folder `path` is not listed because of its kind, and not because it is new. Another
 * drive's folder of the same name is not this one; `into` is where the session went, as far as that is known.
 */
const isLeftOut = ({ leftOut = [] }: SavedRecordings, path: string, into?: string | null) =>
  leftOut.some(
    ({ domain, folder }) =>
      (into == null || domain === into) && `/${spelled(path)}`.endsWith(`/${spelled(folder)}`),
  );

/** The archive as rows, the session that just ended first and marked, one that runs left out. */
function rowsOf(state: RecordingsState): { rows: PlaceRow[]; total: number } {
  const { status, saved } = state;
  // Of one kind: the drives say of which each is, and the session that just ended is of none yet.
  if (saved !== null && saved !== "failed" && isOfOneKind(saved)) {
    const rows = saved.rows.flatMap((hit) => [savedRow(state, hit), ...(hit.under ?? [])]);
    return { rows, total: saved.total };
  }
  const { rows: hits, total } =
    saved === null || saved === "failed" ? { rows: [], total: 0 } : saved;
  // The same folder in another drive is not this session's: the index says where it is, a row its drive.
  const into = destinationOf(state)?.domain;
  const own = hits.find(
    (hit) => isSession(hit, status) && (hit.absolutePath !== "" || hit.domain === into),
  );
  const others = hits
    .filter((hit) => hit !== own)
    .flatMap((hit) => [savedRow(state, hit), ...(hit.under ?? [])]);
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
    return { rows: [row, ...(own.under ?? []), ...others], total };
  }
  if (failed) return { rows: others, total };
  if (saved !== null && saved !== "failed" && isLeftOut(saved, status.outputPath, into))
    return { rows: others, total };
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

/** What Recordings is on the map now; `null` where this device has nothing of it. */
export function recordingsVm(state: RecordingsState): PlaceVm | null {
  const { status, setup, saved, title, create } = state;
  const live = isLiveRecording(status);
  const unread = saved === "failed" ? undefined : saved?.unread;
  const failed = status.state === "failed";
  const { rows, total: found } = rowsOf(state);
  const listed = rows.filter(({ inset }) => !inset).length;
  const read = saved === "failed" ? null : saved;
  // How many are saved is said of all, whatever is listed of them.
  const total = read?.only === undefined ? found : (read.all ?? read.total) + (found - read.total);
  const { only } = state;
  // What was read last is of another kind than the person asks for now.
  const isTurning = read !== null && read.only !== only;
  const choices =
    read !== null && (read.sorted === true || only !== undefined || read.only !== undefined)
      ? [
          {
            id: "kind",
            label: "Show",
            value: only ?? "all",
            narrows: true,
            options: RECORDING_KINDS.map(({ id, label }) => ({ id, label })),
            choose: (id: string) =>
              state.do.only(RECORDING_KINDS.find((kind) => kind.id === id)?.of),
          },
        ]
      : [];
  const stones = stonesOf(state.at ?? [], state.folders);
  // Nothing to record with, and nothing recorded: Recordings is not on this device.
  if (!live && !failed && total === 0) {
    // Until both were read nobody knows, and the flag keeps its place meanwhile.
    if (setup === null || saved === null) {
      return { ...loadingPlace(RECORDINGS_SIGN), folders: stones };
    }
    if (!setup.available && saved !== "failed" && !unread) return null;
  }

  const into = live ? destinationOf(state) : null;
  const place = {
    ...RECORDINGS_SIGN,
    folders: stones,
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
    saved === "failed" || unread
      ? "What was recorded could not be read."
      : saved === null || isTurning
        ? "Reading what was recorded."
        : only !== undefined
          ? "No recording here is of this kind."
          : "Nothing recorded yet.";

  /** What every face of it carries, whatever has the stone. */
  const said = { refused: state.refused, onLeave: state.do.leave };
  /** On a folder stone, Find routes to Recordings' own stone and never renders a drilled body inline. */
  const withFolder = (vm: PlaceVm): PlaceVm => ({
    ...vm,
    within: (): PlaceSaid => {
      const undrilled = finds ? recordingsVm({ ...state, finds: false }) : null;
      const base = undrilled ?? vm;
      const acts = base.face.acts.map((act) =>
        act.id === FIND
          ? {
              ...act,
              target: {
                to: "place" as const,
                id: ID,
                own: true,
                first: () => {
                  (state.do.findOnStone ?? state.do.find)();
                },
              },
            }
          : act,
      );
      return { reading: base.reading, face: { ...base.face, acts }, more: false };
    },
  });

  /** The archive with its search has the stone in place of the list. */
  const withFind = (reading: PlaceReading, acts: PlaceAct[], note: string | null): PlaceVm =>
    withFolder({
      ...place,
      reading,
      face: {
        crumb: "Find",
        cancel: state.do.back,
        cancelLabel: "All recordings",
        acts,
        body: loadRecordingsStoneBody,
        rows: [],
        empty: "",
        links: [],
        note,
        ...said,
      },
      ties: [],
    });
  const finds = state.finds === true;

  if (live) {
    const { reading, ...says } = session(state, into);
    // One that runs is said there too, and can be stopped: it is in sight wherever the person is.
    if (finds) {
      const { warning } = state;
      const now = isPaused(status) ? "A recording is paused." : "A recording runs.";
      return withFind(reading, says.acts, warning === null ? now : sentence(warning.text));
    }
    return withFolder({
      ...place,
      reading,
      face: {
        ...says,
        ...(choices.length === 0 ? {} : { choices }),
        rows: isTurning ? [] : rows,
        empty,
        links,
        note: says.note ?? unread ?? null,
        returnTo: state.returnTo,
        ...said,
      },
      ties: into?.link ? [{ link: into.link, verb: "Records into" }] : [],
    });
  }

  const resting: PlaceReading = failed
    ? { tone: "warn", text: "Not saved", icon: "warning" }
    : saved === "failed"
      ? { tone: "warn", text: "Not checked", icon: "warning" }
      : saved === null
        ? { tone: "quiet", text: "Not read yet" }
        : total > 0
          ? { tone: "quiet", text: `${total.toLocaleString()} saved` }
          : unread
            ? { tone: "quiet", text: "Not read yet" }
            : { tone: "quiet", text: "New", icon: "plus" };

  if (create !== null && create.asks !== null) {
    return withFolder({
      ...place,
      reading: resting,
      // The question has the stone to itself: what was saved stands there again after it.
      face: { ...create.asks, rows: [], empty: "", links: [], ...said },
      ties: [],
    });
  }

  if (finds) return withFind(resting, [], unread ?? null);

  // So have the settings, until they are closed.
  if (state.settings?.face) {
    return withFolder({
      ...place,
      reading: resting,
      face: { ...state.settings.face, ...said },
      ties: [],
    });
  }

  const acts: PlaceAct[] = create === null ? [] : [create.act];
  if (failed) acts.push({ id: "dismiss", label: "Dismiss", icon: "check", run: state.do.dismiss });
  if (state.films) {
    acts.push({
      id: "room",
      label: "Screen, app or camera",
      icon: "computer",
      run: state.do.room,
    });
  }
  if (state.archive && total > 0) {
    acts.push({ id: FIND, label: "Find", icon: "search", run: state.do.find });
  }
  if (state.settings) acts.push(state.settings.act);
  const kept = failed && (status.segmentsClosed > 0 || status.onDiskBytes > 0);
  const why = failed
    ? [
        title === null || title.trim() === "" ? null : `${title.trim()} was not saved.`,
        // Said already where its start was refused, and there it stands.
        state.refused != null && failedFor(state.refused.text, status)
          ? null
          : sentence(status.error ?? "The recording stopped and keeper does not know why"),
        kept ? "What was recorded until then is kept." : null,
      ]
    : // A control that is off says why where it is read, not only when it is pointed at.
      [create?.why];
  const lead = [...why, unread].filter(Boolean).join(" ") || null;
  return withFolder({
    ...place,
    reading: resting,
    face: {
      lead,
      ...(choices.length === 0 ? {} : { choices }),
      acts,
      rows: isTurning ? [] : rows,
      total: isTurning ? 0 : found,
      empty,
      links,
      note:
        !isTurning && found > listed && listed > 0
          ? `The ${listed} newest of ${found.toLocaleString()}.`
          : null,
      returnTo: state.returnTo,
      ...said,
    },
    ties: [],
  });
}

/** What an alarm is called on a flag. */
const ALARMS: Record<RecordingAlarmKind, string> = {
  micSilent: "Microphone silent",
  nothingHeard: "No sound recorded",
};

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
  // What is being lost right now comes before all else, until the person says that they know.
  const alarm = status.alarm !== undefined && !status.alarm.quiet ? status.alarm : null;
  const quiet: PlaceAct[] =
    alarm === null
      ? []
      : [{ id: "quiet", label: "Record without microphone", icon: "mic", run: act.quiet }];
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
      tone: stands || alarm !== null ? "warn" : "live",
      text: stands
        ? "Paused by itself"
        : alarm !== null
          ? ALARMS[alarm.kind]
          : `${paused ? "Paused" : "Recording"}, ${spokenTime(recordedMs)}`,
      icon: stands || alarm !== null ? "warning" : paused ? "pause" : "mic",
      clock: clock
        ? { baseMs: clock.recordedMs, sinceMs: clock.runningSinceEpochMs }
        : { baseMs: 0, sinceMs: status.startedAtEpochMs },
      act: canPause ? flagAct : undefined,
    },
    // What went wrong comes first, and where it goes after it: the strip on a folder's stone shows
    // the lead alone.
    lead:
      alarm !== null
        ? sentence(alarm.message)
        : warning !== null
          ? sentence(warning.text)
          : status.alarm !== undefined
            ? sentence(status.alarm.message)
            : whither,
    level: paused ? null : level,
    acts: [
      ...quiet,
      ...(canPause ? [{ ...flagAct, label: paused ? "Go on" : "Pause" }, finish] : [finish]),
    ],
    note:
      warning !== null || status.alarm !== undefined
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
  // The line at the right of a bar says of one that runs, wherever it was started; it wants nothing of the archive.
  const spoken = useSeen(THE_LINE);
  const polled = useRecordingSession(presses > 0 ? 1_000 : IDLE_POLL_MS, seen || spoken).status;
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

  const setup = useStore(recordingsHere, (s) => s.setup);
  useEffect(() => {
    readRecordingSetup();
    return forgetRecordingsHere;
  }, []);
  const [profiles, setProfiles] = useState<RecordingsState["profiles"]>(null);
  const [saved, setSaved] = useState<RecordingsState["saved"]>(null);
  const [title, setTitle] = useState<{ of: string; title: string | null } | null>(null);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // The list comes once the map has drawn, which waits for none of it.
  const drawn = useStore(drawnStore, (s) => s.drawn);
  const [list, setList] = useState<Following | null>(null);
  const [only, setOnly] = useState<RecordingsOf | undefined>(undefined);
  useEffect(() => list?.only(only), [list, only]);
  useEffect(() => {
    if (!drawn) return;
    let here = true;
    let stop = () => {};
    import("./recordings-saved").then(
      ({ followSaved }) => {
        if (!here) return;
        const following = followSaved(setProfiles, setSaved);
        stop = following.stop;
        setList(following);
      },
      (raw: unknown) => {
        logFailure("places.recordings.saved")(raw);
        if (here) setSaved("failed");
      },
    );
    return () => {
      here = false;
      stop();
    };
  }, [drawn]);
  useEffect(() => list?.look(seen), [list, seen]);

  const { folders, drives } = useDriveFolders(findRecordingsFolders);
  // A session that ended is in the archive a moment later.
  const { outputPath } = status;
  const into = destinationOf({ status, profiles, folders, drives, setup })?.domain;
  const missing =
    !live &&
    status.state !== "idle" &&
    outputPath !== null &&
    saved !== null &&
    saved !== "failed" &&
    // Of one kind it is not listed, saved or not.
    !isOfOneKind(saved) &&
    !isLeftOut(saved, outputPath, into) &&
    // Its drive's rows may know it first: what plays it is the archive's to say.
    !saved.rows.some((hit) => hit.absolutePath !== "" && isSession(hit, status));
  useEffect(() => list?.expect(missing ? outputPath : null), [list, missing, outputPath]);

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
  const create = useStore(createsStore, (s) => s[ID] ?? null);
  const settings = useSettingsHere(ID);
  const { at: finds, returnTo } = useDrill(finding);
  const refused = useStore(recordingsHere, (s) => s.refused);
  // Asked as the status changes, and not as a refusal comes: the poll may still be behind what it speaks of.
  useEffect(() => {
    const { refused } = recordingsHere.getState();
    if (refused !== null && !stillHolds(refused, status))
      recordingsHere.setState({ refused: null });
  }, [status]);
  // What a new one asks has the stone to itself, from wherever it was asked for.
  const asks = create !== null && create.asks !== null;
  useEffect(() => {
    if (asks) finding.leave();
  }, [asks]);
  useEffect(() => {
    if (!live) return;
    create?.asks?.close?.();
    settings?.face?.cancel?.();
  }, [live, create, settings]);

  useEffect(() => recordingsHere.setState({ folders, drives }), [folders, drives]);
  useEffect(
    () => recordingsHere.setState({ profiles: Array.isArray(profiles) ? profiles : [] }),
    [profiles],
  );
  useEffect(() => {
    if (saved !== null && saved !== "failed") recordingsHere.setState({ listed: saved.rows });
  }, [saved]);

  /** What a press answered is said at once, and the next poll comes soon. */
  const settle = useCallback((next: RecordingStatusVm) => {
    if (mounted.current) {
      setAnswered({ over: polledNow.current, status: next });
      setPresses((n) => n + 1);
    }
    return null;
  }, []);
  useEffect(
    () =>
      recordingsHere.subscribe(({ started, awaited }, before) => {
        // It is about to run, and the stone is to show it: the list stands, and the next poll comes soon.
        if (awaited > before.awaited) {
          finding.leave();
          setPresses((n) => n + 1);
        }
        if (started !== null && started !== before.started) settle(started);
      }),
    [settle],
  );

  const act = useMemo<RecordingsDo>(() => {
    const refusal = (source: string, fallback: string) => (raw: unknown) => {
      logFailure(source)(raw);
      return sentence(syncErrorMessage(raw, fallback));
    };
    return {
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
      quiet: () =>
        recordingQuietAlarm().then(
          settle,
          refusal("places.recordings.quiet", "keeper could not quiet the alarm"),
        ),
      reveal: (path) =>
        revealPath(path).then(
          () => null,
          refusal("places.recordings.reveal", "keeper could not show the recording's folder"),
        ),
      find() {
        const open = () => finding.open(FIND, FIND);
        // On a drive's own folder stands a strip, which has no room for a list: its own stone has.
        if (document.querySelector(`[data-place-stone="${ID}"]`) !== null) open();
        else landOnRiverNow(ID, { own: true, onArrive: open });
        return null;
      },
      findOnStone() {
        finding.open(FIND, FIND);
      },
      back: finding.back,
      leave() {
        finding.leave();
        recordingsHere.setState({ refused: null });
      },
      room() {
        openRecording("room");
        return null;
      },
      only: setOnly,
    };
  }, [settle, pausing]);

  // Not where only the drives' rows know of recordings, as a drive without a folder on this device: the index has none of them.
  const archive = saved !== null && saved !== "failed" && (saved.indexed ?? 0) > 0;
  const films = useViewsHere().has("recording");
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
        only,
        create,
        settings,
        archive,
        finds: finds !== null,
        returnTo,
        refused,
        films,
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
      only,
      create,
      settings,
      archive,
      finds,
      returnTo,
      refused,
      films,
      canReveal,
      act,
    ],
  );
  useEffect(() => {
    publishPlace(ID, vm);
    recordingsHere.setState({ stands: vm !== null });
  }, [vm]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
