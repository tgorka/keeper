/**
 * The companion's conversations as this window reads them (CO/AD-4, CO/AD-10): the device's switch,
 * what the companion says of itself, its active conversations and the shelf the person chose.
 *
 * The list is keeper's own (`keeper-companion`); this mirrors one page of it. Nothing of the
 * companion's is asked before the switch is known to be on, and {@link watchCompanion} waits for
 * changes only while its caller lets it: the place on the map does so while a person can see it.
 *
 * The active shelf holds the conversations of the person's other machines too, where they switched those
 * on (AA/AD-11). They are read and opened here, and changed by nothing of keeper's; what is done or kept of
 * one is known by its machine and its id ({@link conversationKey}).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { isWindowInFront, onWindowInFront } from "@/hooks/use-in-front";
import { type Conversation, conversationKey } from "@/lib/conversation-key";
import {
  type CoreCallId,
  type CoreInput,
  type CoreOutput,
  coreClient,
  isCoreError,
} from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { wireSettingsGet } from "@/lib/ipc/client";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { LinkedMachineVm } from "@/lib/ipc/gen/LinkedMachineVm";
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { isIpcError } from "@/lib/panel-kinds";
import { environmentOfProject } from "@/lib/places/conversation-ref";
import { syncErrorMessage } from "@/lib/stores/sync";

/** The most rows the operation gives in one page. */
const PAGE_MOST = 200;
/** Rows of a chosen shelf at first, and how many more each time the person asks for more. */
export const SHELF_STEP = 50;
/** Between two waits: a busy agent changes its row many times a second. */
export const BETWEEN_MS = 1_000;
/** After a wait that failed, ever more rarely. */
export const AGAIN_MS = [2_000, 5_000, 15_000, 30_000];
/** How old the companion's own word may be while somebody looks: it says what stops saving. */
export const STATUS_EVERY_MS = 30_000;

export interface CompanionState {
  /** `companion.enabled` on this device; `null` until it was read. */
  on: boolean | null;
  status: CompanionStatusVm | null;
  /** The active shelf, needs-you first: what the place counts. The last list stays when T3 stops. */
  active: ThreadsPageVm | null;
  shelf: Shelf;
  /** The chosen shelf's rows, when it is not the active one; `failed` why they are not newer. */
  other: { shelf: Shelf; page: ThreadsPageVm | null; failed: string | null } | null;
  /** How many are archived; `null` until keeper read the archive, which it does only when asked. */
  archived: number | null;
  /** How many rows of the chosen shelf the person asked for. */
  wanted: number;
  /** The conversations something is being done with, by their keys: one thing at a time. */
  acting: readonly string[];
  /** The last `companion.settings` answer read in this window; `null` until read or while off. */
  settings: CompanionSettingsVm | null;
  /** Rises whenever `companionSettingsSaid` or switch-off updates `settings`. */
  settingsSeq: number;
  /** Rises when `companion.keep` ran so open chats re-read `companion.settings`. */
  keepSeq: number;
  /** Rises when Settings connected keeper: whoever shows the companion looks again. */
  told: number;
}

const NOTHING = {
  status: null,
  active: null,
  shelf: "active",
  other: null,
  archived: null,
  wanted: SHELF_STEP,
  acting: [],
  settings: null,
} as const satisfies Omit<CompanionState, "on" | "told" | "settingsSeq" | "keepSeq">;

export const companionStore = createStore<CompanionState>()(() => ({
  on: null,
  told: 0,
  settingsSeq: 0,
  keepSeq: 0,
  ...NOTHING,
}));

export function useCompanion<T>(select: (state: CompanionState) => T): T {
  return useStore(companionStore, select);
}

/**
 * This device's connected T3 environment id, read from the latest companion page (or its rows'
 * `project.key` when a fixture omits `environmentId`); `null` when disconnected or unknown.
 */
export function companionLocalEnvironment(): string | null {
  const { status, active, other } = companionStore.getState();
  if (status?.connected !== true) return null;
  for (const page of [active, other?.page]) {
    if (page == null) continue;
    const direct = page.environmentId?.trim();
    if (direct) return direct;
    for (const row of page.rows) {
      if (!row.machine.here) continue;
      const fromProject = environmentOfProject(row.project);
      if (fromProject !== null) return fromProject;
    }
  }
  return null;
}

