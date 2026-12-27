/**
 * The river map's shell half for `bun run dev` (epic-journey-places): the flags, kept searches and
 * seen notices, what the device uses, and keeper's open windows. A viewing aid; the rules are Rust's
 * (`keeper_settings::journey_places`, `device_facts.rs`, `keeper_windows.rs`).
 *
 * The browser rig opens a node's window as a tab, so what is kept lives in `localStorage`: every tab
 * shows the same flags, a change in one reaches the others, and they are there after a reload. Put
 * anything else under {@link KEPT_KEY} to see a damaged value start over.
 */
import { emit } from "@tauri-apps/api/event";
import type { HistoryChange, PlacesChange } from "@/components/graph-journey/places/contract";
import { KEEPER_WINDOWS_CHANGED_EVENT } from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import type { DriveRecordingVm } from "@/lib/ipc/gen/DriveRecordingVm";
import type { HqDeviceVm } from "@/lib/ipc/gen/HqDeviceVm";
import type { JourneyHistoryVm } from "@/lib/ipc/gen/JourneyHistoryVm";
import type { JourneyPlacesVm } from "@/lib/ipc/gen/JourneyPlacesVm";
import type { KeeperWindowVm } from "@/lib/ipc/gen/KeeperWindowVm";
import type { RecordingAudioDestinationVm } from "@/lib/ipc/gen/RecordingAudioDestinationVm";
import type { RecordingHitVm } from "@/lib/ipc/gen/RecordingHitVm";
import type { RecordingsInDriveVm } from "@/lib/ipc/gen/RecordingsInDriveVm";
import type { RecordingsOf } from "@/lib/ipc/gen/RecordingsOf";
import type { RecordingsSortedVm } from "@/lib/ipc/gen/RecordingsSortedVm";
import { admitsCommand } from "@/lib/places/command-name";
import { walked } from "@/lib/places/history";
import { applied } from "@/lib/places/kept";
import { TALKS, talkDate } from "./calendar-fixture";
import { DESTINATIONS, RECORDING_MOCK_PROFILES } from "./recording-fixture";
import { recordingEntries, serveSounds } from "./recording-open-fixture";

const KEPT_KEY = "keeper.mock.journey-places";
const HISTORY_KEY = "keeper.mock.journey-history";
/** Rust's bounds, those a person can meet. */
const SEARCHES_MAX = 64;
const QUESTION_MAX = 20 * 1024;
const VISITS_MAX = 500;
/** The slash commands keeper has itself. */
const OWN = ["cypher", "nixi", "recording"];

const FIRST: JourneyPlacesVm = {
  pins: [
    ...["recordings", "messages", "settings", "notifications"].map((id) => ({
      kind: "place" as const,
      id,
    })),
    null,
  ],
  searches: [],
  seen: {},
};

function kept(): JourneyPlacesVm {
  try {
    const stored = JSON.parse(localStorage.getItem(KEPT_KEY) ?? "null");
    return withCommands(Array.isArray(stored?.pins) ? stored : FIRST);
  } catch (error) {
    console.debug("[mock-shell] what is kept of the map does not read", error);
    return withCommands(FIRST);
  }
}

/** As Rust settles them when it reads: nothing is seen anew, and everything saved has a command. */
const withCommands = (doc: JourneyPlacesVm): JourneyPlacesVm =>
  applied(doc as Parameters<typeof applied>[0], { kind: "see", notices: [], atMs: 0 });

function history(): JourneyHistoryVm {
  try {
    const stored = JSON.parse(localStorage.getItem(HISTORY_KEY) ?? "null");
    return Array.isArray(stored?.visits) ? stored : { off: false, visits: [] };
  } catch (error) {
    console.debug("[mock-shell] the history of the map does not read", error);
    return { off: false, visits: [] };
  }
}

