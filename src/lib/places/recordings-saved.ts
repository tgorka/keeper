/**
 * What was recorded, for the Recordings place (`recordings.tsx`): the index of the recordings on this
 * device's disk, and what the drives' rows name, which may have none of its files here (graph-modules
 * E03 S2). A chunk of its own, which comes once the map has drawn.
 *
 * Rust reads both; here they are only put together. A recording both know is one, matched by its drive
 * and its folder in it: the index says its title, its length and what plays, the rows whether its files
 * are here. The calendar's word for which meeting each is of comes after them, and holds up nothing
 * (D-69).
 */
import { logFailure } from "@/lib/failure";
import { spelled } from "@/lib/folder-spelling";
import {
  listenRecordingRemoved,
  listenRecordingsReconciled,
  type RecordingProfileVm,
  type RecordingsInDriveVm,
  recordingDestinationProfiles,
  recordingsInDrives,
  recordingsReconcileNow,
  recordingsSorted,
  searchRecordings,
} from "@/lib/ipc/client";
import type { DriveRecordingVm } from "@/lib/ipc/gen/DriveRecordingVm";
import type { RecordingFoldersVm } from "@/lib/ipc/gen/RecordingFoldersVm";
import type { RecordingsOf } from "@/lib/ipc/gen/RecordingsOf";
import { onTied, type RecordingOf, readMeetings, tieTo, untie } from "@/lib/meetings";
import { foldersOf } from "@/lib/recording-kinds";
import { AGAIN_MS } from "./drive-folders";
import { driveName } from "./drive-name";
import type { RecordingsState, SavedRecording, SavedRecordings } from "./recordings";
import { type MeetingGo, meetingRows } from "./recordings-meetings";

/** The newest recordings the stone lists, of all drives together. */
export const ROWS_READ = 50;
/** How old the list may be while somebody looks: what other devices record says nothing here. */
export const LIST_STANDS_MS = 60_000;
/** The index hears of a finished recording a moment after it is saved: asked again after these. */
const INDEX_WAITS_MS = [1_000, 3_000, 10_000];

/** What the index holds: its newest, all there are, and how many of each drive. */
export interface Indexed {
  rows: readonly SavedRecording[];
  total: number;
  inDrive: ReadonlyMap<string, number>;
  /** Each drive's newest indexed page, by profile id, so an older drive is not doubted when another fills the top page. */
  byDrive?: ReadonlyMap<string, readonly SavedRecording[]>;
}

const EVERY = {
  query: "",
  tags: [],
  participant: null,
  startTs: null,
  endTs: null,
  durability: null,
  profileId: null,
  limit: ROWS_READ,
};

/**
 * The index's newest and which drive each is in: it answers that a drive at a time. `folders` narrows what is
 * listed: of hundreds that are silent it would answer nothing else. How many there are is said of all.
 */
export async function readIndex(
  profiles: readonly RecordingProfileVm[],
  folders?: RecordingFoldersVm,
): Promise<Indexed> {
  const search = async (profileId: string | null) => {
    if (folders === undefined) return await searchRecordings({ ...EVERY, profileId });
    const [{ rows }, { total }] = await Promise.all([
      searchRecordings({ ...EVERY, profileId, folders }),
      searchRecordings({ ...EVERY, profileId, limit: 1 }),
    ]);
    return { rows, total };
  };
  const { rows, total } = await search(null);
  const keptIn = new Map<string, string>();
  const inDrive = new Map<string, number>();
  const byDrive = new Map<string, SavedRecording[]>();
  if (total > 0) {
    await Promise.all(
      profiles.map(async ({ id }) => {
        try {
          const found = await search(id);
          inDrive.set(id, found.total);
          byDrive.set(
            id,
            found.rows.map((hit) => ({ ...hit, profileId: id })),
          );
          for (const { sessionId } of found.rows) keptIn.set(sessionId, id);
        } catch (raw) {
          // Its recordings are matched by where they lie alone.
          logFailure("places.recordings.drive")(raw);
        }
      }),
    );
  }
  return {
    rows: rows.map((hit) => ({ ...hit, profileId: keptIn.get(hit.sessionId) ?? null })),
    total,
    inDrive,
    byDrive,
  };
}

/**
 * The moment a folder's name says, on this device's clock: the name says no zone. What another program's
 * document says has one, and is the moment itself.
 */
function recordedMs({ recordedAt }: DriveRecordingVm): number | null {
  const ms = recordedAt === null ? Number.NaN : Date.parse(recordedAt);
  return Number.isNaN(ms) ? null : ms;
}

