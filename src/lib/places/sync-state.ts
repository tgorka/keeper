/**
 * What the drives' sync says on the map, derived (epic-journey-places, E06-REQ-17): the state of a
 * drive, its files in two versions and the ones that were not sent, and the one reading of them all.
 * Pure: Rust decides every fact (`keeper_files::sync_view`), this orders and words them. The Sync
 * place and the notices read the same functions, so they never disagree.
 */
import type {
  PlaceIcon,
  PlaceReading,
  PlaceTone,
} from "@/components/graph-journey/places/contract";
import { countLabel } from "@/lib/count-label";
import type { DomainSyncVm } from "@/lib/ipc/gen/DomainSyncVm";
import type { DriveSyncVm } from "@/lib/ipc/gen/DriveSyncVm";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import type { WriteBackProblem } from "@/lib/ipc/gen/WriteBackProblem";
import { type DriveHere, driveName } from "./drive-name";
import type { Lead } from "./leads";

/** A version of a file as its folder listed it: the one that kept its name, or a conflict copy. */
export interface VersionThere {
  entry: ReadOnlyEntryVm;
  /** Its node's link; `null` while it has none. */
  link: string | null;
}

/** Where the original of a conflict is, once it was looked up. */
export interface Original {
  /** Its title on the map, or its file's name. */
  title: string;
  /** Its node's link; `null` while it has none. */
  link: string | null;
  /** Its folder's node's link, where the file has none. */
  folderLink: string | null;
  /** What Files can show of it: the original, or its copy where the original is gone. */
  entry: { folder: string; entryId: string } | null;
  /** The versions that are there, the one that kept its name first. */
  there?: readonly VersionThere[];
}

/** The overview as the feeds share it (`signals.ts`). */
export interface SyncRead {
  /** The last answer, `null` until there is one. It stands while a later read fails. */
  vm: DrivesSyncVm | null;
  /** Why the last read brought nothing. */
  failed: string | null;
  /** The domains offline long enough to say so, each with since when. */
  offline: Readonly<Record<string, number>>;
  /** By {@link Conflict.key}; one not looked up yet is absent. */
  originals: Readonly<Record<string, Original>>;
  /** By {@link driveFolderKey}; each drive's root folder node link when needed on the map. */
  driveFolders: Readonly<Record<string, string>>;
}

export const NOT_READ: SyncRead = {
  vm: null,
  failed: null,
  offline: {},
  originals: {},
  driveFolders: {},
};

const FILES = { one: "file", many: "files" };
const CHANGES = { one: "change", many: "changes" };
const DRIVES = { one: "drive", many: "drives" };
const CONFLICTS = { one: "conflict", many: "conflicts" };

export const fileName = (path: string): string => path.slice(path.lastIndexOf("/") + 1);
export const folderOf = (path: string): string => path.slice(0, Math.max(path.lastIndexOf("/"), 0));

// ── Files in two versions ────────────────────────────────────────────────────────────────────

const COPY_MARK = ".sync-conflict-";

/**
 * Whether `rest`, a copy's name from its stamp on, ends with the id of a device: `ana.1a2b3c4d`, with `-2` for a second copy, and cut
 * where the whole is longer than 32.
 */
function endsWithId(rest: string): boolean {
  const [, id, second = ""] = /\.([\da-f]+)(-\d+)?$/.exec(rest) ?? [];
  return id !== undefined && (id.length === 8 || rest.length - second.length === 48);
}

/**
 * The path the conflict copy at `path` was copied from: its name without the mark (`keeper_paths::conflict`), or `null` where it is no
 * copy. What stands behind its last dot is the file's ending, unless the id of the device ends there: then the file has none. One id
 * stands in a name, so what follows it is an ending, whatever it looks like. It is only looked for in a listing, never used to reach a
 * file.
 */
export function originalOf(path: string): string | null {
  const at = path.indexOf(COPY_MARK, path.lastIndexOf("/") + 1);
  if (at <= path.lastIndexOf("/") + 1) return null;
  const rest = path.slice(at + COPY_MARK.length);
  const [ending = ""] = /\.[^.]+$/.exec(rest) ?? [];
  const isId = endsWithId(rest) && !endsWithId(rest.slice(0, rest.length - ending.length));
  return path.slice(0, at) + (isId ? "" : ending);
}

