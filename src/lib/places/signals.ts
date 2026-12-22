/**
 * What keeper's places read, once for all of them (epic-journey-places, story 7). Two feeds that need
 * the same answer hear one signal: the first to listen starts the read, the last to leave ends it,
 * and a feed is told only when what was read changed. Polls ask no faster than the panes of keeper
 * do, one question at a time, and never while the window is hidden.
 */
import { useMemo, useSyncExternalStore } from "react";
import type { Live } from "@/components/graph-journey/places/contract";
import { isLiveRecording } from "@/hooks/use-recording-session";
import { logFailure } from "@/lib/failure";
import {
  type AgentApprovalVm,
  type AgentSessionRowVm,
  agentApprovalsSubscribe,
  agentApprovalsUnsubscribe,
  deviceFacts,
  filesReadonlyList,
  filesReadonlyRoots,
  filesSyncOverview,
  graphNodeOfEntry,
  type JobsVm,
  jobsSubscribe,
  jobsUnsubscribe,
  keeperWindows,
  listenKeeperWindowsChanged,
  recordingSessionSummary,
  recordingStatus,
  type WireProposalsVm,
  wireProposalsSubscribe,
  wireProposalsUnsubscribe,
} from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import type { KeeperWindowVm } from "@/lib/ipc/gen/KeeperWindowVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { nodeLink } from "@/lib/links/keeper-link";
import { isIpcError } from "@/lib/panel-kinds";
import { useAgentSessionsStore, useAgentSessionsSubscription } from "@/lib/stores/agent-sessions";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { syncErrorMessage } from "@/lib/stores/sync";
import {
  type Conflict,
  conflictsOf,
  fileName,
  folderOf,
  longOffline,
  NOT_READ,
  type OfflineRun,
  type Original,
  offlineRuns,
  originalsOf,
  type SyncRead,
} from "./sync-state";

// ── One read, many listeners ─────────────────────────────────────────────────────────────────

/** Started by the first listener, ended by the last; its value is then `first` again. */
function shared<T>(first: T, start: (say: (next: T) => void) => () => void): Live<T> {
  const heard = new Set<{ changed(): void }>();
  let value = first;
  let stop: (() => void) | null = null;
  return {
    get: () => value,
    subscribe(changed) {
      const one = { changed };
      heard.add(one);
      if (stop === null) {
        let on = true;
        const end = start((next) => {
          if (!on || JSON.stringify(next) === JSON.stringify(value)) return;
          value = next;
          for (const each of [...heard]) each.changed();
        });
        stop = () => {
          on = false;
          end();
          value = first;
        };
      }
      return () => {
        if (!heard.delete(one) || heard.size > 0) return;
        stop?.();
        stop = null;
      };
    },
  };
}

export function useSignal<T>(signal: Live<T>): T {
  return useSyncExternalStore(signal.subscribe, signal.get);
}

/** An answer: neither until it came, `failed` when it could not be had. */
export interface Heard<T> {
  value: T | null;
  failed: string | null;
}

/** A stream that did not open is asked for again after this long. */
const REOPEN_MS = 30_000;

/** One of the shell's subscriptions. A build without the feature has `none` of it. */
function streamed<T>(
  source: string,
  none: T,
  fallback: string,
  open: (hear: (value: T) => void) => Promise<string>,
  close: (id: string) => Promise<void>,
): Live<Heard<T>> {
  return shared<Heard<T>>({ value: null, failed: null }, (say) => {
    let on = true;
    let id: string | null = null;
    let again: ReturnType<typeof setTimeout> | undefined;
    const ended = logFailure(`${source}.close`);
    const listen = () => {
      open((value) => say({ value, failed: null })).then(
        (opened) => {
          if (on) id = opened;
          else close(opened).catch(ended);
        },
        (raw: unknown) => {
          if (!on) return;
          if (isIpcError(raw) && raw.code === "unsupported") {
            say({ value: none, failed: null });
            return;
          }
          logFailure(source)(raw);
          say({ value: null, failed: syncErrorMessage(raw, fallback) });
          again = setTimeout(listen, REOPEN_MS);
        },
      );
    };
    listen();
    return () => {
      on = false;
      clearTimeout(again);
      if (id !== null) close(id).catch(ended);
    };
  });
}

