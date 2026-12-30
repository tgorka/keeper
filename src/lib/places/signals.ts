/**
 * What keeper's places read, once for all of them (epic-journey-places, story 7). Two feeds that need
 * the same answer hear one signal: the first to listen starts the read, the last to leave ends it,
 * and a feed is told only when what was read changed. Polls ask no faster than the panes of keeper
 * do, one question at a time, and only while a person can see a place that shows the answer.
 */
import { useMemo, useSyncExternalStore } from "react";
import { createStore } from "zustand/vanilla";
import type { Live } from "@/components/graph-journey/places/contract";
import { isLiveRecording } from "@/hooks/use-recording-session";
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import {
  type AgentApprovalVm,
  type AgentSessionRowVm,
  agentApprovalsSubscribe,
  agentApprovalsUnsubscribe,
  deviceFacts,
  filesReadonlyRoots,
  filesSyncOverview,
  graphNodeOfEntry,
  type JobsVm,
  jobsSubscribe,
  jobsUnsubscribe,
  keeperWindows,
  listenKeeperWindowsChanged,
  proposedTextFolders,
  recordingSessionMeta,
  recordingStatus,
  type WireProposalsVm,
  wireProposalsSubscribe,
  wireProposalsUnsubscribe,
} from "@/lib/ipc/client";
import type { DeviceFactsVm } from "@/lib/ipc/gen/DeviceFactsVm";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import type { KeeperWindowVm } from "@/lib/ipc/gen/KeeperWindowVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import type { ProposedFoldersVm } from "@/lib/ipc/gen/ProposedFoldersVm";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { nodeLink } from "@/lib/links/keeper-link";
import { isIpcError } from "@/lib/panel-kinds";
import { isQuiet, onQuiet } from "@/lib/quiet";
import { useAgentSessionsStore, useAgentSessionsSubscription } from "@/lib/stores/agent-sessions";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import { useDrafted } from "@/lib/stores/proposed-drafts";
import { proposedTextsStoneStore, registerTextsRefresher } from "@/lib/stores/proposed-texts";
import { syncErrorMessage } from "@/lib/stores/sync";
import { type PLACE_ORDER, showingStore, THE_LINE } from "./published";
import { titleOf } from "./recording-title";
import {
  type Conflict,
  conflictsOf,
  deletedStillHereOf,
  driveFolderKey,
  fileName,
  folderOf,
  longOffline,
  NOT_READ,
  type OfflineRun,
  type Original,
  offlineRuns,
  type SyncRead,
  type VersionThere,
} from "./sync-state";

type PlaceId = (typeof PLACE_ORDER)[number] | typeof THE_LINE;

// ── One read, many listeners ─────────────────────────────────────────────────────────────────