/** Field-by-field status comparison so unchanged status polls do not churn React subscribers. */
function sameStatus(a: CompanionStatusVm | null, b: CompanionStatusVm): boolean {
  return (
    a !== null &&
    a.available === b.available &&
    a.enabled === b.enabled &&
    a.found === b.found &&
    a.version === b.version &&
    a.connected === b.connected &&
    a.history === b.history &&
    a.reason === b.reason &&
    a.sentence === b.sentence
  );
}

function sameMachine(a: LinkedMachineVm, b: LinkedMachineVm): boolean {
  return (
    a.environmentId === b.environmentId &&
    a.label === b.label &&
    a.state === b.state &&
    a.heardAtMs === b.heardAtMs &&
    a.complete === b.complete &&
    a.sentence === b.sentence
  );
}

function sameThreadRow(a: ThreadRowVm, b: ThreadRowVm): boolean {
  if (
    a.id !== b.id ||
    a.updatedAtMs !== b.updatedAtMs ||
    a.state !== b.state ||
    a.working !== b.working ||
    a.subagents !== b.subagents ||
    a.title !== b.title ||
    a.needs !== b.needs ||
    a.pinned !== b.pinned ||
    a.pinOrderKey !== b.pinOrderKey ||
    a.snoozedUntilMs !== b.snoozedUntilMs ||
    a.model !== b.model ||
    a.saved !== b.saved ||
    a.error !== b.error
  ) {
    return false;
  }
  if (
    a.machine.environmentId !== b.machine.environmentId ||
    a.machine.label !== b.machine.label ||
    a.machine.here !== b.machine.here ||
    a.machine.oldMs !== b.machine.oldMs
  ) {
    return false;
  }
  if (
    a.project.id !== b.project.id ||
    a.project.key !== b.project.key ||
    a.project.title !== b.project.title ||
    a.project.folder !== b.project.folder ||
    a.project.pinnedAtMs !== b.project.pinnedAtMs
  ) {
    return false;
  }
  if (
    (a.group === null) !== (b.group === null) ||
    (a.group !== null &&
      b.group !== null &&
      (a.group.id !== b.group.id || a.group.name !== b.group.name))
  ) {
    return false;
  }
  if (a.tags.length !== b.tags.length) return false;
  for (let i = 0; i < a.tags.length; i += 1) {
    if (a.tags[i] !== b.tags[i]) return false;
  }
  return true;
}

/**
 * Reconcile a newly fetched page against `prev`, reusing unchanged `ThreadRowVm` references and
 * returning `prev` unchanged when every page metadata field and row is identical.
 */
function reconcilePage(prev: ThreadsPageVm | null, next: ThreadsPageVm): ThreadsPageVm {
  if (prev === null) return next;
  const byKey = new Map<string, ThreadRowVm>();
  for (const row of prev.rows) byKey.set(conversationKey(row), row);
  let rowsSame = prev.rows.length === next.rows.length;
  const rows: ThreadRowVm[] = new Array(next.rows.length);
  for (let i = 0; i < next.rows.length; i += 1) {
    const incoming = next.rows[i];
    const prior = byKey.get(conversationKey(incoming));
    const kept = prior !== undefined && sameThreadRow(prior, incoming) ? prior : incoming;
    rows[i] = kept;
    if (rowsSame && kept !== prev.rows[i]) rowsSame = false;
  }
  const metaSame =
    prev.revision === next.revision &&
    prev.drivesRevision === next.drivesRevision &&
    prev.environmentId === next.environmentId &&
    prev.nextCursor === next.nextCursor &&
    prev.asOfMs === next.asOfMs &&
    prev.live === next.live &&
    prev.counts.active === next.counts.active &&
    prev.counts.settled === next.counts.settled &&
    prev.counts.archived === next.counts.archived &&
    prev.others.access === next.others.access &&
    prev.others.sentence === next.others.sentence &&
    prev.machines.length === next.machines.length &&
    prev.machines.every((machine, idx) => sameMachine(machine, next.machines[idx]));
  if (metaSame && rowsSame) return prev;
  return { ...next, rows };
}