/** Where the drive has it, which opens it by its entry. */
const placeOf = ({ drive }: RecordingsInDriveVm, { folder, mediaIds }: DriveRecordingVm) =>
  drive === null ? undefined : { drive, folder, media: mediaIds };

/** What stands in the list for a recording that only its drive's rows know. */
const ofRows = (at: RecordingsInDriveVm, row: DriveRecordingVm): SavedRecording => ({
  // By its folder, though its document may say an id: another drive may hold the same recording.
  sessionId: `${at.domain}/${row.folderId}`,
  relativePath: row.folder,
  absolutePath: "",
  title: row.title,
  startedTs: recordedMs(row),
  endedTs: null,
  durationMs: row.durationMs ?? null,
  totalBytes: row.sizeBytes,
  durability: "",
  tags: [],
  playablePath: null,
  transcript: null,
  transcribable: false,
  profileId: at.profileId,
  domain: at.domain,
  elsewhere: !row.here,
  entry: row.folderId,
  inDrive: placeOf(at, row),
  outside: row.outside,
});

const missing = (names: readonly string[]) =>
  `The recordings of ${names.join(" and ")} could not be read, so some may be missing here.`;

/** The drives that could not be read, by name; of a domain that did not open its name is all there is. */
function unreadSaid(drives: readonly RecordingsInDriveVm[]): string | undefined {
  const here = drives.flatMap(({ domain, drive }) => (drive === null ? [] : [{ domain, drive }]));
  const names = drives
    .filter(({ unread }) => unread)
    .map(({ domain, drive }) => (drive === null ? domain : driveName({ domain, drive }, here)));
  return names.length === 0 ? undefined : missing(names);
}

/**
 * The index and the drives' rows as one list, newest first, and how many there are in all. `drives` is
 * `null` where none answered: what is on this disk is listed all the same.
 *
 * `doubtful` are the recordings of a drive that was read which only one side has though both should: not
 * sent yet, or the index is behind, since a folder renamed, removed or fetched there moves it only later.
 *
 * `only` is the kind `drives` were asked for, and the drives alone know kinds. What only the index has is of
 * none, so it stands in the list of what is not silent and in no other.
 */