/** When a conflict copy was made: the UTC stamp in its name. */
export function copiedAtMs(path: string): number | null {
  const stamp = /\.sync-conflict-(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})/.exec(fileName(path));
  if (stamp === null) return null;
  const [year, month, day, hour, minute, second] = stamp.slice(1).map(Number);
  return Date.UTC(year, month - 1, day, hour, minute, second);
}

/** One file that has more than one version in a drive. */
export interface Conflict {
  key: string;
  domain: string;
  drive: string;
  /** Where the one that kept its name lies, if it is there. */
  path: string;
  /** Its conflict copies. */
  copies: string[];
  /** When the newest copy was made. */
  atMs: number | null;
}

/** The files of `drive` in two versions, the newest first; two copies of one file are one. */
export function conflictsOf(domain: string, drive: DriveSyncVm): Conflict[] {
  const byPath = new Map<string, Conflict>();
  for (const copy of drive.card.writeBack?.conflicts ?? []) {
    const path = originalOf(copy) ?? copy;
    const atMs = copiedAtMs(copy);
    const known = byPath.get(path);
    if (known === undefined) {
      const key = `${domain}/${drive.drive}/${path}`;
      byPath.set(path, { key, domain, drive: drive.drive, path, copies: [copy], atMs });
    } else {
      known.copies.push(copy);
      known.atMs = Math.max(known.atMs ?? 0, atMs ?? 0) || null;
    }
  }
  return [...byPath.values()].sort((a, b) => (b.atMs ?? 0) - (a.atMs ?? 0));
}

export const conflictTitle = (conflict: Conflict, read: SyncRead): string =>
  read.originals[conflict.key]?.title ?? fileName(conflict.path);

/** `Two versions`, or how many there are. */
export const versionsWords = (conflict: Conflict): string =>
  conflict.copies.length === 1 ? "Two versions" : `${conflict.copies.length + 1} versions`;

/** The file, else its folder on the map, else what Files has of it. */
export function conflictLead(conflict: Conflict, read: SyncRead): Lead {
  const original = read.originals[conflict.key];
  if (original?.link != null) return { to: "file", link: original.link };
  if (original?.folderLink != null) return { to: "node", link: original.folderLink };
  if (original?.entry != null) {
    return { to: "files", domain: conflict.domain, drive: conflict.drive, ...original.entry };
  }
  return { to: "view", view: "files" };
}

// ── Files that were not sent ─────────────────────────────────────────────────────────────────

/** What keeps one file here until the person, or the next try, does something about it. */
const NOT_SENT: readonly WriteBackProblem[] = [
  "unspellable",
  "caseCollision",
  "nameRefused",
  "failed",
  "openUnknown",
];

/** Action label shared by the folder node strip, Sync panel, and Drive card. */
export const REMOVE_DELETED_HERE_LABEL = "Remove it here";

/** Key into {@link SyncRead.driveFolders} for one drive's folder node link. */
export const driveFolderKey = (domain: string, drive: string): string => `${domain}/${drive}`;

/** A file deleted elsewhere that stayed on this disk because keeper could not tell if it was open. */
export interface DeletedStillHere {
  domain: string;
  drive: string;
  path: string;
  escaped: string | null;
  sentence: string;
}

/** The files of `drive` deleted elsewhere that are still on this computer (`openUnknown`). */
export function deletedStillHereOf(domain: string, drive: DriveSyncVm): DeletedStillHere[] {
  return (drive.card.writeBack?.problems ?? [])
    .filter(({ problem }) => problem === "openUnknown")
    .map(({ path, escaped, sentence }) => ({
      domain,
      drive: drive.drive,
      path,
      escaped,
      sentence,
    }));
}

/** Strip wording on a drive's folder node when files deleted elsewhere remain on disk. */
export function deletedStillHereLabel(count: number): string {
  return count === 1
    ? "1 file deleted elsewhere is still on this computer"
    : `${count} files deleted elsewhere are still on this computer`;
}