/** Rises whenever what was read is forgotten: an answer to an older question is then dropped. */
let epoch = 0;
/** Rises on background blur or a fresh `readActive()` so superseded long polls cannot paginate or overwrite newer state. */
let waitGen = 0;
/** Rises on background blur so a fresh foreground return never joins a pre-blur `looking` snapshot. */
let lookGen = 0;
/** Rises when Settings supplies authoritative status so older in-flight `companion.status` replies cannot overwrite it. */
let statusGen = 0;
let statusAtMs = 0;
/** Earliest time the periodic status poll may retry (separates outage backoff from `statusAtMs`). */
let statusNextAttemptAtMs = 0;
let statusFailures = 0;
/** When the active shelf was last heard of: a page's own time is that of its last change. */
let heardAtMs = 0;
/** Coalesced in-flight `companion.status` read. */
let readingStatus: Promise<void> | null = null;
/**
 * Whether the window went to the background while watched, surviving even if the last watcher
 * unsubscribed on blur (e.g. map-only `CompanionPlace` via `useSeen`) so the next foreground watch
 * always refreshes both active and selected non-active shelves.
 */
let needsForegroundRefresh = false;

const statusDueAtMs = () => Math.max(statusAtMs + STATUS_EVERY_MS, statusNextAttemptAtMs);

/** The switch as it now stands. Off, what was read of the companion is forgotten here too. */
export function companionSwitched(on: boolean): void {
  if (on) {
    companionStore.setState({ on });
    return;
  }
  epoch += 1;
  waitGen += 1;
  lookGen += 1;
  statusGen += 1;
  statusAtMs = 0;
  statusNextAttemptAtMs = 0;
  statusFailures = 0;
  activeWanted = 0;
  looking = null;
  lookingGen = 0;
  readingStatus = null;
  waiting = null;
  waitingApplied = null;
  waitingRevision = null;
  needsForegroundRefresh = false;
  watcherSuspend?.(false);
  const { settingsSeq } = companionStore.getState();
  companionStore.setState({ on, settingsSeq: settingsSeq + 1, ...NOTHING });
}

/** What Settings read of the companion, or was answered: the map need not ask it for that. */
export function companionSaid(status: CompanionStatusVm): void {
  if (!status.enabled) {
    companionSwitched(false);
    return;
  }
  statusGen += 1;
  readingStatus = null;
  statusFailures = 0;
  const { status: had, told } = companionStore.getState();
  statusAtMs = Date.now();
  statusNextAttemptAtMs = statusAtMs + STATUS_EVERY_MS;
  const connected = status.connected && had?.connected !== true;
  companionStore.setState({ on: true, status, told: connected ? told + 1 : told });
  watcherRescheduleStatus?.();
}

/**
 * Full `companion.settings` answer read in Settings › Companion (or after a keeping change):
 * updates status and lets open chats update their audience notice at once (C1-REQ-17).
 */
export function companionSettingsSaid(settings: CompanionSettingsVm): void {
  if (!settings.status.enabled) {
    companionSwitched(false);
    return;
  }
  statusGen += 1;
  readingStatus = null;
  statusFailures = 0;
  const { status: had, told, settingsSeq } = companionStore.getState();
  statusAtMs = Date.now();
  statusNextAttemptAtMs = statusAtMs + STATUS_EVERY_MS;
  const connected = settings.status.connected && had?.connected !== true;
  companionStore.setState({
    on: true,
    status: settings.status,
    settings,
    settingsSeq: settingsSeq + 1,
    told: connected ? told + 1 : told,
  });
  watcherRescheduleStatus?.();
}

/** Tell open chats that keeping choices changed so they refresh who can read the conversation. */
export function notifyCompanionKeepingChanged(): void {
  const { keepSeq } = companionStore.getState();
  companionStore.setState({ keepSeq: keepSeq + 1 });
}

/**
 * One question to the companion. That it is off can be heard from it before this window hears it from
 * the switch: then nothing more is asked.
 */