export function joined(
  index: Indexed,
  drives: readonly RecordingsInDriveVm[] | null,
  profiles: readonly RecordingProfileVm[],
  only?: RecordingsOf,
): { saved: SavedRecordings; doubtful: string[] } {
  const kindless = only === undefined || only === "spoken";
  if (drives === null) {
    // Nobody says of what kind any is: none is of one, and none is silent.
    const { rows, total } = kindless ? index : { rows: [], total: 0 };
    const all = only === undefined ? {} : { all: index.total };
    return { saved: { rows, total, ...all, unread: missing(["your drives"]) }, doubtful: [] };
  }
  const doubtful: string[] = [];
  const list: { hit: SavedRecording; ms: number }[] = [];
  const add = (hit: SavedRecording, ms: number | null) =>
    list.push({ hit, ms: ms ?? Number.NEGATIVE_INFINITY });
  /** How many there are of every kind; and of those asked for, in the drives read so far. */
  let { total } = index;
  let shown = 0;
  /** How many of the index's lie in those drives. */
  let compared = 0;
  const taken = new Set<string>();

  for (const at of drives) {
    if (at.profileId === null) continue;
    const profile = profiles.find(({ id }) => id === at.profileId);
    const root = profile?.subfolder ?? "";
    const known = new Map<string, SavedRecording>();
    const ofDrive =
      index.byDrive?.get(at.profileId) ??
      index.rows.filter((hit) => hit.profileId === at.profileId);
    let oldestIndexed = Number.POSITIVE_INFINITY;
    for (const hit of ofDrive) {
      known.set(spelled(`${root}/${hit.relativePath}`), hit);
      oldestIndexed = Math.min(oldestIndexed, hit.startedTs ?? Number.NEGATIVE_INFINITY);
    }
    const indexCut =
      ofDrive.length > 0 && (index.inDrive.get(at.profileId) ?? ofDrive.length) > ofDrive.length;
    // Of two folders with one recording from elsewhere each side may have taken another: its id says it.
    const same = (id: string | undefined) =>
      id === undefined ? undefined : [...known].find(([, hit]) => hit.sessionId === id);
    // Which drive a recording is in may not be known: then where it lies on this disk says it.
    const lies = (folder: string) =>
      index.rows.find(
        (hit) =>
          hit.profileId === null &&
          !taken.has(hit.sessionId) &&
          (profile === undefined || hit.absolutePath.startsWith(`${profile.recordingsRoot}/`)) &&
          `/${spelled(hit.absolutePath)}`.endsWith(`/${folder}`),
      );
    // Of another kind than was asked for, as this drive says.
    let left = 0;
    for (const { folder, sessionId } of at.leftOut ?? []) {
      const [key, hit] = same(sessionId) ?? [
        spelled(folder),
        known.get(spelled(folder)) ?? lies(spelled(folder)),
      ];
      if (hit === undefined) continue;
      taken.add(hit.sessionId);
      known.delete(key);
      left += 1;
    }
    let found = 0;
    let oldest = Number.POSITIVE_INFINITY;
    for (const row of at.recordings) {
      const [folder, hit] = same(row.sessionId) ?? [
        spelled(row.folder),
        known.get(spelled(row.folder)) ?? lies(spelled(row.folder)),
      ];
      const ms = recordedMs(row) ?? row.changedMs;
      oldest = Math.min(oldest, ms ?? Number.NEGATIVE_INFINITY);
      if (hit === undefined) {
        add(ofRows(at, row), ms);
        // Folder names carry minute precision while `startedTs` has seconds; treat equal-minute
        // boundary rows on a truncated index page as beyond the page rather than doubtful.
        const beyondIndexPage =
          indexCut && ms !== null && Math.floor(ms / 60_000) <= Math.floor(oldestIndexed / 60_000);
        // Of one from elsewhere its document is enough for the index, and that is on this device.
        if ((row.here || row.outside) && !beyondIndexPage) {
          doubtful.push(`${at.profileId}/${folder}`);
        }
      } else {
        const { domain, profileId } = at;
        const named = spelled(row.folder);
        // Of two folders the index took its own, and what plays is in that one.
        const here = folder === named || !hit.outside ? row.here : hit.outside.here;
        // The calendar goes by the drive's rows: the folder that counts there is what is tied.
        const entry = row.folderId;
        const inDrive = placeOf(at, row);
        add({ ...hit, domain, profileId, elsewhere: !here, entry, inDrive }, hit.startedTs ?? ms);
        taken.add(hit.sessionId);
        found += 1;
        known.delete(folder);
        // Written anew by its source, under another name now, or its sound came since: the index has
        // not read the folder again.
        const revision = row.outside?.revision;
        const doubt = `${at.profileId}/${named}`;
        if (revision !== undefined && revision !== hit.outside?.revision) {
          doubtful.push(`${doubt}@${revision}`);
        } else if (folder !== named) doubtful.push(doubt);
        else if (row.here && hit.outside?.here === false) doubtful.push(`${doubt} came`);
      }
    }
    // What is left is on this disk alone, not sent yet; or, of more than a page, older than the page.
    const cut = at.recordings.length < at.total;
    let unsent = 0;
    let nowhere = 0;
    for (const [folder, hit] of known) {
      // Its document is here and its audio is in no folder of the drive: that is no recording.
      if (hit.outside?.here === false && !cut && !at.unread) {
        nowhere += 1;
        taken.add(hit.sessionId);
        continue;
      }
      if (!cut || (hit.startedTs ?? Number.NEGATIVE_INFINITY) > oldest) {
        unsent += 1;
        if (!at.unread) doubtful.push(`${at.profileId}/${folder}`);
      }
      if (kindless) add({ ...hit, domain: at.domain }, hit.startedTs);
      taken.add(hit.sessionId);
    }
    const inIndex = index.inDrive.get(at.profileId) ?? found + nowhere + left;
    // The index lists a page: it may hold more of the drive than was compared here.
    total += Math.max((at.ofAll ?? at.total) + unsent, inIndex - nowhere) - inIndex;
    // The index may have more of a drive that is behind or was not read.
    const more = Math.max(unsent, inIndex - nowhere - (at.ofAll ?? at.total));
    shown += at.total + (kindless ? more : 0);
    compared += inIndex;
  }
  for (const hit of kindless ? index.rows : [])
    if (!taken.has(hit.sessionId)) add(hit, hit.startedTs);
  // What is in no drive that was read is of no kind.
  if (kindless) shown += Math.max(0, index.total - compared);

  list.sort((a, b) => (a.ms === b.ms ? 0 : b.ms - a.ms));
  const least = Math.min(list.length, ROWS_READ);
  return {
    saved: {
      rows: list.slice(0, ROWS_READ).map(({ hit }) => hit),
      total: Math.max(only === undefined ? total : shown, least),
      ...(only === undefined
        ? {}
        : {
            all: Math.max(total, least),
            leftOut: drives.flatMap(({ domain, leftOut = [] }) =>
              leftOut.map(({ folder }) => ({ domain, folder })),
            ),
          }),
      unread: unreadSaid(drives),
      sorted: drives.some(({ sorted }) => sorted === true),
    },
    // The whole list doubts; a part of it lacks things for another reason.
    doubtful: only === undefined ? doubtful : [],
  };
}

