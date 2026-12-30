/**
 * Sync on the river map (epic-journey-places, E06-REQ-17): a row a drive with its one state, and
 * under it its files in two versions, each with its versions together (`two-versions.ts`), and the ones
 * that were not sent. A version opens over the stone; everything else opens its drive on this stone, with
 * all that the Sync view says of it (`sync-stone-body.tsx`, which comes with the press). It stands on
 * the drives' nodes of the module `sync`, on each with that drive's alone (graph-modules E05 S1).
 * Under the drives stands what they follow outside keeper, which `sync-connections.ts` says (D-88).
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceFace,
  PlaceLink,
  PlaceReturn,
  PlaceRow,
  PlaceSaid,
  PlaceTie,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { SyncShown } from "@/components/sync/drives-sync-panel";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import { filesRemoveDeletedHere, filesSyncNow } from "@/lib/ipc/client";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { syncErrorMessage } from "@/lib/stores/sync";
import { type Drill, drillOf, useDrill } from "./drill";
import {
  type FollowedOf,
  followedStore,
  LateConnections,
  readingWith,
  SAID_MS,
  type VersionsOf,
} from "./followed";
import { loadingPlace, SYNC_SIGN } from "./later";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import { publishPlace } from "./published";
import { openOnRiver } from "./requested-place";
import { CONFLICTS_LISTED, readSyncAgain, syncSignal, useSignal } from "./signals";
import {
  conflictsOf,
  conflictTitle,
  deletedStillHereLabel,
  deletedStillHereOf,
  driveFolderKey,
  type ListedDrive,
  listedDrives,
  REMOVE_DELETED_HERE_LABEL,
  refusedOf,
  STATE_LOOK,
  type SyncRead,
  stateWords,
  syncReading,
} from "./sync-state";
import { settingsIn, syncIn } from "./within";

/** A drive open on the stone, and what of it the person pressed. */
export interface SyncAt extends SyncShown {
  domain: string;
}

export const syncDrill = drillOf<SyncAt>(SYNC_SIGN.id);

export const loadSyncStoneBody = () =>
  import("@/components/sync/sync-stone-body").then((module) => module.SyncStoneBody);

type Opens = Pick<Drill<SyncAt>, "open" | "back" | "leave">;

/** So many files in two versions stand on the stone, each with its versions; the rest is in the drive's account. */
export const CONFLICTS_SHOWN = 3;
/** The right bank holds about four stones: some files in two versions, and the notices. */
const CONFLICTS_ON_THE_BANK = 3;

/** One press of *Sync now*: the domains it is about, and what it did, for long enough to read ({@link SAID_MS}). */
export interface SyncRun {
  of: readonly string[];
  /** `null` while it runs. */
  said: string | null;
  running: boolean;
}

/**
 * What the runs come to on the stone of `domains`, or on the one of all: a run of others is not told there,
 * and what one did for some others too is not either, since it counts them together.
 */
function runsIn(runs: readonly SyncRun[], domains: readonly string[] | null) {
  const its = (one: string) => domains === null || domains.includes(one);
  const said = runs.filter(({ of }) => of.every(its)).flatMap((run) => run.said ?? []);
  return {
    running: runs.some(({ running, of }) => running && of.some(its)),
    said: said.join(" ") || null,
  };
}

type Domains = readonly { domain: string }[];

const WAITING_FILES = { one: "waiting file", many: "waiting files" };
const FILES = { one: "file", many: "files" };

/** Ask every domain to sync now; `said` is what they did, `refused` what they would not. */
export async function syncNow(
  domains: Domains,
): Promise<{ said: string | null; refused: string | null }> {
  const done = await Promise.allSettled(domains.map(({ domain }) => filesSyncNow(domain)));
  const refused: string[] = [];
  let sent = 0;
  let waiting = 0;
  done.forEach((one, at) => {
    const { domain: name } = domains[at];
    if (one.status === "rejected") {
      logFailure("places.syncNow")(one.reason);
      refused.push(`${name}: ${syncErrorMessage(one.reason, "Sync now did not run.")}`);
      return;
    }
    sent += one.value.sent;
    waiting += one.value.waiting;
    if (one.value.refused > 0) {
      refused.push(`${name}: the server refused ${countLabel(one.value.refused, FILES)}.`);
    }
  });
  const parts = [
    sent > 0 ? `Sent ${countLabel(sent, WAITING_FILES)}.` : null,
    waiting > 0
      ? `${countLabel(waiting, FILES)} still ${waiting === 1 ? "waits" : "wait"} for the network.`
      : null,
  ].filter((part) => part !== null);
  if (parts.length === 0 && refused.length === 0) parts.push("Nothing was waiting to be sent.");
  return { said: parts.join(" ") || null, refused: refused.join(" ") || null };
}