async function ask<K extends CoreCallId>(
  operation: K,
  input: CoreInput<K>,
  isCurrent?: () => boolean,
): Promise<CoreOutput<K>> {
  const asked = epoch;
  try {
    return await coreClient().call(operation, input);
  } catch (raw: unknown) {
    if (asked === epoch && (isCurrent?.() ?? true) && isCoreError(raw) && raw.reason === "off") {
      companionSwitched(false);
    }
    throw raw;
  }
}

/** The switch, asked of the device until it is on: whatever turns it off here says so itself. */
async function readSwitch(): Promise<boolean> {
  if (companionStore.getState().on === true) return true;
  try {
    const { companion, lockHolder } = await wireSettingsGet();
    // While another keeper holds the settings, or this one is still starting, what it answers is
    // only its closed default.
    if (lockHolder === null) companionSwitched(companion);
  } catch (raw: unknown) {
    // A build without the socket has no companion either; any other failure is asked again.
    if (isIpcError(raw) && raw.code === "unsupported") companionSwitched(false);
    else logFailure("companion.switch")(raw);
  }
  return companionStore.getState().on === true;
}

export function readCompanionStatus(): Promise<void> {
  if (companionStore.getState().on !== true) return Promise.resolve();
  if (readingStatus !== null) return readingStatus;
  const asked = epoch;
  const askedStatus = statusGen;
  const run = (async () => {
    try {
      const status = await ask("companion.status", {}, () => askedStatus === statusGen);
      if (asked !== epoch || askedStatus !== statusGen) return;
      statusFailures = 0;
      statusAtMs = Date.now();
      statusNextAttemptAtMs = statusAtMs + STATUS_EVERY_MS;
      if (!status.enabled) {
        companionSwitched(false);
        return;
      }
      if (!sameStatus(companionStore.getState().status, status)) {
        companionStore.setState({ status });
      }
      watcherRescheduleStatus?.();
    } catch (raw: unknown) {
      // What it said last stands, but back off retries so an outage cannot spin a 0 ms timer loop.
      logFailure("companion.status")(raw);
      if (asked === epoch && askedStatus === statusGen) {
        const delay = AGAIN_MS[Math.min(statusFailures, AGAIN_MS.length - 1)];
        statusFailures += 1;
        statusNextAttemptAtMs = Date.now() + delay;
        watcherRescheduleStatus?.();
      }
    }
  })().finally(() => {
    if (readingStatus === run) readingStatus = null;
  });
  readingStatus = run;
  return run;
}

const NOT_READ = "These conversations could not be read.";

/**
 * `first` and the pages after it, until `wanted` rows or the shelf's end. A page that cannot be read
 * takes nothing of what was: `failed` says why there is no more. None is asked for once what is read
 * is of no use to anybody.
 */
async function gathered(
  first: ThreadsPageVm,
  shelf: Shelf,
  wanted: number,
  current: () => boolean,
): Promise<{ page: ThreadsPageVm; failed: string | null }> {
  const rows = [...first.rows];
  const met = new Set(rows.map(conversationKey));
  let last = first;
  let failed: string | null = null;
  while (last.nextCursor !== null && rows.length < wanted && failed === null && current()) {
    try {
      last = await ask(
        "companion.threads",
        {
          shelf,
          cursor: last.nextCursor,
          limit: Math.min(PAGE_MOST, wanted - rows.length),
          ...everywhere(shelf),
        },
        current,
      );
    } catch (raw: unknown) {
      logFailure("companion.page")(raw);
      failed = syncErrorMessage(raw, NOT_READ);
      continue;
    }
    // One that moved while the pages were read is in both.
    for (const row of last.rows) {
      const key = conversationKey(row);
      if (!met.has(key)) rows.push(row);
      met.add(key);
    }
  }
  return { page: { ...last, revision: first.revision, rows }, failed };
}

/** What a page says of the archive: none is `0` before keeper read it, and also when it is empty. */
const archivedIn = (page: ThreadsPageVm, shelf: Shelf): Partial<CompanionState> =>
  shelf === "archived" || page.counts.archived > 0 ? { archived: page.counts.archived } : {};

/** The active shelf is asked for with every machine's; the others are this device's alone. */
const everywhere = (shelf: Shelf) => (shelf === "active" ? { machines: true } : {});