type Say<K extends "profiles" | "saved"> = (
  next: (now: RecordingsState[K]) => RecordingsState[K],
) => unknown;

/** What was asked about already, for as long as this window lives: the index is brought up once for each. */
const asked = new Set<string>();

/** Has the index read the folders again where it may be behind; it says so when it has. */
function bringUp(doubtful: readonly string[]): void {
  const unasked = doubtful.filter((one) => !asked.has(one));
  if (unasked.length === 0) return;
  for (const one of unasked) asked.add(one);
  recordingsReconcileNow().catch(logFailure("places.recordings.reconcile"));
}

/** How long the meetings of the same recordings stand: their calendars are read again that often. */
export const MEETINGS_STAND_MS = 5 * 60_000;

const meetingKey = (domain: string, entry: string) => `${domain}/${entry}`;

/** `saved`, each recording with what `meetings` say of it under it. */
export function withMeetings(
  saved: SavedRecordings,
  meetings: ReadonlyMap<string, RecordingOf>,
  go: MeetingGo,
): SavedRecordings {
  if (meetings.size === 0) return saved;
  const rows = saved.rows.map((hit) => {
    const { domain, entry } = hit;
    if (domain === undefined || entry === undefined) return hit;
    const of = meetings.get(meetingKey(domain, entry));
    return of === undefined ? hit : { ...hit, under: meetingRows(of, go) };
  });
  return { ...saved, rows };
}

export interface Following {
  /** Whether somebody can see the list now: only then it is kept fresh. */
  look(seen: boolean): void;
  /** Lists only those of a kind from here on, or all of them again: asked for at once. */
  only(kind: RecordingsOf | undefined): void;
  /** The folder of a session that has ended and is not listed yet, or `null`: it is asked for soon. */
  expect(folder: string | null): void;
  stop(): void;
}

/**
 * Says what was recorded, now and whenever it is another, until it is stopped: at once when keeper says
 * that the index moved, else as long as somebody looks, and sooner where something could not be read.
 */