/** What a press on row `id` does: the drive opens on the stone, at `file` where it is of one. */
const opensDrive = (
  go: Opens,
  id: string,
  { domain, drive }: ListedDrive,
  file: SyncShown["file"] = null,
  conflicts = false,
  onFolder = false,
): Pick<PlaceRow, "id" | "opens" | "target"> => {
  const open = () =>
    go.open({ domain: domain.domain, drive: drive?.drive ?? null, file, conflicts }, id);
  return {
    id,
    opens: true,
    target: onFolder
      ? { to: "place", id: SYNC_SIGN.id, own: true, first: open }
      : { to: "elsewhere", run: open },
  };
};

function driveRow(read: SyncRead, one: ListedDrive, go: Opens, onFolder = false): PlaceRow {
  const { domain, drive, name, state } = one;
  return {
    ...opensDrive(go, `drive:${domain.domain}/${drive?.drive ?? ""}`, one, null, false, onFolder),
    title: name,
    detail: stateWords(state),
    ...STATE_LOOK[state.kind],
    drive: { domain: domain.domain, server: read.vm?.server ?? null },
  };
}

/** What stands under a drive's row: its files in two versions, then the ones that were not sent. */
function filesUnder(
  read: SyncRead,
  one: ListedDrive,
  go: Opens,
  versions: VersionsOf | null,
  onFolder = false,
): PlaceRow[] {
  const { domain, drive } = one;
  if (drive === null) return [];
  const mark = { domain: domain.domain, server: read.vm?.server ?? null };
  const conflicts = conflictsOf(domain.domain, drive).length;
  const refused = refusedOf(domain, drive);
  const more = (id: string, left: number, words: string): PlaceRow[] =>
    left <= 0
      ? []
      : [
          {
            ...opensDrive(
              go,
              `${id}:${domain.domain}/${drive.drive}`,
              one,
              null,
              id === "conflicts",
              onFolder,
            ),
            title: `${countLabel(left, { one: "more file", many: "more files" })} ${words}`,
            tone: "warn",
            icon: "warning",
            inset: true,
            drive: mark,
          },
        ];
  return [
    ...(versions?.rows(read, one, CONFLICTS_SHOWN) ?? []),
    // They stand in the account of the drive, all of them.
    ...more("conflicts", versions === null ? 0 : conflicts - CONFLICTS_SHOWN, "in two versions"),
    ...refused.slice(0, CONFLICTS_LISTED).map(
      ({ id, name, sentence, at }): PlaceRow => ({
        ...opensDrive(go, id, one, at, false, onFolder),
        title: name,
        detail: sentence,
        icon: "warning",
        tone: "warn",
        inset: true,
        drive: mark,
      }),
    ),
    ...more("refused", refused.length - CONFLICTS_LISTED, "not sent"),
  ];
}

/** The files in two versions that stand on the map, once each. */
function onTheMap(read: SyncRead, drives: readonly ListedDrive[]) {
  const links = new Map<string, { title: string; domain: string }>();
  for (const { domain, drive } of drives) {
    for (const conflict of drive === null ? [] : conflictsOf(domain.domain, drive)) {
      const link = read.originals[conflict.key]?.link;
      if (link != null) {
        links.set(link, { title: conflictTitle(conflict, read), domain: domain.domain });
      }
    }
  }
  return [...links].map(([link, at]) => ({ link, ...at }));
}

export const REMOVE_DELETED_HERE_FAILED = "Could not remove this file here.";

async function removeDeletedHere(
  domain: string,
  drive: string,
  path: string,
): Promise<string | null> {
  try {
    await filesRemoveDeletedHere(domain, drive, path);
    await readSyncAgain();
    return null;
  } catch (raw: unknown) {
    logFailure("places.removeDeletedHere")(raw);
    return syncErrorMessage(raw, REMOVE_DELETED_HERE_FAILED);
  }
}