/**
 * Ask now, every `everyMs` and as soon as the window is shown again. A question still open when its
 * turn comes is not asked twice: `late` hears of it instead. `ask` handles its own failure.
 */
function polled(everyMs: number, ask: () => Promise<void>, late: () => void): () => void {
  let asking = false;
  const tick = () => {
    if (document.visibilityState === "hidden") return;
    if (asking) {
      late();
      return;
    }
    asking = true;
    void ask().finally(() => {
      asking = false;
    });
  };
  const timer = setInterval(tick, everyMs);
  document.addEventListener("visibilitychange", tick);
  tick();
  return () => {
    clearInterval(timer);
    document.removeEventListener("visibilitychange", tick);
  };
}

// ── The drives' sync ─────────────────────────────────────────────────────────────────────────

/** The Sync pane asks every 2 s while it is on screen; a flag is content with less. */
export const SYNC_EVERY_MS = 5_000;
/** An answer that is this late is one keeper could not give. */
const SYNC_LATE_MS = 30_000;
export const SYNC_NOT_READ = "The drives on this device could not be read.";

/** How many files in two versions a drive's row lists, and so how many are looked up. */
export const CONFLICTS_LISTED = 20;
/** A file that had no node is looked for again after this long: one may have been made. */
const LOOK_AGAIN_MS = 60_000;

// Kept past the signal: how long a drive has been offline and where a file is do not start over
// because the person left the map for a moment.
let runs: Record<string, OfflineRun> = {};
const found = new Map<string, { atMs: number; original: Original | null }>();

let readSync: (() => Promise<void>) | null = null;

/** Read the overview again now: what *Sync now* did is on the flag at once. */
export async function readSyncAgain(): Promise<void> {
  await readSync?.();
}

export const syncSignal: Live<SyncRead> = shared<SyncRead>(NOT_READ, (say) => {
  let vm: DrivesSyncVm | null = null;
  let failed: string | null = null;
  let heardMs = Date.now();
  let asked = 0;
  let answered = 0;
  let looking = false;
  const tell = () => {
    const originals: Record<string, Original> = {};
    for (const [key, { original }] of found) if (original !== null) originals[key] = original;
    say({ vm, failed, offline: longOffline(runs, Date.now()), originals });
  };
  const look = async (next: DrivesSyncVm) => {
    if (looking) return;
    looking = true;
    if (await findOriginals(next)) tell();
    looking = false;
  };
  const ask = async () => {
    asked += 1;
    const turn = asked;
    try {
      const next = await filesSyncOverview();
      if (turn < answered) return;
      answered = turn;
      heardMs = Date.now();
      [vm, failed] = [next, null];
      runs = offlineRuns(runs, next, heardMs);
      tell();
      void look(next);
    } catch (raw: unknown) {
      logFailure("places.sync")(raw);
      if (turn < answered) return;
      answered = turn;
      heardMs = Date.now();
      // What was read before stands; the place says that it was not checked.
      failed = syncErrorMessage(raw, SYNC_NOT_READ);
      tell();
    }
  };
  readSync = ask;
  const stop = polled(SYNC_EVERY_MS, ask, () => {
    if (Date.now() - heardMs < SYNC_LATE_MS) return;
    failed = SYNC_NOT_READ;
    tell();
  });
  return () => {
    stop();
    readSync = null;
  };
});

/** The conflicts of `vm` that were not looked up yet, or had no node a while ago. */
function toLookUp(vm: DrivesSyncVm): Conflict[] {
  const listed = vm.domains.flatMap(({ domain, drives }) =>
    drives.flatMap((drive) => conflictsOf(domain, drive).slice(0, CONFLICTS_LISTED)),
  );
  // What was settled is forgotten.
  const keys = new Set(listed.map(({ key }) => key));
  for (const key of found.keys()) if (!keys.has(key)) found.delete(key);
  const before = Date.now() - LOOK_AGAIN_MS;
  return listed.filter(({ key }) => {
    const known = found.get(key);
    return known === undefined || (known.original?.link == null && known.atMs < before);
  });
}