const first = (shelf: Shelf, wanted: number, isCurrent?: () => boolean) =>
  ask(
    "companion.threads",
    {
      shelf,
      limit: Math.min(PAGE_MOST, wanted),
      ...everywhere(shelf),
    },
    isCurrent,
  );

/** How many of the active ones the list beside the companion asked for, whatever shelf the map is on. */
let activeWanted = 0;

/** The readings of the active shelf in their order, and the one that is shown. */
let activeTurn = 0;
let activeShown = 0;

/**
 * Keep `page` as the active shelf, with the rows past it the person asked for; why not all came. A
 * page is as old as its question, but one that was waited for is as new as its answer: an open wait
 * holds nothing back, and takes nothing back that was read meanwhile.
 */
async function keepActive(
  page: Promise<ThreadsPageVm>,
  waited = false,
  stillWanted?: () => boolean,
  preTurn?: number,
): Promise<string | null> {
  const asked = epoch;
  const take = () => {
    activeTurn += 1;
    return activeTurn;
  };
  const shownBefore = activeShown;
  const before = waited ? 0 : (preTurn ?? take());
  let answer: ThreadsPageVm;
  try {
    answer = await page;
  } catch (raw: unknown) {
    // A superseded wait (replaced by a fresh foreground readActive() or background blur) must
    // never propagate its rejection and mark fresh active state as lost.
    if (asked !== epoch || (stillWanted !== undefined && !stillWanted())) return null;
    throw raw;
  }
  const turn = waited ? take() : before;
  const overtaken =
    waited &&
    activeShown !== shownBefore &&
    answer.revision < (companionStore.getState().active?.revision ?? 0);
  const atMs = Date.now();
  const { shelf, wanted } = companionStore.getState();
  // A later answer may have come first, or a background blur / foreground refresh superseded this wait.
  const current = () =>
    asked === epoch && !overtaken && turn > activeShown && (stillWanted?.() ?? true);
  if (!current()) return null;
  const { page: active, failed } = await gathered(
    answer,
    "active",
    Math.max(shelf === "active" ? wanted : 0, activeWanted),
    // The map went to another shelf: what was read for it alone is of no use.
    () => current() && (activeWanted > 0 || companionStore.getState().shelf === shelf),
  );
  if (current()) {
    activeShown = turn;
    heardAtMs = atMs;
    const prev = companionStore.getState();
    const reconciled = reconcilePage(prev.active, active);
    const archivedPatch = archivedIn(reconciled, "active");
    const archivedChanged =
      archivedPatch.archived !== undefined && archivedPatch.archived !== prev.archived;
    if (reconciled !== prev.active || archivedChanged) {
      companionStore.setState({ active: reconciled, ...archivedPatch });
    }
  }
  return failed;
}

const readActive = () => {
  // Supersede any older open wait or earlier foreground snapshot, and bind this read to its own
  // turn so a rejection arriving after a newer `companion.next` succeeded cannot disable the
  // companion or mark fresh active state lost.
  waitGen += 1;
  const myGen = waitGen;
  activeTurn += 1;
  const myTurn = activeTurn;
  const activeCurrent = () => myGen === waitGen && myTurn > activeShown;
  waiting = null;
  waitingApplied = null;
  waitingRevision = null;
  return keepActive(first("active", PAGE_MOST, activeCurrent), false, activeCurrent, myTurn);
};

/** The active shelf could not be read: the last list stays, and is not known to be how things are. */
function activeLost(): void {
  const { active } = companionStore.getState();
  if (!active?.live) return;
  const asOfMs = Math.max(active.asOfMs, heardAtMs);
  companionStore.setState({ active: { ...active, live: false, asOfMs } });
}

let otherTurn = 0;