/** Ties placed on each drive's folder node when files deleted elsewhere remain on disk. */
function deletedTies(
  read: SyncRead,
  drives: readonly ListedDrive[],
  removeDeleted: (domain: string, drive: string, path: string) => Promise<string | null>,
  go: Opens,
): PlaceTie[] {
  const out: PlaceTie[] = [];
  for (const { domain, drive } of drives) {
    if (drive === null) continue;
    const items = deletedStillHereOf(domain.domain, drive);
    if (items.length === 0) continue;
    const link = read.driveFolders[driveFolderKey(domain.domain, drive.drive)];
    if (link === undefined) continue;
    const first = items[0];
    out.push({
      link,
      verb: "Deleted elsewhere",
      says: deletedStillHereLabel(items.length),
      run: () => {
        go.open(
          {
            domain: domain.domain,
            drive: drive.drive,
            file: { drive: drive.drive, path: first.path },
            conflicts: false,
          },
          `sync:deleted:${domain.domain}:${drive.drive}`,
        );
        openOnRiver(SYNC_SIGN.id, { own: true });
      },
      items: items.map((item) => ({
        id: `${item.domain}:${item.drive}:${item.escaped ?? item.path}`,
        title: item.escaped ?? item.path,
        detail: item.sentence,
        actLabel: REMOVE_DELETED_HERE_LABEL,
        run: () => removeDeleted(item.domain, item.drive, item.path),
      })),
    });
  }
  return out;
}

const isAt = ({ domain, drive }: ListedDrive, at: SyncAt): boolean =>
  domain.domain === at.domain && (drive?.drive ?? null) === at.drive;

/** Where it stands, and its settings, where it has them. */
interface SyncStands {
  at?: readonly NodeAt[];
  settings?: SettingsHere | null;
  /** The drives it is said of; `null` of all of them. */
  of?: readonly string[] | null;
  /** What the drives follow outside keeper; `null` while its code is not here. */
  followed?: FollowedOf | null;
  /** The versions of a file that has two; `null` while that code is not here either. */
  versions?: VersionsOf | null;
  refused?: PlaceFace["refused"];
  /** The drive open on it, and where its list goes on after that. */
  open?: SyncAt | null;
  returnTo?: PlaceReturn | null;
  go?: Opens;
  /** Explicit override removing one `openUnknown` deleted file on disk. */
  removeDeleted?: (domain: string, drive: string, path: string) => Promise<string | null>;
}