/** Where `DomainSync` lists a file that was not sent: in the domain's queue, or among a drive's own. */
export type NotSentAt = { requestId: string } | { drive: string; path: string };

export interface Refused {
  id: string;
  name: string;
  /** Rust's reason. */
  sentence: string;
  at: NotSentAt;
}

/** The files of `drive` the server refused, or its folder here could not send. */
export function refusedOf(domain: DomainSyncVm, drive: DriveSyncVm): Refused[] {
  const queued = domain.queue.items
    .filter((put) => put.drive === drive.drive && put.refused)
    .map(({ requestId, name, sentence }) => ({
      id: `sync:refused:${requestId}`,
      name,
      sentence,
      at: { requestId },
    }));
  // A refused put is named by its folder's card too: once is enough.
  const known = new Set(queued.map(({ name }) => name));
  const kept = (drive.card.writeBack?.problems ?? [])
    .filter(({ problem, path }) => NOT_SENT.includes(problem) && !known.has(fileName(path)))
    .map(({ path, escaped, sentence }) => ({
      id: `sync:refused:${domain.domain}:${drive.drive}:${escaped ?? path}`,
      name: fileName(escaped ?? path),
      sentence,
      at: { drive: drive.drive, path },
    }));
  return [...queued, ...kept];
}

// ── The state of a drive ─────────────────────────────────────────────────────────────────────

export type DriveState =
  | { kind: "unread"; sentence: string }
  | { kind: "offline"; waiting: number }
  | { kind: "conflicts"; count: number }
  | { kind: "refused"; count: number }
  | { kind: "connecting"; waiting: number }
  | { kind: "sending"; files: number; changes: number; now: string | null }
  | { kind: "receiving" }
  | { kind: "current" };

const UNREADABLE_WORDS_SENTENCE = "keeper holds words it cannot read.";

/**
 * A drive's one state, what matters most first (story 7): could not read, offline, conflicts,
 * refused, sending or receiving, up to date. A drive that does not sync at all (no server, not open
 * to this device) and a folder keeper cannot look into were not checked: neither is up to date.
 */
export function driveState(domain: DomainSyncVm, drive: DriveSyncVm): DriveState {
  const { card, upload } = drive;
  const { writeBack } = card;
  const unread =
    domain.error ??
    (domain.link === "stopped" ? domain.linkSentence : null) ??
    card.error ??
    writeBack?.error ??
    card.warning ??
    writeBack?.warning ??
    writeBack?.problems.find(({ problem }) => problem === "unlistable")?.sentence ??
    ((card.unreadableDrafts?.length ?? 0) > 0 || (domain.unreadableDrafts?.length ?? 0) > 0
      ? UNREADABLE_WORDS_SENTENCE
      : null);
  if (unread !== null) return { kind: "unread", sentence: unread };

  const puts = domain.queue.items.filter((put) => put.drive === drive.drive && !put.refused);
  // The outbox is the domain's: it is told of a drive only where it is the domain's one drive.
  const changes = domain.drives.length === 1 ? domain.outbox : 0;
  const waiting = changes + puts.length;
  if (domain.link === "offline") return { kind: "offline", waiting };

  const conflicts = conflictsOf(domain.domain, drive).length;
  if (conflicts > 0) return { kind: "conflicts", count: conflicts };
  const refused = refusedOf(domain, drive).length;
  if (refused > 0) return { kind: "refused", count: refused };
  if (domain.link === "connecting") return { kind: "connecting", waiting };

  // What its folder is still handing over, and the puts that are not among it.
  const paths = new Set([
    ...(writeBack?.settling ?? []),
    ...(writeBack?.problems ?? [])
      .filter(
        ({ problem }) => problem === "waitingForNetwork" || problem === "changedWhileUploading",
      )
      .map(({ path }) => path),
    ...(upload === null ? [] : [upload.path]),
  ]);
  const named = new Set([...paths].map(fileName));
  const files = paths.size + puts.filter(({ name }) => !named.has(name)).length;
  if (files > 0 || domain.outbox > 0) {
    const now = upload === null ? null : `${fileName(upload.path)}, ${upload.percent}%`;
    return { kind: "sending", files, changes, now };
  }
  return drive.arriving === null ? { kind: "current" } : { kind: "receiving" };
}