/** Started by the first listener, ended by the last; its value is then `first` again. */
export function shared<T>(first: T, start: (say: (next: T) => void) => () => void): Live<T> {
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
          if (!on || Object.is(next, value) || JSON.stringify(next) === JSON.stringify(value))
            return;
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

/** One of the shell's subscriptions, until the answer is called. A build without the feature has `none` of it. */
const stream =
  <T>(
    source: string,
    none: T,
    fallback: string,
    open: (hear: (value: T) => void) => Promise<string>,
    close: (id: string) => Promise<void>,
  ) =>
  (say: (heard: Heard<T>) => void): (() => void) => {
    let on = true;
    let id: string | null = null;
    let again: ReturnType<typeof setTimeout> | undefined;
    const ended = logFailure(`${source}.close`);
    const listen = () => {
      open((value) => on && say({ value, failed: null })).then(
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
  };

/** The same for everybody who listens ({@link shared}). */
export const streamed = <T>(...one: Parameters<typeof stream<T>>): Live<Heard<T>> =>
  shared<Heard<T>>({ value: null, failed: null }, stream(...one));

/** While it is quiet something is asked again at the latest this long after the last time. */
const QUIET_AT_MOST_MS = 60_000;
/** After it they do not all ask in one moment: each has a turn of its own in the first two seconds. */
const TURN_MS = 250;
const TURNS = 8;
let turns = 0;

/**
 * Unfocused state on Wayland/X11 workspaces where `document.visibilityState`
 * stays `"visible"`. Tracked at module scope so subscribers mounted while the
 * window is already unfocused start throttled immediately.
 */
let windowBlurred = false;
const focusListeners = new Set<() => void>();
if (typeof window !== "undefined") {
  window.addEventListener("blur", () => {
    windowBlurred = true;
  });
  window.addEventListener("focus", () => {
    windowBlurred = false;
    for (const listener of focusListeners) listener();
  });
}

/**
 * Ask every `everyMs` while a person can see one of `places` (`null`: the map, whatever it shows) in a
 * window that is not hidden, and at once when that begins. While it is quiet (`quiet.ts`) it waits, for a while; what somebody
 * has to be told at once does not (`waits`). A question still open when its turn comes is not asked twice: `late` hears
 * of it instead. `ask` handles its own failure.
 */
export function polled(
  places: readonly PlaceId[] | null,
  everyMs: number,
  ask: () => Promise<void>,
  late: () => void,
  /** Ask once though nobody sees them: the answer decides whether there is a place at all. */
  first = false,
  waits = true,
): () => void {
  let asked = false;
  let asking = false;
  let timer: ReturnType<typeof setInterval> | null = null;
  /** Its turn came while it was quiet or unfocused. */
  let missed = false;
  let askedAt = Number.NEGATIVE_INFINITY;
  const isSlow = () => isQuiet() || windowBlurred;
  const tick = () => {
    missed = waits && isSlow() && performance.now() - askedAt < Math.max(QUIET_AT_MOST_MS, everyMs);
    if (missed) return;
    if (asking) {
      late();
      return;
    }
    asked = true;
    askedAt = performance.now();
    asking = true;
    void ask().finally(() => {
      asking = false;
    });
  };
  const follow = () => {
    const shown = document.visibilityState !== "hidden";
    const on = (id: string) => places?.some((one) => one === id);
    const seen = shown && (places === null || showingStore.getState().ids.some(on));
    if (seen && timer === null) {
      timer = setInterval(tick, everyMs);
      tick();
    } else if (!seen && timer !== null) {
      clearInterval(timer);
      timer = null;
    }
    if (first && shown && !asked) tick();
  };
  const leave = showingStore.subscribe(follow);
  const turn = (turns++ % TURNS) * TURN_MS;
  let after: ReturnType<typeof setTimeout> | undefined;
  const wakeIfMissed = () => {
    clearTimeout(after);
    if (!isSlow() && missed) {
      after = setTimeout(() => {
        if (missed && timer !== null) tick();
      }, turn);
    }
  };
  const leaveQuiet = onQuiet(wakeIfMissed);
  focusListeners.add(wakeIfMissed);
  document.addEventListener("visibilitychange", follow);
  follow();
  return () => {
    leave();
    leaveQuiet();
    clearTimeout(after);
    focusListeners.delete(wakeIfMissed);
    document.removeEventListener("visibilitychange", follow);
    if (timer !== null) clearInterval(timer);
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
/** A file that had no node is looked for again after this long: one may have been made. So is any whose versions stand on the screen. */
const LOOK_AGAIN_MS = 60_000;

// Kept past the signal: how long a drive has been offline and where a file is do not start over
// because the person left the map for a moment.
let runs: Record<string, OfflineRun> = {};
const found = new Map<string, { atMs: number; of: string; original: Original | null }>();
const driveFolderLinks = new Map<string, { atMs: number; link: string | null }>();

let readSync: (() => Promise<void>) | null = null;

/** Read the overview again now: what *Sync now* did is on the flag at once. */
export async function readSyncAgain(): Promise<void> {
  await readSync?.();
}

/** The versions of the file `key` are not as they were listed: they are looked up anew. */
export async function lookAgain(key: string): Promise<void> {
  const known = found.get(key);
  if (known !== undefined) known.of = "";
  await readSync?.();
}

/** Every answer to the overview, also one that says what the last one said: what is read beside it is read again then. */
export const syncAnswers = createStore<{ count: number }>(() => ({ count: 0 }));

/** The domains whose drive is open on the stone: there every file in two versions is listed, and so looked up. */
const listedWhole = new Set<string>();
let lookUp: (() => void) | null = null;

/** Look up every file in two versions of `domain` until the answer is called. */
export function lookUpAll(domain: string): () => void {
  listedWhole.add(domain);
  lookUp?.();
  return () => void listedWhole.delete(domain);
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
    const driveFolders: Record<string, string> = {};
    for (const [key, { link }] of driveFolderLinks) if (link !== null) driveFolders[key] = link;
    const offline = vm === null ? {} : longOffline(runs, vm, Date.now());
    say({ vm, failed, offline, originals, driveFolders });
  };
  const look = async (next: DrivesSyncVm) => {
    if (looking) return;
    looking = true;
    try {
      const lookedOriginals = await findOriginals(next);
      const lookedFolders = await findDriveFolders(next);
      if (lookedOriginals || lookedFolders) tell();
    } finally {
      looking = false;
    }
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
      syncAnswers.setState(({ count }) => ({ count: count + 1 }));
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
  lookUp = () => {
    if (vm !== null) void look(vm);
  };
  const late = () => {
    if (Date.now() - heardMs < SYNC_LATE_MS) return;
    failed = SYNC_NOT_READ;
    tell();
  };
  const seenIn = ["sync", "notifications", "activity", THE_LINE] as const;
  const stop = polled(seenIn, SYNC_EVERY_MS, ask, late, true);
  return () => {
    stop();
    readSync = null;
    lookUp = null;
  };
});

/** The copies that were looked for: with another one, or one less, a file is looked up again. */
const copiesOf = (conflict: Conflict): string => conflict.copies.join("\n");

/** Whether the versions of a file stand before the person, on the stone of Sync or in a drive's account: those say what is so now. */
const versionsStand = (): boolean =>
  document.querySelector('[data-place-row^="conflict:"]') !== null;

/** The conflicts of `vm` that were not looked up yet, or had other copies, or were looked up a while ago and may be otherwise. */
function toLookUp(vm: DrivesSyncVm): Conflict[] {
  const listed = vm.domains.flatMap(({ domain, drives }) =>
    drives.flatMap((drive) =>
      conflictsOf(domain, drive).slice(0, listedWhole.has(domain) ? undefined : CONFLICTS_LISTED),
    ),
  );
  // What was settled is forgotten.
  const keys = new Set(listed.map(({ key }) => key));
  for (const key of found.keys()) if (!keys.has(key)) found.delete(key);
  const before = Date.now() - LOOK_AGAIN_MS;
  const stand = versionsStand();
  return listed.filter((conflict) => {
    const known = found.get(conflict.key);
    if (known?.of !== copiesOf(conflict)) return true;
    return known.atMs < before && (stand || known.original?.link == null);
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
      for (const one of conflicts) {
        found.set(one.key, { atMs: Date.now(), of: copiesOf(one), original: null });
      }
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
  const { entries } = await filesReadonlyListAll(domain, drive, folder);
  // A folder is no version of a file, whatever it is called.
  const at = (path: string) =>
    entries.find((entry) => entry.path === path && entry.kind !== "folder");
  // Asked for once, and only when a file has no node of its own.
  let folderNode: Promise<{ link: string } | null> | undefined;
  for (const conflict of conflicts) {
    const file = at(conflict.path);
    const shown = file ?? at(conflict.copies[0]);
    const node = file === undefined ? null : await nodeOf(domain, file);
    const there: VersionThere[] = [];
    for (const entry of [file, ...conflict.copies.map(at)]) {
      if (entry === undefined) continue;
      const mark = entry.node;
      // Of a copy the listing's mark is enough: without one it opens as the entry it is.
      const its = mark?.lifecycle === "active" ? nodeLink(domain, mark.id) : null;
      there.push({ entry, link: entry === file ? (node?.link ?? null) : its });
    }
    if (node === null) folderNode ??= nodeOfFolder(domain, drive, folder).catch(noAnswer);
    found.set(conflict.key, {
      atMs: Date.now(),
      of: copiesOf(conflict),
      original: {
        title: node?.title ?? file?.name ?? fileName(conflict.path),
        link: node?.link ?? null,
        folderLink: node === null ? ((await folderNode)?.link ?? null) : null,
        entry: shown === undefined ? null : { folder, entryId: shown.id },
        there,
      },
    });
  }
}

/**
 * The file is still shown in its folder, or in Files. A build with no graph of its own to ask says
 * so, and that is no failure: the listing's marks are all there is.
 */
const noAnswer = (raw: unknown): null => {
  if (!isIpcError(raw) || raw.code !== "unsupported") logFailure("places.nodeOfEntry")(raw);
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
  const { entries } = await filesReadonlyListAll(domain, drive, folderOf(folder));
  const entry = entries.find(({ path }) => path === folder);
  return entry === undefined ? null : await nodeOf(domain, entry);
}

/** Resolve the map folder node of each drive with files deleted elsewhere still on disk. */
async function findDriveFolders(vm: DrivesSyncVm): Promise<boolean> {
  const active = new Map<string, { domain: string; drive: string }>();
  for (const { domain, drives } of vm.domains) {
    for (const drive of drives) {
      if (deletedStillHereOf(domain, drive).length > 0) {
        active.set(driveFolderKey(domain, drive.drive), { domain, drive: drive.drive });
      }
    }
  }
  let changed = false;
  for (const key of driveFolderLinks.keys()) {
    if (!active.has(key)) {
      driveFolderLinks.delete(key);
      changed = true;
    }
  }
  const before = Date.now() - LOOK_AGAIN_MS;
  const pending = [...active.entries()].filter(([key]) => {
    const known = driveFolderLinks.get(key);
    return known === undefined || (known.link === null && known.atMs < before);
  });
  if (pending.length === 0) return changed;
  for (const [key, { domain, drive }] of pending) {
    try {
      const node = await nodeOfFolder(domain, drive, "");
      driveFolderLinks.set(key, { atMs: Date.now(), link: node?.link ?? null });
    } catch (raw: unknown) {
      noAnswer(raw);
      driveFolderLinks.set(key, { atMs: Date.now(), link: null });
    }
  }
  return true;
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

/** Before the reason: what stands there may be old. */
export const PROPOSALS_NOT_READ = "The changes that wait for you could not be read just now.";

let readAnew = () => {};
/** Read them again now, and not when the stream does by itself. */
export const readProposalsAgain = (): void => readAnew();

const proposalsStream = stream<WireProposalsVm>(
  "places.proposals",
  { entries: [] },
  "The changes that wait for you could not be read.",
  wireProposalsSubscribe,
  wireProposalsUnsubscribe,
);
/** The stream goes on when a reading fails and says so beside what was read last: that is a failure for everybody here. */
export const proposalsSignal = shared<Heard<WireProposalsVm>>(
  { value: null, failed: null },
  (say) => {
    const hear = ({ value, failed }: Heard<WireProposalsVm>) => {
      const why = value?.failed;
      say({ value, failed: why === undefined ? failed : `${PROPOSALS_NOT_READ} ${why}` });
    };
    let stop = proposalsStream(hear);
    readAnew = () => {
      stop();
      stop = proposalsStream(hear);
    };
    return () => {
      readAnew = () => {};
      stop();
    };
  },
);

/** Which folders have texts waiting is the server's to say, for the stones of the map too. */
export const TEXTS_EVERY_MS = 60_000;
const NO_TEXTS: ProposedFoldersVm = { folders: [], elsewhere: 0, unread: [] };

/** The folders with texts a model proposed, while a map is open (D-85; all-in-river E02-REQ-06). */
export const textsSignal = shared<Heard<ProposedFoldersVm>>(
  { value: null, failed: null },
  (say) => {
    let active = true;
    let asked = 0;
    let answered = 0;
    const ask = async () => {
      if (!active) return;
      asked += 1;
      const mine = asked;
      // A phone has none of the commands that read and decide them.
      if (platformStore.getState().disclosure !== null) {
        if (!active || mine < answered) return;
        answered = mine;
        proposedTextsStoneStore.getState().setFolders([]);
        say({ value: NO_TEXTS, failed: null });
        return;
      }
      try {
        const next = await proposedTextFolders();
        if (!active || mine < answered) return;
        answered = mine;
        proposedTextsStoneStore.getState().setFolders(next.folders);
        say({ value: next, failed: null });
      } catch (raw: unknown) {
        if (!active || mine < answered) return;
        if (isIpcError(raw) && raw.code === "unsupported") {
          answered = mine;
          proposedTextsStoneStore.getState().setFolders([]);
          say({ value: NO_TEXTS, failed: null });
          return;
        }
        logFailure("places.texts")(raw);
        answered = mine;
        say({ value: null, failed: syncErrorMessage(raw, "The proposed texts were not read.") });
      }
    };
    registerTextsRefresher(ask);
    const stop = polled(null, TEXTS_EVERY_MS, ask, () => {});
    return () => {
      active = false;
      stop();
      registerTextsRefresher(null);
      proposedTextsStoneStore.getState().setFolders([]);
    };
  },
);

/** The messages programs on this computer drafted, over the one list this window follows. */
export function useDraftsRead(): Heard<readonly MessagesDraftVm[]> {
  const value = useDrafted(({ drafts }) => drafts);
  const failed = useDrafted((state) => state.failed);
  return useMemo(() => ({ value, failed }), [value, failed]);
}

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
    // Seen again after a while: what is still on the stone is as old as it is, until the answer.
    if (facts !== null && Date.now() - facts.atMs > DEVICE_EVERY_MS * 2) {
      say({ facts, failed: false, nowMs: Date.now() });
    }
    try {
      facts = await deviceFacts();
      say({ facts, failed: false, nowMs: Date.now() });
    } catch (raw: unknown) {
      logFailure("places.device")(raw);
      none();
    }
  };
  return polled(["devices"], DEVICE_EVERY_MS, ask, none);
});

// ── keeper's windows ─────────────────────────────────────────────────────────────────────────

/** A window as the places tell of it. Which one has the focus moves all the time and says nothing. */
export type OpenWindow = Omit<KeeperWindowVm, "focused">;

let readWindows: (() => Promise<void>) | null = null;

/** Read the windows again: one that was asked for is gone. */
export async function readWindowsAgain(): Promise<void> {
  await readWindows?.();
}

export const windowsSignal = shared<Heard<OpenWindow[]>>({ value: null, failed: null }, (say) => {
  let on = true;
  let unlisten: (() => void) | null = null;
  let asked = 0;
  const ask = async () => {
    asked += 1;
    const turn = asked;
    try {
      const windows = await keeperWindows();
      const value = windows.map(({ label, kind, title, link }) => ({ label, kind, title, link }));
      if (turn === asked) say({ value, failed: null });
    } catch (raw: unknown) {
      if (turn !== asked) return;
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
});

// ── A recording that ended ───────────────────────────────────────────────────────────────────

const RECORDING_EVERY_MS = 5_000;
/** The moments kept: more are never of use in one session of the window. */
const MOMENTS_KEPT = 20;

/** A recording that was saved or failed while this window was open (JP/AD-9). */
export interface RecordingMoment {
  /** The session, by its folder's name. */
  id: string;
  title: string;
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
      const started = status.startedAtEpochMs;
      const title = folder === null ? "The recording" : await nameOf(folder, started);
      const moment = { id, title, saved, sentence: status.error, atMs };
      moments = [moment, ...moments].slice(0, MOMENTS_KEPT);
      say(moments);
    } catch (raw: unknown) {
      logFailure("places.recording")(raw);
    }
  };
  say(moments);
  // Somebody writes by hand while they record, or has a view in full screen over the map: a recording that failed is told at once,
  // whatever the map shows.
  return polled(null, RECORDING_EVERY_MS, ask, none, false, false);
});

/** What the Recordings place calls it too. */
async function nameOf(folder: string, startedMs: number | null): Promise<string> {
  const meta = await recordingSessionMeta(folder).catch((raw: unknown) => {
    logFailure("places.recordingTitle")(raw);
    return null;
  });
  return titleOf(meta?.title ?? null, startedMs, folder);
}