/** Read the chosen shelf again, when it is not the active one. */
async function readOther(): Promise<void> {
  const { on, shelf, wanted } = companionStore.getState();
  if (on !== true || shelf === "active") return;
  otherTurn += 1;
  const [asked, turn] = [epoch, otherTurn];
  const current = () =>
    asked === epoch && turn === otherTurn && companionStore.getState().shelf === shelf;
  try {
    const { page, failed } = await gathered(
      await first(shelf, wanted, current),
      shelf,
      wanted,
      current,
    );
    if (current()) {
      const prev = companionStore.getState();
      const prevOther = prev.other?.shelf === shelf ? prev.other : null;
      const reconciled = reconcilePage(prevOther?.page ?? null, page);
      const archivedPatch = archivedIn(reconciled, shelf);
      const archivedChanged =
        archivedPatch.archived !== undefined && archivedPatch.archived !== prev.archived;
      if (
        prevOther === null ||
        reconciled !== prevOther.page ||
        prevOther.failed !== failed ||
        archivedChanged
      ) {
        companionStore.setState({ other: { shelf, page: reconciled, failed }, ...archivedPatch });
      }
    }
  } catch (raw: unknown) {
    logFailure("companion.shelf")(raw);
    if (!current()) return;
    const failed = syncErrorMessage(raw, NOT_READ);
    const had = companionStore.getState().other;
    companionStore.setState({ other: { shelf, page: had?.page ?? null, failed } });
  }
}

/** Both lists again. With no list yet there is nothing to show, and the status says why. */
async function readAgain(): Promise<void> {
  if (companionStore.getState().on !== true) return;
  const lost = (raw: unknown) => {
    if (!isCoreError(raw) || raw.code !== "UNAVAILABLE") logFailure("companion.active")(raw);
    activeLost();
  };
  await Promise.all([readActive().catch(lost), readOther()]);
}

let looking: Promise<void> | null = null;
let lookingGen = 0;

/**
 * What the companion is now: its switch and, while that is on, its own word and its conversations.
 * Whether there is a place at all follows from it. Asked while it is being read in the same
 * foreground generation, it is one read; after a background blur (`lookGen` advanced), a fresh
 * snapshot is started rather than joining the older pre-blur read.
 */
export function lookAtCompanion(): Promise<void> {
  if (looking === null || lookingGen !== lookGen) {
    const myLookGen = lookGen;
    const look = (async () => {
      if (await readSwitch()) {
        if (myLookGen === lookGen && isWindowInFront()) needsForegroundRefresh = false;
        await Promise.all([readCompanionStatus(), readAgain()]);
      }
    })().finally(() => {
      if (looking === look) looking = null;
    });
    looking = look;
    lookingGen = myLookGen;
  }
  return looking;
}

// ── Waiting for changes ──────────────────────────────────────────────────────────────────────

/** The one wait at a time: whoever looks again while it goes on hears the same answer. */
let waiting: Promise<ThreadsPageVm> | null = null;
/** Shared application (`keepActive`) of the open wait so pagination and store updates run once. */
let waitingApplied: Promise<string | null> | null = null;
/** Revision that `waiting` is waiting on, so a newer foreground refresh never reuses an old wait. */
let waitingRevision: number | null = null;

/**
 * Read the active shelf once it changed, or as it is when nothing did for a while; as it is at once where
 * there is none, or the last wait `failed`.
 */
function nextActive(failed: boolean): Promise<string | null> {
  const revision = companionStore.getState().active?.revision;
  if (revision === undefined || failed) return readActive();
  if (waiting === null || waitingApplied === null || waitingRevision !== revision) {
    const myWaitGen = waitGen;
    const waitCurrent = () => myWaitGen === waitGen && isWindowInFront();
    const wait = ask(
      "companion.next",
      {
        revision,
        shelf: "active",
        limit: PAGE_MOST,
        ...everywhere("active"),
      },
      waitCurrent,
    ).finally(() => {
      if (waiting === wait) {
        waiting = null;
        waitingRevision = null;
      }
    });
    waiting = wait;
    waitingRevision = revision;
    const applied = keepActive(wait, true, waitCurrent).finally(() => {
      if (waitingApplied === applied) waitingApplied = null;
    });
    waitingApplied = applied;
  }
  return waitingApplied;
}

/** Single-owner ref-counted watcher for this window. */
let watcherCount = 0;
let watcherStop: (() => void) | null = null;
let watcherKick: ((refreshFirst: boolean) => void) | null = null;
let watcherSuspend: ((backgrounded: boolean) => void) | null = null;
let watcherRescheduleStatus: (() => void) | null = null;