/** Look up where the originals are, a folder at a time. Whether anything was looked up. */
async function findOriginals(vm: DrivesSyncVm): Promise<boolean> {
  const folders = new Map<string, Conflict[]>();
  for (const conflict of toLookUp(vm)) {
    const at = JSON.stringify([conflict.domain, conflict.drive, folderOf(conflict.path)]);
    folders.set(at, [...(folders.get(at) ?? []), conflict]);
  }
  for (const [at, conflicts] of folders) {
    const [domain, drive, folder] = JSON.parse(at) as [string, string, string];
    try {
      await findInFolder(domain, drive, folder, conflicts);
    } catch (raw: unknown) {
      logFailure("places.conflicts")(raw);
      for (const { key } of conflicts) found.set(key, { atMs: Date.now(), original: null });
    }
  }
  return folders.size > 0;
}

async function findInFolder(
  domain: string,
  drive: string,
  folder: string,
  conflicts: readonly Conflict[],
): Promise<void> {
  const { entries } = await filesReadonlyList(domain, drive, folder);
  const at = (path: string) => entries.find((entry) => entry.path === path);
  // Asked for once, and only when a file has no node of its own.
  let folderNode: Promise<{ link: string } | null> | undefined;
  for (const conflict of conflicts) {
    const file = originalsOf(conflict.copies[0])
      .map(at)
      .find((entry) => entry !== undefined);
    const shown = file ?? at(conflict.copies[0]);
    const node = file === undefined ? null : await nodeOf(domain, file);
    if (node === null) folderNode ??= nodeOfFolder(domain, drive, folder).catch(noAnswer);
    found.set(conflict.key, {
      atMs: Date.now(),
      original: {
        title: node?.title ?? file?.name ?? fileName(conflict.path),
        link: node?.link ?? null,
        folderLink: node === null ? ((await folderNode)?.link ?? null) : null,
        entry: shown === undefined ? null : { folder, entryId: shown.id },
      },
    });
  }
}

/** The file is still shown in its folder, or in Files. */
const noAnswer = (raw: unknown): null => {
  logFailure("places.nodeOfEntry")(raw);
  return null;
};

/** The node an entry has on the map: the listing's mark, else the graph's answer. */
async function nodeOf(
  domain: string,
  entry: Pick<ReadOnlyEntryVm, "id" | "node">,
): Promise<{ link: string; title: string } | null> {
  const node =
    entry.node ?? (await graphNodeOfEntry(domain, entry.id).catch(noAnswer))?.node ?? null;
  // An archived node is not on the map.
  if (node === null || node.lifecycle !== "active") return null;
  return { link: nodeLink(domain, node.id), title: node.title };
}

async function nodeOfFolder(domain: string, drive: string, folder: string) {
  if (folder === "") {
    const root = (await filesReadonlyRoots()).find(
      (one) => one.domain === domain && one.drive === drive,
    );
    return root === undefined ? null : await nodeOf(domain, { id: root.rootId, node: null });
  }
  const { entries } = await filesReadonlyList(domain, drive, folderOf(folder));
  const entry = entries.find(({ path }) => path === folder);
  return entry === undefined ? null : await nodeOf(domain, entry);
}

// ── The agents' conversations ──────────────────────────────────────────────────────────────────

const NO_ROWS: readonly AgentSessionRowVm[] = [];

/**
 * The agents' sessions, over the one subscription their store holds: `null` until they were read,
 * empty where this device hides Agents.
 */
export function useAgentsRead(): Heard<readonly AgentSessionRowVm[]> {
  useAgentSessionsSubscription();
  const rows = useAgentSessionsStore((state) => state.rows);
  const loaded = useAgentSessionsStore((state) => state.loaded);
  const failed = useAgentSessionsStore((state) => state.error);
  const hidden = useHiddenViews().includes("agents");
  return useMemo(
    () => (hidden ? { value: NO_ROWS, failed: null } : { value: loaded ? rows : null, failed }),
    [rows, loaded, failed, hidden],
  );
}

// ── Jobs, approvals, proposals ───────────────────────────────────────────────────────────────

export const jobsSignal = streamed<JobsVm>(
  "places.jobs",
  { domains: [] },
  "Your jobs could not be read.",
  jobsSubscribe,
  jobsUnsubscribe,
);

export const approvalsSignal = streamed<AgentApprovalVm[]>(
  "places.approvals",
  [],
  "What the agents ask could not be read.",
  agentApprovalsSubscribe,
  agentApprovalsUnsubscribe,
);