/** `null` where this device keeps no drive in step with a server; until that is known it says that it is loading. */
export function syncVm(
  read: SyncRead,
  runs: readonly SyncRun[],
  run: (domains: Domains) => ReturnType<PlaceAct["run"]>,
  {
    at = [],
    settings = null,
    of = null,
    followed = null,
    versions = null,
    refused,
    open = null,
    returnTo = null,
    go = syncDrill,
    removeDeleted = removeDeletedHere,
  }: SyncStands = {},
): PlaceVm | null {
  const { vm, failed } = read;
  if (vm === null && failed === null) {
    return { ...loadingPlace(SYNC_SIGN), folders: stonesOf(at, []) };
  }
  if (vm?.domains.length === 0) return null;
  const drives = listedDrives(read);
  const now = runsIn(runs, of);
  const able = (vm?.domains ?? [])
    .filter(({ error, link }) => error === null && link !== "stopped")
    .map(({ domain }) => ({ domain }));
  const off = able.length === 0 ? "No drive can be synced now." : null;
  const opened = open === null ? undefined : drives.find((one) => isAt(one, open));
  const conflicts = onTheMap(read, drives);
  const follows = followed?.(of) ?? null;
  const links: PlaceLink[] = [
    ...(opened === undefined ? conflicts : onTheMap(read, [opened]))
      .slice(0, CONFLICTS_ON_THE_BANK)
      .map(
        ({ link, title, domain }): PlaceLink => ({
          id: link,
          verb: "Two versions",
          title,
          icon: "file",
          drive: { domain, server: vm?.server ?? null },
          target: { to: "node", link },
        }),
      ),
    {
      id: "notifications",
      verb: "Raises",
      title: "Notifications",
      icon: "bell",
      target: { to: "place", id: "notifications" },
    },
  ];
  const list: PlaceFace = {
    // What two versions are, and what to do with them, stands over the rows that have them.
    lead: failed ?? versions?.lead(read, drives) ?? vm?.serverSentence ?? null,
    acts: [
      {
        id: "now",
        label: "Sync now",
        icon: "sync",
        main: true,
        off: now.running ? "Syncing now." : off,
        run: () => run(able),
      },
      ...(settings === null ? [] : [settings.act]),
    ],
    rows: [
      ...drives.flatMap((one) => [
        driveRow(read, one, go, of !== null),
        ...filesUnder(read, one, go, versions, of !== null),
      ]),
      ...(follows?.rows ?? []),
    ],
    empty: failed === null ? "No drive is on this device." : "What was not read is not listed.",
    links,
    note: [now.said, follows?.note].filter(Boolean).join(" ") || null,
    returnTo,
    onLeave: go.leave,
  };
  const face: PlaceFace =
    opened === undefined
      ? (settings?.face ?? list)
      : {
          crumb: opened.name,
          acts: [],
          cancel: go.back,
          cancelLabel: "All drives",
          body: loadSyncStoneBody,
          bodyKey: opened.domain.domain,
          rows: [],
          empty: "",
          links,
          onLeave: go.leave,
        };
  return {
    ...SYNC_SIGN,
    folders: stonesOf(at, []),
    reading: readingWith(syncReading(read), follows),
    face: { ...face, refused },
    ties: [
      ...conflicts.map(({ link }): PlaceTie => ({ link, verb: "Two versions" })),
      ...deletedTies(read, drives, removeDeleted, go),
    ],
    within(domains): PlaceSaid | null {
      const sub = syncIn(read, domains);
      const vm = syncVm(sub, runs, run, {
        at,
        settings,
        of: domains,
        followed,
        versions,
        refused,
        go,
        removeDeleted,
      });
      if (vm === null) return null;
      const subDrives = listedDrives(sub);
      const subFollows = followed?.(domains)?.rows.length ?? 0;
      return {
        reading: vm.reading,
        face: settingsIn(vm.face, domains),
        more: drives.length > subDrives.length || (follows?.rows.length ?? 0) > subFollows,
      };
    },
  };
}

const NOWHERE: readonly NodeAt[] = [];

export function SyncPlace({ at = NOWHERE }: Partial<Pick<NodeSlotProps, "at">>) {
  const read = useSignal(syncSignal);
  const hidden = useHiddenViews().includes("sync");
  const settings = useSettingsHere("sync");
  const { of: followed, versions, refused } = useStore(followedStore);
  const { at: open, returnTo } = useDrill(syncDrill);
  // Its drive is not among them any more: the list stands again.
  const gone =
    open !== null && read.vm !== null && !listedDrives(read).some((one) => isAt(one, open));
  useEffect(() => {
    if (gone) syncDrill.leave();
  }, [gone]);
  const [runs, setRuns] = useState<readonly SyncRun[]>([]);
  const timers = useRef(new Set<ReturnType<typeof setTimeout>>());
  useEffect(() => {
    const set = timers.current;
    return () => {
      for (const timer of set) clearTimeout(timer);
      set.clear();
    };
  }, []);
  const vm = useMemo(() => {
    if (hidden) return null;
    const run = async (domains: Domains) => {
      const of = domains.map(({ domain }) => domain);
      const mine: SyncRun = { of, said: null, running: true };
      // What an earlier one did for any of them is over.
      setRuns((all) => [
        ...all.filter((one) => one.running || !one.of.some((domain) => of.includes(domain))),
        mine,
      ]);
      const { said, refused } = await syncNow(domains);
      await readSyncAgain();
      const done: SyncRun = { of, said, running: false };
      setRuns((all) => all.map((one) => (one === mine ? done : one)));
      const timer = setTimeout(() => {
        timers.current.delete(timer);
        setRuns((all) => all.filter((one) => one !== done));
      }, SAID_MS);
      timers.current.add(timer);
      return refused;
    };
    return syncVm(read, runs, run, { at, settings, followed, versions, refused, open, returnTo });
  }, [read, runs, hidden, at, settings, followed, versions, refused, open, returnTo]);
  useEffect(() => publishPlace("sync", vm), [vm]);
  useEffect(() => () => publishPlace("sync", null), []);
  return hidden ? null : <LateConnections />;
}