function startWatcher(): () => void {
  let alive = true;
  let runnerGen = 0;
  let loopActive = false;
  let wake = () => {};
  let statusTimer: ReturnType<typeof setTimeout> | null = null;
  let wasInFront = isWindowInFront();

  const clearStatusTimer = () => {
    if (statusTimer !== null) {
      clearTimeout(statusTimer);
      statusTimer = null;
    }
  };

  const armStatusTimer = () => {
    clearStatusTimer();
    if (!alive || !loopActive || !isWindowInFront() || companionStore.getState().on !== true)
      return;
    const remaining = Math.max(0, statusDueAtMs() - Date.now());
    statusTimer = setTimeout(() => {
      statusTimer = null;
      if (!alive || !loopActive || !isWindowInFront() || companionStore.getState().on !== true) {
        return;
      }
      if (Date.now() >= statusDueAtMs()) {
        void readCompanionStatus().finally(() => armStatusTimer());
      } else {
        armStatusTimer();
      }
    }, remaining);
  };

  const cancelSleep = () => {
    const fn = wake;
    wake = () => {};
    fn();
  };

  const suspend = (backgrounded: boolean) => {
    runnerGen += 1;
    loopActive = false;
    cancelSleep();
    clearStatusTimer();
    if (backgrounded) {
      needsForegroundRefresh = true;
      lookGen += 1;
      waitGen += 1;
      otherTurn += 1;
      statusGen += 1;
      readingStatus = null;
      waiting = null;
      waitingApplied = null;
      waitingRevision = null;
    }
  };

  const rest = (ms: number) =>
    new Promise<void>((resolve) => {
      const timer = setTimeout(() => {
        wake = () => {};
        resolve();
      }, ms);
      wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });

  const run = async (gen: number, refreshFirst: boolean) => {
    let failures = 0;
    const follows = () =>
      alive && gen === runnerGen && companionStore.getState().on === true && isWindowInFront();

    if (refreshFirst && follows()) {
      await lookAtCompanion();
    } else {
      await looking;
    }
    if (!follows()) return;
    if (Date.now() >= statusDueAtMs()) void readCompanionStatus();
    armStatusTimer();
    while (follows()) {
      const before = companionStore.getState().active;
      let failed = false;
      try {
        await nextActive(failures > 0);
      } catch (raw: unknown) {
        // Switched off meanwhile: there is nothing to say of it, and nothing more to ask.
        if (companionStore.getState().on !== true) return;
        if (!follows()) return;
        failed = true;
        if (failures === 0) logFailure("companion.next")(raw);
        activeLost();
      }
      failures = failed ? failures + 1 : 0;
      if (!follows()) return;
      const { active } = companionStore.getState();
      const moved = active !== null && active.revision !== before?.revision;
      if (moved) await readOther();
      if (!follows()) return;
      const turned = active !== null && active.live !== before?.live;
      // Plain `moved` (busy agents streaming updates) does not warrant re-reading `companion.status`
      // on every tick; the foreground status timer enforces `STATUS_EVERY_MS` (with backoff on
      // failure) while `failed || turned` refreshes status immediately.
      if (failed || turned || Date.now() >= statusDueAtMs()) {
        await readCompanionStatus();
      }
      if (!follows()) return;
      await rest(failed ? AGAIN_MS[Math.min(failures, AGAIN_MS.length) - 1] : BETWEEN_MS);
    }
  };

  const kick = (refreshFirst: boolean) => {
    if (!alive || !isWindowInFront() || companionStore.getState().on !== true) return;
    const shouldRefresh = refreshFirst || needsForegroundRefresh;
    if (!shouldRefresh && loopActive) return;
    const nextGen = ++runnerGen;
    cancelSleep();
    clearStatusTimer();
    loopActive = true;
    void run(nextGen, shouldRefresh).finally(() => {
      if (nextGen === runnerGen) {
        loopActive = false;
        clearStatusTimer();
      }
    });
  };

  watcherKick = kick;
  watcherSuspend = suspend;
  watcherRescheduleStatus = armStatusTimer;

  const unlistenFront = onWindowInFront(() => {
    const nowInFront = isWindowInFront();
    if (nowInFront === wasInFront) return;
    wasInFront = nowInFront;
    if (!nowInFront) {
      // Suspend background polling while the top-level window is unfocused or hidden.
      suspend(true);
      return;
    }
    // Returning to foreground: coalesce one fresh snapshot immediately without waiting for any
    // old 25s long-poll to expire, then resume following.
    kick(true);
  });

  if (wasInFront) {
    kick(needsForegroundRefresh);
  } else {
    needsForegroundRefresh = true;
  }

  return () => {
    alive = false;
    suspend(!isWindowInFront());
    unlistenFront();
    if (watcherKick === kick) watcherKick = null;
    if (watcherSuspend === suspend) watcherSuspend = null;
    if (watcherRescheduleStatus === armStatusTimer) watcherRescheduleStatus = null;
  };
}