export const proposalsSignal = streamed<WireProposalsVm>(
  "places.proposals",
  { entries: [] },
  "The changes that wait for you could not be read.",
  wireProposalsSubscribe,
  wireProposalsUnsubscribe,
);

// ── This device ──────────────────────────────────────────────────────────────────────────────

export const DEVICE_EVERY_MS = 5_000;

export interface DeviceRead {
  /** The last figures, however old: `atMs` says. */
  facts: DeviceFactsVm | null;
  /** Whether the last question brought none. */
  failed: boolean;
  /** When this was said, so a figure's age is told without a clock of its own. */
  nowMs: number;
}

export const deviceSignal = shared<DeviceRead>({ facts: null, failed: false, nowMs: 0 }, (say) => {
  let facts: DeviceFactsVm | null = null;
  const none = () => say({ facts, failed: true, nowMs: Date.now() });
  const ask = async () => {
    try {
      facts = await deviceFacts();
      say({ facts, failed: false, nowMs: Date.now() });
    } catch (raw: unknown) {
      logFailure("places.device")(raw);
      none();
    }
  };
  return polled(DEVICE_EVERY_MS, ask, none);
});

// ── keeper's windows ─────────────────────────────────────────────────────────────────────────

let readWindows: (() => Promise<void>) | null = null;

/** Read the windows again: one that was asked for is gone. */
export async function readWindowsAgain(): Promise<void> {
  await readWindows?.();
}

export const windowsSignal = shared<Heard<KeeperWindowVm[]>>(
  { value: null, failed: null },
  (say) => {
    let on = true;
    let unlisten: (() => void) | null = null;
    let asked = 0;
    const ask = async () => {
      asked += 1;
      const turn = asked;
      try {
        const value = await keeperWindows();
        if (turn === asked) say({ value, failed: null });
      } catch (raw: unknown) {
        if (turn !== asked) return;
        // A build without windows of its own (a phone) has none to list.
        if (isIpcError(raw) && raw.code === "unsupported") {
          say({ value: [], failed: null });
          return;
        }
        logFailure("places.windows")(raw);
        say({ value: null, failed: syncErrorMessage(raw, "keeper's windows could not be read.") });
      }
    };
    readWindows = ask;
    void ask();
    listenKeeperWindowsChanged(() => void ask()).then((stop) => {
      if (on) unlisten = stop;
      else stop();
    }, logFailure("places.windowsChanged"));
    return () => {
      on = false;
      unlisten?.();
      readWindows = null;
    };
  },
);

// ── A recording that ended ───────────────────────────────────────────────────────────────────

const RECORDING_EVERY_MS = 5_000;
/** The moments kept: more are never of use in one session of the window. */
const MOMENTS_KEPT = 20;

/** A recording that was saved or failed while this window was open (JP/AD-9). */
export interface RecordingMoment {
  /** The session, by its folder's name. */
  id: string;
  title: string | null;
  saved: boolean;
  /** Why it failed. */
  sentence: string | null;
  /** When it ended, where this window saw it end. */
  atMs: number | null;
}

let moments: readonly RecordingMoment[] = [];

export const recordingsSignal = shared<readonly RecordingMoment[]>([], (say) => {
  let wasLive = false;
  const none = () => {};
  const ask = async () => {
    try {
      const status = await recordingStatus();
      const sawIt = wasLive;
      wasLive = isLiveRecording(status);
      if (wasLive || status.state === "idle") return;
      const folder = status.outputPath;
      const id = folder === null ? (status.error ?? "failed") : fileName(folder);
      if (moments.some((moment) => moment.id === id)) return;
      const saved = status.state !== "failed";
      const atMs = sawIt ? Date.now() : null;
      const title = folder === null ? null : await titleOf(folder);
      const moment = { id, title, saved, sentence: status.error, atMs };
      moments = [moment, ...moments].slice(0, MOMENTS_KEPT);
      say(moments);
    } catch (raw: unknown) {
      logFailure("places.recording")(raw);
    }
  };
  say(moments);
  return polled(RECORDING_EVERY_MS, ask, none);
});

/** What the person called it; a folder without a readable manifest has no title. */
async function titleOf(folder: string): Promise<string | null> {
  try {
    return (await recordingSessionSummary(folder)).title;
  } catch (raw: unknown) {
    logFailure("places.recordingTitle")(raw);
    return null;
  }
}
