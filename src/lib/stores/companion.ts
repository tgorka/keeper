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
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { Shelf } from "@/lib/ipc/gen/Shelf";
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

/** Rises whenever what was read is forgotten: an answer to an older question is then dropped. */
let epoch = 0;
let statusAtMs = 0;
/** When the active shelf was last heard of: a page's own time is that of its last change. */
let heardAtMs = 0;

/** The switch as it now stands. Off, what was read of the companion is forgotten here too. */
export function companionSwitched(on: boolean): void {
  if (on) {
    companionStore.setState({ on });
    return;
  }
  epoch += 1;
  statusAtMs = 0;
  activeWanted = 0;
  looking = null;
  waiting = null;
  const { settingsSeq } = companionStore.getState();
  companionStore.setState({ on, settingsSeq: settingsSeq + 1, ...NOTHING });
}

/** What Settings read of the companion, or was answered: the map need not ask it for that. */
export function companionSaid(status: CompanionStatusVm): void {
  if (!status.enabled) {
    companionSwitched(false);
    return;
  }
  const { status: had, told } = companionStore.getState();
  statusAtMs = Date.now();
  const connected = status.connected && had?.connected !== true;
  companionStore.setState({ on: true, status, told: connected ? told + 1 : told });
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
  const { status: had, told, settingsSeq } = companionStore.getState();
  statusAtMs = Date.now();
  const connected = settings.status.connected && had?.connected !== true;
  companionStore.setState({
    on: true,
    status: settings.status,
    settings,
    settingsSeq: settingsSeq + 1,
    told: connected ? told + 1 : told,
  });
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
): Promise<CoreOutput<K>> {
  const asked = epoch;
  try {
    return await coreClient().call(operation, input);
  } catch (raw: unknown) {
    if (asked === epoch && isCoreError(raw) && raw.reason === "off") companionSwitched(false);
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

export async function readCompanionStatus(): Promise<void> {
  if (companionStore.getState().on !== true) return;
  const asked = epoch;
  try {
    const status = await ask("companion.status", {});
    if (asked !== epoch) return;
    statusAtMs = Date.now();
    if (status.enabled) companionStore.setState({ status });
    else companionSwitched(false);
  } catch (raw: unknown) {
    // What it said last stands.
    logFailure("companion.status")(raw);
  }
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
      last = await ask("companion.threads", {
        shelf,
        cursor: last.nextCursor,
        limit: Math.min(PAGE_MOST, wanted - rows.length),
        ...everywhere(shelf),
      });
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

const first = (shelf: Shelf, wanted: number) =>
  ask("companion.threads", {
    shelf,
    limit: Math.min(PAGE_MOST, wanted),
    ...everywhere(shelf),
  });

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
async function keepActive(page: Promise<ThreadsPageVm>, waited = false): Promise<string | null> {
  const asked = epoch;
  const take = () => {
    activeTurn += 1;
    return activeTurn;
  };
  const shownBefore = activeShown;
  const before = waited ? 0 : take();
  const answer = await page;
  const turn = waited ? take() : before;
  const overtaken =
    waited &&
    activeShown !== shownBefore &&
    answer.revision < (companionStore.getState().active?.revision ?? 0);
  const atMs = Date.now();
  const { shelf, wanted } = companionStore.getState();
  // A later answer may have come first.
  const current = () => asked === epoch && !overtaken && turn > activeShown;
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
    companionStore.setState({ active, ...archivedIn(active, "active") });
  }
  return failed;
}

const readActive = () => keepActive(first("active", PAGE_MOST));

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
    const { page, failed } = await gathered(await first(shelf, wanted), shelf, wanted, current);
    if (current()) {
      companionStore.setState({ other: { shelf, page, failed }, ...archivedIn(page, shelf) });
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

/**
 * What the companion is now: its switch and, while that is on, its own word and its conversations.
 * Whether there is a place at all follows from it. Asked while it is being read, it is one read.
 */
export function lookAtCompanion(): Promise<void> {
  if (looking === null) {
    const look = (async () => {
      if (await readSwitch()) await Promise.all([readCompanionStatus(), readAgain()]);
    })().finally(() => {
      if (looking === look) looking = null;
    });
    looking = look;
  }
  return looking;
}

// ── Waiting for changes ──────────────────────────────────────────────────────────────────────

/** The one wait at a time: whoever looks again while it goes on hears the same answer. */
let waiting: Promise<ThreadsPageVm> | null = null;

/**
 * Read the active shelf once it changed, or as it is when nothing did for a while; as it is at once where
 * there is none, or the last wait `failed`.
 */
function nextActive(failed: boolean): Promise<string | null> {
  const revision = companionStore.getState().active?.revision;
  if (revision === undefined || failed) return readActive();
  if (waiting === null) {
    const wait = ask("companion.next", {
      revision,
      shelf: "active",
      limit: PAGE_MOST,
      ...everywhere("active"),
    }).finally(() => {
      if (waiting === wait) waiting = null;
    });
    waiting = wait;
  }
  return keepActive(waiting, true);
}

/**
 * Follow the companion until the answer is called. One long poll at a time; the chosen shelf is read
 * again when the list moved, and the companion's own word when it is old or something failed.
 */
export function watchCompanion(): () => void {
  let watched = true;
  let wake = () => {};
  const rest = (ms: number) =>
    new Promise<void>((resolve) => {
      const timer = setTimeout(resolve, ms);
      wake = () => {
        clearTimeout(timer);
        resolve();
      };
    });
  const follow = async () => {
    let failures = 0;
    await looking;
    const follows = () => watched && companionStore.getState().on === true;
    if (follows() && Date.now() - statusAtMs > STATUS_EVERY_MS) void readCompanionStatus();
    while (follows()) {
      const before = companionStore.getState().active;
      let failed = false;
      try {
        await nextActive(failures > 0);
      } catch (raw: unknown) {
        // Switched off meanwhile: there is nothing to say of it, and nothing more to ask.
        if (companionStore.getState().on !== true) return;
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
      if (failed || turned || moved || Date.now() - statusAtMs > STATUS_EVERY_MS) {
        await readCompanionStatus();
      }
      if (!follows()) return;
      await rest(failed ? AGAIN_MS[Math.min(failures, AGAIN_MS.length) - 1] : BETWEEN_MS);
    }
  };
  void follow();
  return () => {
    watched = false;
    wake();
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
  companionSwitched(false);
  companionStore.setState({ on, settings: null, settingsSeq: 0, keepSeq: 0, told: 0 });
}