/**
 * Follow the companion until the answer is called. Ref-counted so multiple callers share one runner
 * and one long poll at a time, paused while the top-level window is in the background and resumed
 * with an immediate refresh on foreground return.
 */
export function watchCompanion(): () => void {
  let released = false;
  watcherCount += 1;
  if (watcherStop === null) {
    watcherStop = startWatcher();
  } else {
    watcherKick?.(false);
  }
  return () => {
    if (released) return;
    released = true;
    watcherCount = Math.max(0, watcherCount - 1);
    if (watcherCount === 0) {
      watcherStop?.();
      watcherStop = null;
    }
  };
}

// ── What the person does ─────────────────────────────────────────────────────────────────────

/** Show another shelf, from its top. */
export function chooseShelf(shelf: Shelf): void {
  if (shelf === companionStore.getState().shelf) return;
  companionStore.setState({ shelf, wanted: SHELF_STEP, other: null });
  void readOther();
}

/** Show more of the chosen shelf; a sentence is why there is no more of it now. */
export async function showMoreConversations(): Promise<string | null> {
  const { shelf, active, wanted } = companionStore.getState();
  // The active shelf is read whole pages at a time already.
  const shown = shelf === "active" ? Math.max(wanted, active?.rows.length ?? 0) : wanted;
  companionStore.setState({ wanted: shown + SHELF_STEP });
  if (shelf === "active") return await readActive();
  await readOther();
  return companionStore.getState().other?.failed ?? null;
}

/** Show more of the active ones beside the companion; the shelf the map stands on stays as it is. */
export async function showMoreActive(): Promise<string | null> {
  activeWanted = (companionStore.getState().active?.rows.length ?? 0) + SHELF_STEP;
  return await readActive();
}

/** Why something is not done with a conversation now: something else is. */
export const ONE_AT_A_TIME = "This conversation is being changed. Wait for that first.";

/**
 * Do `work` with one conversation and read the lists again; they show it once this answers. A
 * sentence is why it was not done: two changes of one conversation at once would end either way.
 */
async function withConversation(
  conversation: Conversation,
  work: () => Promise<unknown>,
): Promise<string | null> {
  const key = conversationKey(conversation);
  const acting = () => companionStore.getState().acting;
  if (acting().includes(key)) return ONE_AT_A_TIME;
  companionStore.setState({ acting: [...acting(), key] });
  try {
    await work();
    await readAgain();
  } finally {
    companionStore.setState({ acting: acting().filter((one) => one !== key) });
  }
  return null;
}

/** What an act names: keeper refuses one that names another machine than this one. */
const named = ({ id, machine }: Conversation) => ({
  threadId: id,
  environmentId: machine.environmentId,
});

/** Change one conversation in the companion; `until` is a snooze's end. */
export const organizeConversation = (
  conversation: Conversation,
  change: OrganizeChange,
  until?: number,
) =>
  withConversation(conversation, () =>
    ask("companion.organize", { ...named(conversation), change, snoozedUntilMs: until }),
  );

/** Write one conversation to its session's folder now. */
export const saveConversation = (conversation: Conversation) =>
  withConversation(conversation, () => ask("companion.save", named(conversation)));

/** Test-only: as a window that has read nothing. */
export function resetCompanionForTest(on: boolean | null = null): void {
  watcherStop?.();
  watcherStop = null;
  watcherKick = null;
  watcherSuspend = null;
  watcherRescheduleStatus = null;
  watcherCount = 0;
  companionSwitched(false);
  companionStore.setState({ on, settings: null, settingsSeq: 0, keepSeq: 0, told: 0 });
}
