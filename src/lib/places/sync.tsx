/**
 * Sync on the river map (epic-journey-places, E06-REQ-17): a row a drive with its one state, and
 * under it its files in two versions and the ones that were not sent, each leading to the file on
 * the map or to where it is settled. Everything else about a drive's sync is the Sync view's. It
 * stands on the drives' nodes of the module `sync`, on each with that drive's alone (graph-modules E05 S1).
 * Under the drives stands what they follow outside keeper, which `sync-connections.ts` says (D-88).
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type {
  PlaceAct,
  PlaceLink,
  PlaceRow,
  PlaceSaid,
  PlaceTie,
  PlaceVm,
} from "@/components/graph-journey/places/contract";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import { filesSyncNow } from "@/lib/ipc/client";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { syncErrorMessage } from "@/lib/stores/sync";
import { type FollowedOf, followedStore, LateConnections, readingWith, SAID_MS } from "./followed";
import { loadingPlace, SYNC_SIGN } from "./later";
import { leadTo } from "./leads";
import { type NodeAt, stonesOf } from "./module-nodes";
import { type SettingsHere, useSettingsHere } from "./module-settings";
import { publishPlace } from "./published";
import { CONFLICTS_LISTED, readSyncAgain, syncSignal, useSignal } from "./signals";
import {
  conflictLead,
  conflictsOf,
  conflictTitle,
  folderOf,
  type ListedDrive,
  listedDrives,
  refusedOf,
  STATE_LOOK,
  type SyncRead,
  stateWords,
  syncReading,
  versionsWords,
} from "./sync-state";
import { settingsIn, syncIn } from "./within";

const SYNC_VIEW = { to: "view", view: "sync" } as const;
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

function driveRow(read: SyncRead, { domain, drive, name, state }: ListedDrive): PlaceRow {
  return {
    id: `drive:${domain.domain}/${drive?.drive ?? ""}`,
    title: name,
    detail: stateWords(state),
    ...STATE_LOOK[state.kind],
    drive: { domain: domain.domain, server: read.vm?.server ?? null },
    target: leadTo(SYNC_VIEW),
  };
}

/** What stands under a drive's row: its files in two versions, then the ones that were not sent. */
function filesUnder(read: SyncRead, { domain, drive }: ListedDrive): PlaceRow[] {
  if (drive === null) return [];
  const mark = { domain: domain.domain, server: read.vm?.server ?? null };
  const conflicts = conflictsOf(domain.domain, drive);
  const refused = refusedOf(domain, drive);
  const more = (id: string, left: number, words: string): PlaceRow[] =>
    left <= 0
      ? []
      : [
          {
            id: `${id}:${domain.domain}/${drive.drive}`,
            title: `${countLabel(left, { one: "more file", many: "more files" })} ${words}`,
            tone: "warn",
            icon: "warning",
            inset: true,
            drive: mark,
            target: leadTo(SYNC_VIEW),
          },
        ];
  return [
    ...conflicts.slice(0, CONFLICTS_LISTED).map((conflict): PlaceRow => {
      const folder = folderOf(conflict.path);
      return {
        id: `conflict:${conflict.key}`,
        title: conflictTitle(conflict, read),
        detail:
          folder === "" ? versionsWords(conflict) : `${versionsWords(conflict)}, in ${folder}`,
        icon: "conflict",
        tone: "warn",
        inset: true,
        drive: mark,
        atMs: conflict.atMs,
        target: leadTo(conflictLead(conflict, read)),
      };
    }),
    ...more("conflicts", conflicts.length - CONFLICTS_LISTED, "in two versions"),
    ...refused.slice(0, CONFLICTS_LISTED).map(
      ({ id, name, sentence }): PlaceRow => ({
        id,
        title: name,
        detail: sentence,
        icon: "warning",
        tone: "warn",
        inset: true,
        drive: mark,
        target: leadTo(SYNC_VIEW),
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

/** Where it stands, and its settings, where it has them. */
interface SyncStands {
  at?: readonly NodeAt[];
  settings?: SettingsHere | null;
  /** The drives it is said of; `null` of all of them. */
  of?: readonly string[] | null;
  /** What the drives follow outside keeper; `null` while its code is not here. */
  followed?: FollowedOf | null;
}

/** `null` where this device keeps no drive in step with a server; until that is known it says that it is loading. */
export function syncVm(
  read: SyncRead,
  runs: readonly SyncRun[],
  run: (domains: Domains) => ReturnType<PlaceAct["run"]>,
  { at = [], settings = null, of = null, followed = null }: SyncStands = {},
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
  const conflicts = onTheMap(read, drives);
  const follows = followed?.(of) ?? null;
  return {
    ...SYNC_SIGN,
    folders: stonesOf(at, []),
    reading: readingWith(syncReading(read), follows),
    face: settings?.face ?? {
      lead: failed ?? vm?.serverSentence ?? null,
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
        ...drives.flatMap((one) => [driveRow(read, one), ...filesUnder(read, one)]),
        ...(follows?.rows ?? []),
      ],
      empty: failed === null ? "No drive is on this device." : "What was not read is not listed.",
      links: [
        ...conflicts.slice(0, CONFLICTS_ON_THE_BANK).map(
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
      ],
      note: [now.said, follows?.note].filter(Boolean).join(" ") || null,
    },
    ties: conflicts.map(({ link }): PlaceTie => ({ link, verb: "Two versions" })),
    within(domains): PlaceSaid | null {
      const vm = syncVm(syncIn(read, domains), runs, run, {
        at,
        settings,
        of: domains,
        followed,
      });
      return vm && { reading: vm.reading, face: settingsIn(vm.face, domains) };
    },
  };
}

const NOWHERE: readonly NodeAt[] = [];

export function SyncPlace({ at = NOWHERE }: Partial<Pick<NodeSlotProps, "at">>) {
  const read = useSignal(syncSignal);
  const hidden = useHiddenViews().includes("sync");
  const settings = useSettingsHere("sync");
  const followed = useStore(followedStore, ({ of }) => of);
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
    return syncVm(read, runs, run, { at, settings, followed });
  }, [read, runs, hidden, at, settings, followed]);
  useEffect(() => publishPlace("sync", vm), [vm]);
  useEffect(() => () => publishPlace("sync", null), []);
  return hidden ? null : <LateConnections />;
}