const waitWords = (waiting: number): string =>
  waiting === 0 ? "" : `, ${countLabel(waiting, CHANGES)} ${waiting === 1 ? "waits" : "wait"}`;

function sendingWords(files: number, changes: number): string {
  if (files > 0) return `Sending ${countLabel(files, FILES)}`;
  return changes > 0 ? `Sending ${countLabel(changes, CHANGES)}` : "Sending";
}

const notSentWords = (count: number): string => `${countLabel(count, FILES)} not sent`;

/** The state as a drive's row says it. */
export function stateWords(state: DriveState): string {
  switch (state.kind) {
    case "unread":
      return `Not checked. ${state.sentence}`;
    case "offline":
      return `Offline${waitWords(state.waiting)}`;
    case "conflicts":
      return countLabel(state.count, CONFLICTS);
    case "refused":
      return notSentWords(state.count);
    case "connecting":
      return `Connecting${waitWords(state.waiting)}`;
    case "sending": {
      const words = sendingWords(state.files, state.changes);
      return state.now === null ? words : `${words}: ${state.now}`;
    }
    case "receiving":
      return "Receiving";
    case "current":
      return "Up to date";
  }
}

export const STATE_LOOK: Record<DriveState["kind"], { icon: PlaceIcon; tone: PlaceTone }> = {
  unread: { icon: "warning", tone: "warn" },
  offline: { icon: "warning", tone: "warn" },
  conflicts: { icon: "conflict", tone: "warn" },
  refused: { icon: "warning", tone: "warn" },
  connecting: { icon: "sync", tone: "live" },
  sending: { icon: "upload", tone: "live" },
  receiving: { icon: "download", tone: "live" },
  current: { icon: "check", tone: "quiet" },
};

/** A drive as the places list it; a domain that could not be opened stands for its drives. */
export interface ListedDrive {
  domain: DomainSyncVm;
  drive: DriveSyncVm | null;
  /** What a person knows it by (`drive-name.ts`). */
  name: string;
  state: DriveState;
}

/** The drives of the last answer, by domain and name. */
export const drivesHere = (vm: DrivesSyncVm | null): DriveHere[] =>
  (vm?.domains ?? []).flatMap(({ domain, drives }) =>
    drives.map(({ drive }) => ({ domain, drive })),
  );

/** Every drive of the last answer. After a read that failed, none of them was checked. */
export function listedDrives({ vm, failed }: SyncRead): ListedDrive[] {
  const here = drivesHere(vm);
  return (vm?.domains ?? []).flatMap((domain): ListedDrive[] => {
    const why = failed ?? domain.error;
    const unread: DriveState | null = why === null ? null : { kind: "unread", sentence: why };
    if (domain.error !== null && domain.drives.length === 0 && unread !== null) {
      return [{ domain, drive: null, name: domain.domain, state: unread }];
    }
    if (domain.drives.length === 0 && (domain.unreadableDrafts?.length ?? 0) > 0) {
      return [
        {
          domain,
          drive: null,
          name: domain.domain,
          state: unread ?? {
            kind: "unread",
            sentence: domain.left === true ? domain.linkSentence : UNREADABLE_WORDS_SENTENCE,
          },
        },
      ];
    }
    return domain.drives.map((drive) => {
      const name = driveName({ domain: domain.domain, drive: drive.drive }, here);
      return { domain, drive, name, state: unread ?? driveState(domain, drive) };
    });
  });
}

/** `Offline` for all of them, else which one, or how many. */
function whichWords(some: readonly ListedDrive[], all: number, word: string): string {
  if (some.length === all) return word;
  const lower = word.toLowerCase();
  return some.length === 1
    ? `${some[0].name} ${lower}`
    : `${countLabel(some.length, DRIVES)} ${lower}`;
}