export function followSaved(sayProfiles: Say<"profiles">, saySaved: Say<"saved">): Following {
  let live = true;
  /** `null` until it was said once: the first word is no coming back. */
  let seen: boolean | null = null;
  let expected: string | null = null;
  /** Reads since `expected` was asked for. */
  let waits = 0;
  /** Reads in a row that something was missing from. */
  let tries = 0;
  let readAtMs: number | null = null;
  /** What the index said last, and the drives that keep recordings then: it says itself when it moved. */
  let held: {
    index: Indexed;
    profiles: readonly RecordingProfileVm[];
    /** What the drives called silent when the index was asked for the others; `null` where all were asked for. */
    silent: string | null;
  } | null = null;
  let kind: RecordingsOf | undefined;
  let turn = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** The list as it was read, and what the calendars say of it. */
  let listed: SavedRecordings | null = null;
  let meetings: ReadonlyMap<string, RecordingOf> = new Map();
  let askedMeetings = { of: "", atMs: Number.NEGATIVE_INFINITY };

  const say = () => {
    if (!live || listed === null) return;
    const saved = withMeetings(listed, meetings, go);
    // The same list is the same value: nothing is said again for it.
    saySaved((now) => (JSON.stringify(now) === JSON.stringify(saved) ? now : saved));
  };
  const readAgain = async (only?: ReadonlySet<string>) => {
    try {
      const said = await readMeetings(only);
      // What was read of a drive that gives no answer now is still what is known of it.
      const answered = new Set(said.map(({ at }) => at.domain));
      const others = [...meetings].filter(([, { at }]) => !answered.has(at.domain));
      const read = said.flatMap(({ at, recordings }) =>
        recordings.map((of) => [meetingKey(at.domain, of.entry), of] as const),
      );
      meetings = new Map([...others, ...read]);
      say();
    } catch (raw) {
      logFailure("places.recordings.meetings")(raw);
    }
  };
  let asking = Promise.resolve();
  /**
   * Ask the calendars of `only` these drives, or of all, whose meetings the recordings are: one after
   * another, so that what was read last is what was asked last.
   */
  const askMeetings = (only?: ReadonlySet<string>) => {
    asking = asking.then(() => (live ? readAgain(only) : undefined));
    return asking;
  };
  const go: MeetingGo = {
    tie: async ({ at, entry }, { at: event }) =>
      event == null ? null : tieTo(at, event, { entry }),
    untie: ({ at }, edge) => untie(at, edge),
  };

  const next = () => {
    clearTimeout(timer);
    if (!live || readAtMs === null) return;
    if (expected !== null && waits < INDEX_WAITS_MS.length) {
      timer = setTimeout(() => {
        waits += 1;
        void anew();
      }, INDEX_WAITS_MS[waits]);
    } else if (seen) {
      const stands = tries === 0 ? LIST_STANDS_MS : AGAIN_MS[Math.min(tries, AGAIN_MS.length) - 1];
      timer = setTimeout(again, Math.max(0, readAtMs + stands - Date.now()));
    }
  };
  /** The drives that keep recordings; `null` when they could not be read. */
  const readProfiles = async (current: () => boolean) => {
    try {
      const profiles = await recordingDestinationProfiles();
      if (current()) sayProfiles(() => profiles);
      return profiles;
    } catch (raw) {
      logFailure("places.recordings.profiles")(raw);
      // Without any, which drive a session goes into is not known.
      if (current()) sayProfiles((now) => now ?? "failed");
      return null;
    }
  };
  /** The folders of the silent ones; nothing where no drive says, and the rows leave out what they know. */
  const readSilent = async (profiles: readonly RecordingProfileVm[]) => {
    try {
      return foldersOf(await recordingsSorted("spoken"), profiles);
    } catch (raw) {
      logFailure("places.recordings.silent")(raw);
      return undefined;
    }
  };
  const readHeld = async (current: () => boolean, isSpoken: boolean) => {
    const kept = held;
    const profiles = kept?.profiles ?? (await readProfiles(current));
    const silent = isSpoken ? await readSilent(profiles ?? []) : undefined;
    const said = isSpoken ? JSON.stringify(silent ?? "unread") : null;
    // What is silent changes without a word from the index, and so does which of its newest are listed.
    if (kept !== null && kept.silent === said) return kept;
    const read = {
      index: await readIndex(profiles ?? [], silent),
      profiles: profiles ?? [],
      silent: said,
    };
    if (current() && profiles !== null) held = read;
    return read;
  };
  const again = async () => {
    clearTimeout(timer);
    turn += 1;
    const mine = turn;
    // What an earlier read brings is out of date.
    const current = () => live && mine === turn;
    const only = kind;
    let whole = false;
    try {
      const [{ index, profiles }, drives] = await Promise.all([
        readHeld(current, only === "spoken"),
        recordingsInDrives(only).catch((raw: unknown) => {
          logFailure("places.recordings.drives")(raw);
          return null;
        }),
      ]);
      if (!current()) return;
      const { saved, doubtful } = joined(index, drives, profiles, only);
      listed = { ...saved, indexed: index.total, ...(only === undefined ? {} : { only }) };
      say();
      // A recording that is new here is asked about at once, the others now and then.
      const of = saved.rows.map(({ entry }) => entry ?? "").join();
      const due = Date.now() - askedMeetings.atMs >= MEETINGS_STAND_MS;
      const some = saved.rows.some(({ entry }) => entry !== undefined);
      if (some && (of !== askedMeetings.of || due)) {
        askedMeetings = { of, atMs: Date.now() };
        void askMeetings();
      }
      whole = held !== null && saved.unread === undefined;
      if (whole) bringUp(doubtful);
    } catch (raw) {
      logFailure("places.recordings.saved")(raw);
      if (!current()) return;
      // What was read before is still what is there.
      saySaved((now) => now ?? "failed");
    }
    tries = whole ? 0 : tries + 1;
    readAtMs = Date.now();
    next();
  };
  /** The index may have moved: it is read again too. */
  const anew = () => {
    held = null;
    return again();
  };

  // Tied or taken away here or on the calendar's stone, or by time.
  const stops: (() => void)[] = [onTied((domain) => askMeetings(new Set([domain])))];
  for (const listening of [listenRecordingsReconciled(anew), listenRecordingRemoved(anew)]) {
    listening.then((stop) => {
      if (live) stops.push(stop);
      else stop();
    }, logFailure("places.recordings.listen"));
  }
  void again();

  return {
    look(now) {
      const came = now && seen === false;
      seen = now;
      // What could not be read may be there by now.
      if (came && tries > 0) void again();
      else next();
    },
    only(next) {
      if (next === kind) return;
      kind = next;
      void again();
    },
    expect(folder) {
      if (folder === expected) return;
      expected = folder;
      waits = 0;
      next();
    },
    stop() {
      live = false;
      clearTimeout(timer);
      for (const stop of stops) stop();
    },
  };
}