/** Why Rust refuses `change`, or `null`. */
export function refusal(change: PlacesChange, doc: JourneyPlacesVm): string | null {
  if ("slot" in change && !(change.slot in FIRST.pins)) {
    return "There is room for five flags on the bank. Take one down first.";
  }
  if (change.kind === "command") {
    const name = change.name.trim().replace(/^\//, "").toLowerCase();
    if (doc.commands?.[change.of] === undefined) {
      return "This is not saved any more, so it has no command.";
    }
    if (name !== "" && !admitsCommand(name)) {
      return "A command is up to 40 letters from a to z, digits and dashes, and begins with a letter or a digit.";
    }
    if (OWN.includes(name)) return "keeper has a command of this name itself.";
    if (Object.entries(doc.commands).some(([key, one]) => key !== change.of && one === name)) {
      return "Something else you saved has this command.";
    }
  }
  if (change.kind === "keepSearch") {
    if (change.search.name.trim() === "") return "A kept search needs a name.";
    if (JSON.stringify(change.search.question).length > QUESTION_MAX) {
      return "This search is too long to keep.";
    }
    const known = doc.searches.some(({ id }) => id === change.search.id);
    if (!known && doc.searches.length >= SEARCHES_MAX) {
      return "keeper keeps up to 64 searches. Forget one first.";
    }
  }
  return null;
}

/** The windows opened from this tab: a tab of the browser says nothing when it closes. */
const opened = new Map<string, KeeperWindowVm>();
let front = "main";

/** `journey_open_window` opened `link` (`keeper://view/journey?focus=…`) in a tab. */
export function mockWindowOpened(link: string, title: string, file: boolean): void {
  const node = new URL(link).searchParams.get("focus");
  const label = `journey-${file ? "file" : "river"}-${node}`;
  opened.set(label, { label, kind: file ? "file" : "river", title, link: node, focused: false });
  front = label;
  void emit(KEEPER_WINDOWS_CHANGED_EVENT);
}

function windows(): KeeperWindowVm[] {
  const main: KeeperWindowVm = {
    label: "main",
    kind: "main",
    title: "keeper",
    link: null,
    focused: false,
  };
  return [main, ...opened.values()].map((one) => ({ ...one, focused: one.label === front }));
}

const device = (clientId: string, name: string, over: Partial<HqDeviceVm>): HqDeviceVm => ({
  clientId,
  name,
  addedAtMs: Date.UTC(2025, 2, 3),
  thisDevice: false,
  revoked: false,
  sharing: "nothing",
  figures: null,
  ...over,
});

/**
 * Listed on the Devices stone with the two of `?hq=connected`: one that shares its figures, one that did, one whose
 * document this keeper cannot read, and one that is listed until the server's directory forgets it.
 */
export const MORE_DEVICES: readonly HqDeviceVm[] = [
  device("ana.2d3e4f5a", "keeper on desk", {
    sharing: "shares",
    figures: {
      atMs: Date.now() - 40_000,
      cpuPercent: 61.2,
      memoryUsedBytes: 21.5 * 1024 ** 3,
      memoryTotalBytes: 32 * 1024 ** 3,
      diskFreeBytes: 1.1e12,
      diskTotalBytes: 2e12,
      keeperCpuPercent: 0.4,
      keeperMemoryBytes: 690 * 1024 ** 2,
    },
  }),
  device("ana.3e4f5a6b", "keeper on studio", { sharing: "away" }),
  device("ana.4f5a6b7c", "keeper on workshop", { sharing: "shares" }),
  device("ana.1c2d3e4f", "keeper on an old laptop", { revoked: true }),
];

/** A machine that is a little busy, never the same twice. */
function facts(): DeviceFactsVm {
  const GB = 1024 ** 3;
  const wave = Math.sin(Date.now() / 20_000);
  return {
    atMs: Date.now(),
    cpuPercent: 34 + 12 * wave,
    memoryUsedBytes: Math.round((6.2 + 0.4 * wave) * GB),
    memoryTotalBytes: 16 * GB,
    diskFreeBytes: 212 * GB,
    diskTotalBytes: 512 * GB,
    keeper: [
      { name: "keeper", cpuPercent: 4 + 2 * wave, memoryBytes: Math.round(0.6 * GB) },
      { name: "keeperd", cpuPercent: 1.2, memoryBytes: Math.round(0.2 * GB) },
    ],
  };
}

/**
 * What the drives' rows name (`keeper_files::recordings`): two recordings of one drive and one of the
 * other, of which one alone is not on this device, this week's that the calendar knows among them; and
 * beside them what another program made: one that is here, and one that is not and whose time is
 * uncertain. `?recordings=unread`: the other drive cannot be read.
 */
function recordingsInDrives(): RecordingsInDriveVm[] {
  const [mine, others] = DESTINATIONS;
  const recorded = (
    { domain, drive, folder, profileId }: RecordingAudioDestinationVm,
    recordings: { name: string; title: string; here: boolean; sizeBytes: number }[],
  ): RecordingsInDriveVm => ({
    domain,
    drive,
    profileId,
    recordings: recordings.map(({ name, title, here, sizeBytes }) => ({
      folder: `${folder}/2026/${name} ${title}`,
      folderId: `recording-${title}`,
      mediaIds: [`sound-${title}`],
      sizeBytes,
      title,
      recordedAt: `${name.slice(0, 10)}T${name.slice(11, 13)}:${name.slice(13)}`,
      changedMs: null,
      here,
    })),
    total: recordings.length,
    unread: false,
  });
  /** What another program made, as its document says. */
  const heard = (
    { folder }: RecordingAudioDestinationVm,
    source: string,
    recordedAt: string,
    here: boolean,
  ): DriveRecordingVm => ({
    folder: `${folder}/2026/${recordedAt.slice(0, 10)} ${source}`,
    folderId: `heard-${source}`,
    mediaIds: [`sound-${source}`],
    sizeBytes: 37_000_000,
    title: null,
    recordedAt,
    changedMs: null,
    here,
    sessionId: `outside.${source}.${recordedAt.slice(0, 10)}`,
    durationMs: 2_327_640,
    outside: { source, device: "Omi", timeUncertain: !here, revision: 1, here },
  });
  const withHeard = (drive: RecordingsInDriveVm, one: DriveRecordingVm): RecordingsInDriveVm => ({
    ...drive,
    recordings: [...drive.recordings, one],
    total: drive.total + 1,
  });
  const review = { name: "2026-12-20 1400", title: "weekly-review", here: true };
  const talks = ({ domain }: RecordingAudioDestinationVm) =>
    TALKS[domain].map(({ title, on, time }) => ({
      name: `${talkDate(on)} ${time.slice(0, 5).replace(":", "")}`,
      title,
      here: true,
      sizeBytes: 46_000_000,
    }));
  return [
    withHeard(
      recorded(mine, [
        ...talks(mine),
        { name: "2026-12-19 1730", title: "ferry-office", here: false, sizeBytes: 29_000_000 },
      ]),
      heard(mine, "omi", "2026-12-22T14:03:07.480+02:00", true),
    ),
    new URLSearchParams(window.location.search).get("recordings") === "unread"
      ? { ...recorded(others, []), unread: true }
      : withHeard(
          recorded(others, [...talks(others), { ...review, sizeBytes: 61_000_000 }]),
          heard(others, "omi-cloud", "2026-12-21T12:30:00.000+00:00", false),
        ),
  ];
}

/**
 * What kind each of them is, by its title: the talks are conversations, the ferry's a monologue and what
 * another program heard is silent. `?kinds=none`: nobody has sorted anything.
 */
const kindOf = ({ title, outside }: DriveRecordingVm) =>
  outside ? "silence" : title === "ferry-office" ? "monologue" : "conversation";
const isSorted = () => new URLSearchParams(window.location.search).get("kinds") !== "none";
const isOf = (only: RecordingsOf, one: DriveRecordingVm) =>
  only === "spoken" ? kindOf(one) !== "silence" : kindOf(one) === only;

const named = ({ folder, sessionId }: DriveRecordingVm) => ({ folder, sessionId });

/** `recordings_in_drives` as Rust answers it, `only` those of a kind. */
function recordingsOf(only: RecordingsOf | undefined): RecordingsInDriveVm[] {
  return recordingsInDrives().map((drive) => {
    if (!isSorted()) return drive;
    if (only === undefined) return { ...drive, sorted: true };
    const recordings = drive.recordings.filter((one) => isOf(only, one));
    const leftOut = drive.recordings.filter((one) => !isOf(only, one)).map(named);
    const { total: ofAll } = drive;
    return { ...drive, recordings, total: recordings.length, sorted: true, leftOut, ofAll };
  });
}

/** `recordings_sorted`: the folders that stay, or where silence is hidden those that go. */
function sortedInto(only: RecordingsOf | null): RecordingsSortedVm {
  const stay = only !== "spoken";
  const drives = only === null || !isSorted() ? [] : recordingsInDrives();
  return {
    sorted: isSorted(),
    stay,
    drives: drives.map(({ profileId, recordings }) => ({
      profileId: profileId ?? "",
      recordings: recordings.filter((one) => only && isOf(only, one) === stay).map(named),
    })),
    unread: false,
  };
}

/** The files of the recording whose folder is `folder`; those with a title have a transcript. */
export function filesOfRecording(folder: string) {
  const one = recordingsInDrives()
    .flatMap(({ recordings }) => recordings)
    .find((row) => row.folder === folder);
  return one && recordingEntries(folder, { ...one, said: one.title !== null });
}

/** The talk of the second drive as this disk's index has it, for the search of `profileId` or of all. */
export function talkOnDisk(profileId: string | null): RecordingHitVm[] {
  const { id, recordingsRoot } = RECORDING_MOCK_PROFILES[1];
  if (profileId !== null && profileId !== id) return [];
  const { recordings } = recordingsInDrives()[1];
  return recordings.slice(0, 1).map(({ folder, title, sizeBytes }) => {
    const relativePath = folder.slice(DESTINATIONS[1].folder.length + 1);
    const absolutePath = `${recordingsRoot}/${relativePath}`;
    const startedTs = Date.parse(`${relativePath.slice(5, 15)}T10:02`);
    const durationMs = 39 * 60_000;
    return {
      sessionId: "01JREC000000000000000000TALK",
      relativePath,
      absolutePath,
      title,
      startedTs,
      endedTs: startedTs + durationMs,
      durationMs,
      totalBytes: sizeBytes,
      durability: "pushed",
      tags: [],
      playablePath: `${absolutePath}/audio-0000.m4a`,
      transcript: null,
      transcribable: true,
    };
  });
}

export function placesMockHandlers(): Record<
  string,
  (payload: Record<string, unknown>) => unknown
> {
  serveSounds();
  /** Tells this page that what is kept changed, once it listens. */
  let changed = () => {};
  let went = () => {};
  // Another tab changed it: `storage` is said in every tab but the one that wrote.
  window.addEventListener("storage", ({ key }) => {
    if (key === KEPT_KEY) changed();
    if (key === HISTORY_KEY) went();
  });
  return {
    journey_places_get: () => kept(),
    journey_places_watch: ({ channel }) => {
      changed = () => (channel as { onmessage?: (said: null) => void }).onmessage?.(null);
      return null;
    },
    journey_places_change: (payload) => {
      const change = payload.change as PlacesChange;
      const doc = kept();
      const message = refusal(change, doc);
      if (message !== null) {
        return Promise.reject({ code: "internal", message, retriable: false });
      }
      // The window's own guess of a change is Rust's rule, which is all a viewing aid needs.
      const next = applied(doc as Parameters<typeof applied>[0], change);
      localStorage.setItem(KEPT_KEY, JSON.stringify(next));
      changed();
      return next;
    },
    journey_history_get: () => history(),
    journey_history_watch: ({ channel }) => {
      went = () => (channel as { onmessage?: (said: null) => void }).onmessage?.(null);
      return null;
    },
    journey_history_change: (payload) => {
      const doc = history() as Parameters<typeof walked>[0];
      const next = walked(doc, payload.change as HistoryChange);
      next.visits = next.visits.slice(0, VISITS_MAX);
      localStorage.setItem(HISTORY_KEY, JSON.stringify(next));
      went();
      return next;
    },
    recordings_in_drives: ({ only }) => recordingsOf(only as RecordingsOf | undefined),
    recordings_sorted: ({ only }) => sortedInto((only ?? null) as RecordingsOf | null),
    // As long as Rust takes to see a processor work.
    device_facts: () => new Promise((answer) => setTimeout(() => answer(facts()), 500)),
    keeper_windows: () => windows(),
    keeper_window_show: (payload) => {
      const label = String(payload.label ?? "");
      if (!windows().some((one) => one.label === label)) return false;
      front = label;
      void emit(KEEPER_WINDOWS_CHANGED_EVENT);
      return true;
    },
  };
}