/** The flag's one line over every drive, in the order a drive's own state is told. */
export function syncReading(read: SyncRead): PlaceReading {
  const drives = listedDrives(read);
  const say = (kind: DriveState["kind"], text: string): PlaceReading => {
    const { tone, icon } = STATE_LOOK[kind];
    return { tone, text, icon: tone === "warn" ? "warning" : icon };
  };
  if (read.failed !== null) return say("unread", "Not checked");
  const of = <K extends DriveState["kind"]>(kind: K) =>
    drives.filter((one): one is ListedDrive & { state: Extract<DriveState, { kind: K }> } => {
      return one.state.kind === kind;
    });
  const sum = (counts: readonly number[]) => counts.reduce((total, one) => total + one, 0);

  const unread = of("unread");
  if (unread.length > 0) return say("unread", whichWords(unread, drives.length, "Not checked"));
  const offline = of("offline");
  if (offline.length > 0) return say("offline", whichWords(offline, drives.length, "Offline"));
  const conflicts = of("conflicts");
  if (conflicts.length > 0) {
    return say("conflicts", countLabel(sum(conflicts.map(({ state }) => state.count)), CONFLICTS));
  }
  const refused = of("refused");
  if (refused.length > 0) {
    return say("refused", notSentWords(sum(refused.map(({ state }) => state.count))));
  }
  const sending = of("sending");
  if (sending.length > 0) {
    const files = sum(sending.map(({ state }) => state.files));
    return say("sending", sendingWords(files, sum(sending.map(({ state }) => state.changes))));
  }
  if (of("receiving").length > 0) return say("receiving", "Receiving");
  if (of("connecting").length > 0) return say("connecting", "Connecting");
  return drives.length === 0
    ? { tone: "quiet", icon: "drive", text: "No drive here" }
    : say("current", "Up to date");
}

// ── Offline for long enough ──────────────────────────────────────────────────────────────────

/** A drive is said to be offline after this long: a link that drops for a moment is not news. */
export const OFFLINE_AFTER_MS = 5 * 60_000;
/** Reads further apart than this were a pause: the window was hidden, or the computer slept. */
const PAUSE_MS = 60_000;
/** After a pause the link gets this long to come back before it is said to be gone. */
const SETTLE_MS = 30_000;

export interface OfflineRun {
  sinceMs: number;
  /** When it was watched again after the last pause. */
  againMs: number;
  seenMs: number;
}

/** Follow which domains are offline from read to read. Trying to connect does not end a run. */
export function offlineRuns(
  before: Readonly<Record<string, OfflineRun>>,
  vm: DrivesSyncVm,
  nowMs: number,
): Record<string, OfflineRun> {
  const runs: Record<string, OfflineRun> = {};
  for (const { domain, link } of vm.domains) {
    const was = before[domain];
    if (link !== "offline" && !(link === "connecting" && was !== undefined)) continue;
    runs[domain] = {
      sinceMs: was?.sinceMs ?? nowMs,
      againMs: was === undefined || nowMs - was.seenMs > PAUSE_MS ? nowMs : was.againMs,
      seenMs: nowMs,
    };
  }
  return runs;
}

/**
 * The domains offline long enough to say, with since when. Once every one that syncs is offline the
 * cause is their server's, and the first of them speaks for all: they are said together.
 */
export function longOffline(
  runs: Readonly<Record<string, OfflineRun>>,
  vm: DrivesSyncVm,
  nowMs: number,
): Record<string, number> {
  const long = ({ sinceMs, againMs }: OfflineRun) =>
    nowMs - sinceMs >= OFFLINE_AFTER_MS && (againMs === sinceMs || nowMs - againMs >= SETTLE_MS);
  const all = Object.entries(runs);
  const said = serverOffline(vm, runs) && all.some(([, run]) => long(run));
  return Object.fromEntries(
    all.filter(([, run]) => said || long(run)).map(([domain, { sinceMs }]) => [domain, sinceMs]),
  );
}

/** Whether every domain that syncs is among `offline`: it is their server that is out of reach. */
export function serverOffline(vm: DrivesSyncVm, offline: Readonly<Record<string, unknown>>) {
  const syncing = vm.domains.filter(({ link }) => link !== "stopped");
  return syncing.length > 0 && syncing.every(({ domain }) => offline[domain] !== undefined);
}
