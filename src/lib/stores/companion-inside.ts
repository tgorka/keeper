/**
 * Where a conversation opens, and what the shell says of the view it opens in (AA/AD-1, AA/AD-4): in the
 * view the shell lays over keeper's own page, which stands on the map's large stone (`stone`, D-122) or
 * in the whole of keeper's window (`here`), or in the companion's separate window.
 *
 * {@link openCompanion} is the one way in, from the map, a row, the bar, a node or the pinned
 * conversation. A press may name the place, and the place named last is the next one's; from the map
 * that is the stone, where it has the room. Inside keeper it opens only in the main window, which says
 * so with {@link followCompanionInside}, and only where the shell can make the view; anywhere else all
 * stays as it was.
 *
 * Nothing here loads T3's page again: the view is made once. Between the stone and the whole window it
 * is only laid elsewhere, and going to the map only hides it.
 */
import { useMemo } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { readCookies } from "@/components/ui/cookie-writer";
import { linuxChords, underDialog } from "@/lib/chord";
import { logFailure } from "@/lib/failure";
import { type CapabilitiesVm, companionOpen } from "@/lib/ipc/client";
import {
  type CompanionInsideRect,
  type CompanionInsideVm,
  type CompanionTarget,
  companionInsideDetach,
  companionInsideFocus,
  companionInsideOpen,
  companionInsidePlace,
  companionInsideState,
  listenCompanionInside,
  NO_VIEW,
} from "@/lib/ipc/companion-inside";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import {
  CONVERSATION_PLACE_ID,
  openOnRiver,
  requestedPlaceStore,
  withPlaceViewAction,
} from "@/lib/places/requested-place";
import { stoneRoom } from "@/lib/places/stone-room";
import { currentRiverState, riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, useCapabilitiesStore } from "@/lib/stores/capabilities";
import { companionStore } from "@/lib/stores/companion";
import { foldFlagsCookie, persistFold, readFoldFlags } from "@/lib/stores/fold-cookie";
import { hiddenViews } from "@/lib/stores/hidden-views";
import {
  COMPANION_VIEW,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
  usePrimaryView,
} from "@/lib/stores/primary-view";
import { syncErrorMessage } from "@/lib/stores/sync";

export { COMPANION_VIEW };

export type CompanionWhere = "stone" | "here" | "window";

export const NOT_OPENED = "The conversation did not open.";

/** What this device keeps of the companion view: each `false` until the person did it. */
const KEPT = ["window", "full", "folded", "pinnedFolded"] as const;
type Kept = Record<(typeof KEPT)[number], boolean>;
export const COMPANION_COOKIE = "keeper_companion_view";
const FRESH: Kept = { window: false, full: false, folded: false, pinnedFolded: false };

/** The map when it was measured last, and keeper's window then. */
interface MeasuredRiver {
  width: number;
  height: number;
  inWidth: number;
  inHeight: number;
}

export interface CompanionInsideStore extends Kept {
  /** This page is keeper's main window, and it listens. */
  main: boolean;
  vm: CompanionInsideVm;
  /** What was asked for and is not answered yet. */
  opening: CompanionTarget | null;
  /** Why the last one did not open, in a sentence. */
  refusal: string | null;
  /** Where the person last meant to go: what "Bring it back" goes to when the shell names nothing. */
  last: CompanionTarget | null;
  /** The keyboard goes into the view once it is on screen: the press named a conversation. */
  enters: boolean;
  /** How the person left the view last, with F6 or Shift+F6: another object each time. */
  left: { back: boolean } | null;
  /** Rises when the menu's entry asks for those who need the person. */
  needsAsked: number;
  /** The view of keeper's the person came from: shrinking goes back there. */
  cameFrom: PrimaryView | null;
  /** There the conversation stood on the stone, and it does so again. */
  fromStone: boolean;
  /** It stands on the map's stone now. */
  onStone: boolean;
  /** In which of the two it stood last: its flag brings it back there. */
  stood: "stone" | "here";
  /** `null` until the map was drawn once: whether there is a stone for it nobody knows before. */
  river: MeasuredRiver | null;
  /** The list stands over the view, in a window too narrow for both; nothing of that is kept. */
  peek: boolean;
}

const START = {
  ...FRESH,
  main: false,
  vm: NO_VIEW,
  opening: null,
  refusal: null,
  last: null,
  enters: false,
  left: null,
  needsAsked: 0,
  cameFrom: null,
  fromStone: false,
  onStone: false,
  stood: "here",
  river: null,
  peek: false,
} satisfies CompanionInsideStore;

export const companionInsideStore = createStore<CompanionInsideStore>()(() => START);

export function useCompanionInside<T>(select: (state: CompanionInsideStore) => T): T {
  return useStore(companionInsideStore, select);
}

const { getState, setState } = companionInsideStore;

function keep(change: Partial<Kept>): void {
  setState(change);
  const { window, full, folded, pinnedFolded } = getState();
  persistFold(foldFlagsCookie(COMPANION_COOKIE, KEPT, { window, full, folded, pinnedFolded }));
}

/** The fold the person chose is remembered; in a window without the room for both, only for now. */
export const foldCompanion = (folded: boolean, narrow = false) =>
  narrow ? setState({ peek: !folded }) : keep({ folded });
export const foldPinned = (pinnedFolded: boolean) => keep({ pinnedFolded });

/** The shell answers `companionInside` where the view can be made. */
export const canBeMade = (capabilities: CapabilitiesVm) => capabilities.companionInside;

/** Whether a conversation can open in this window. */
export const opensHere = (): boolean =>
  getState().main && canBeMade(capabilitiesStore.getState().capabilities);

export function useOpensHere(): boolean {
  const made = useCapabilitiesStore((s) => canBeMade(s.capabilities));
  return useCompanionInside((s) => s.main) && made;
}

/** How large the map is now, said by its feed while it is drawn; it is remembered when it is not. */
export const riverMeasured = ({ width, height }: { width: number; height: number }): void =>
  setState({ river: { width, height, inWidth: innerWidth, inHeight: innerHeight } });

/** Whether the map has the room for a conversation on its stone, by what keeper's window became since. */
function stoneFits({ river }: Pick<CompanionInsideStore, "river">): boolean {
  if (river === null || hiddenViews().includes(RIVER_VIEW)) return false;
  const width = river.width + innerWidth - river.inWidth;
  const height = river.height + innerHeight - river.inHeight;
  return stoneRoom({ width, height }) !== null;
}

type Forms = Pick<CompanionInsideStore, "window" | "full" | "river">;

/** From the map the stone, until the person chose the whole window; from anywhere else that. */
const insideForm = (state: Forms, view: PrimaryView): "stone" | "here" =>
  view === RIVER_VIEW && !state.full && stoneFits(state) ? "stone" : "here";

/** Where a press that names no place opens a conversation now. */
export const companionWhere = (): CompanionWhere =>
  opensHere() && !getState().window
    ? insideForm(getState(), primaryViewStore.getState().view)
    : "window";

/** Whether the separate window was the last choice that came to something: what a refusal goes back to. */
let confirmed = false;
/** The presses on the separate window that are not answered yet. */
const asked = new Set<symbol>();

/** It stands on the stone and nothing of keeper's over it: under a view (D-123) its face stays, and nobody is at it. */
const stoneInSight = (): boolean =>
  getState().onStone && primaryViewStore.getState().view === RIVER_VIEW;

/** Where in keeper the conversation is on the screen now. */
export const standsNow = (): "stone" | "here" => (stoneInSight() ? "stone" : "here");

/**
 * A press chose the view inside keeper: that stands for the next one, whatever is still on its way. So does
 * which of its two places it named, when that is another than the one the person looks at.
 */
function chooseInside(where: "stone" | "here", conversation: boolean): void {
  asked.clear();
  confirmed = false;
  const { view } = primaryViewStore.getState();
  const there = where === "stone" ? stoneInSight() : view === COMPANION_VIEW;
  keep({ window: false, ...(conversation && !there ? { full: where === "here" } : {}) });
}

/**
 * A press chose the separate window, which `open` opens. It counts from the press on: the shell may have
 * to stop the view here first, and what is here must not ask for the conversation back meanwhile. It is
 * kept for the next press only once a window opened. When every press was refused the last confirmed
 * choice counts again, not what stood at the press: that may be another one's that came to nothing.
 */
export async function chooseWindow(open: () => Promise<boolean>): Promise<boolean> {
  if (!opensHere()) return await open();
  const mine = Symbol("press");
  asked.add(mine);
  setState({ window: true });
  let opened = false;
  try {
    opened = await open();
    // What was refused here before is over: the person went on elsewhere.
    if (opened) setState({ refusal: null });
    return opened;
  } finally {
    // Gone already, it was overruled by a press that chose here.
    if (asked.delete(mine)) {
      confirmed ||= opened;
      if (asked.size === 0) keep({ window: confirmed });
    }
  }
}

/**
 * Whether the person is in the client, for all this page can tell: the focus of a native view is none of
 * the page's. Whoever would interrupt somebody typing waits then, too.
 */
export const inClient = (): boolean => {
  const { state, place } = getState().vm;
  const stands = place === "inside" && (state === "ready" || state === "starting");
  const { view } = primaryViewStore.getState();
  return stands && (view === COMPANION_VIEW || stoneInSight());
};

const NO_PLACES: readonly CompanionWhere[] = [];

/** The places a press does not take, the likeliest first; `at` is what it takes. */
const othersThan = (at: CompanionWhere, state: Forms): readonly CompanionWhere[] => {
  const inside: CompanionWhere[] = stoneFits(state) ? ["stone", "here"] : ["here"];
  // From the stone the whole window is one key away, and the separate window is not.
  const all: CompanionWhere[] = at === "stone" ? ["window", ...inside] : [...inside, "window"];
  return all.filter((one) => one !== at);
};

/** As {@link useOtherPlaces}, for a menu that is made at its press. */
export const otherPlaces = (at: CompanionWhere = companionWhere()): readonly CompanionWhere[] =>
  opensHere() ? othersThan(at, getState()) : NO_PLACES;

/** The places a press may choose instead; none where there is only the separate window. */
export function useOtherPlaces(): readonly CompanionWhere[] {
  const here = useOpensHere();
  const view = usePrimaryView();
  const window = useCompanionInside((s) => s.window);
  const full = useCompanionInside((s) => s.full);
  const river = useCompanionInside((s) => s.river);
  return useMemo(() => {
    const state = { window, full, river };
    return here ? othersThan(window ? "window" : insideForm(state, view), state) : NO_PLACES;
  }, [here, view, window, full, river]);
}

export const PLACE_WORDS: Record<CompanionWhere, string> = {
  stone: "Open on the stone",
  here: "Open in full screen",
  window: "Open in a separate window",
};

/** Whether `target` names somewhere to go; else the companion is shown as it was. */
const names = ({ threadId, prompt, workflowRunId }: CompanionTarget) =>
  threadId !== undefined || prompt !== undefined || workflowRunId !== undefined;

function show(actionId?: number): void {
  if (primaryViewStore.getState().view === COMPANION_VIEW) return;
  withPlaceViewAction(actionId, () =>
    leaveKeepingDrafts(() => primaryViewStore.getState().setView(COMPANION_VIEW)),
  );
}

/**
 * The request a map was opened with, which stands again where it was left first: what that visit kept of the
 * stone is then not what the person wants there now. A map that is on screen forgets it by itself.
 */
let anew: number | null = null;

/** Whether the stone stands for a press, and not for a step back: asked once, as it comes to stand. */
export function stoneAnew(): boolean {
  const now = anew !== null && anew === requestedPlaceStore.getState().seq;
  anew = null;
  return now;
}

function toStone(actionId?: number): void {
  // Under a view of keeper's it stands there still, and nothing comes to stand.
  const opens = primaryViewStore.getState().view !== RIVER_VIEW && !getState().onStone;
  anew = opens ? requestedPlaceStore.getState().seq + 1 : null;
  if (openOnRiver(CONVERSATION_PLACE_ID, { actionId })) return;
  anew = null;
  show(actionId);
}

const goTo = (where: "stone" | "here", actionId?: number): void =>
  where === "stone" ? toStone(actionId) : show(actionId);

type SayPlace = (place: CompanionInsideRect) => Promise<void>;

export interface TurnQueue {
  (place: CompanionInsideRect): void;
  /** Do `run` once every place is said, now if none is on its way; what waited before it is dropped. */
  after(run: () => void): void;
  /** Drop any pending item and detach in-flight continuation (test cleanup). */
  reset(): void;
}

/** One answer at a time and the newest place last: a late "shown" would leave the view over the map. */
export function inTurn(say: SayPlace): TurnQueue {
  let next: CompanionInsideRect | null = null;
  let waits: (() => void) | null = null;
  let saying = false;
  let generation = 0;
  const run = async (mine: number) => {
    saying = true;
    while (next !== null && mine === generation) {
      const place = next;
      next = null;
      try {
        await say(place);
      } catch (raw: unknown) {
        if (mine === generation) logFailure("companion.inside.place")(raw);
      }
    }
    if (mine !== generation) return;
    saying = false;
    const due = waits;
    waits = null;
    due?.();
  };
  const enqueue = ((place: CompanionInsideRect) => {
    next = place;
    if (!saying) void run(generation);
  }) as TurnQueue;
  enqueue.after = (run) => {
    waits = null;
    if (saying) waits = run;
    else run();
  };
  enqueue.reset = () => {
    generation += 1;
    next = null;
    waits = null;
    saying = false;
  };
  return enqueue;
}

const ZERO_PLACE: CompanionInsideRect = { x: 0, y: 0, width: 0, height: 0, shown: false };

const places = inTurn(companionInsidePlace);
/** Whether the client is to be seen by the newest place there is, said or on its way. */
let toBeSeen = false;
/** The keyboard was asked for in the client: what had it in keeper's page then, and whether a question stood there. */
interface Asked {
  from: Element | null;
  question: boolean;
}
let wantsIn: Asked | null = null;

/**
 * The one serialized line to the shell, whichever slot or view switch speaks. Marked pure, and `places` read only when it is asked:
 * the browser extension's page reaches this module through the map, uses none of it, and may not carry the shell's command path.
 */
export const placeInside: TurnQueue = /* @__PURE__ */ Object.assign(
  (place: CompanionInsideRect) => {
    // It goes away again before the keyboard was there, and nobody waits for it any more.
    if (toBeSeen && !place.shown) wantsIn = null;
    toBeSeen = place.shown;
    places(place);
    enterOnceSeen();
  },
  {
    after: (run: () => void) => places.after(run),
    reset: () => {
      toBeSeen = false;
      wantsIn = null;
      places.reset();
    },
  },
);

/** What keeper itself gives the focus to as the client comes: its bar in the whole window, its name on the stone. */
const BESIDE_IT = '[data-whole], [data-place-stone="conversation"]';
const WRITTEN_IN = "input, textarea, select, [contenteditable]:not([contenteditable='false'])";

/** Whether the person is somewhere else by now: at a key, before a question, or at something the client has nothing to do with. */
const wentOn = ({ from, question }: Asked): boolean => {
  // No key was down when this got its turn: one that is was pressed since.
  if (held.size > 0 || (!question && underDialog())) return true;
  const { activeElement: now, body } = document;
  if (now === null || now === body || now === from) return false;
  return now.matches(WRITTEN_IN) || now.closest(BESIDE_IT) === null;
};

function enterOnceSeen(): void {
  if (wantsIn === null || !toBeSeen) return;
  onceReleased(() =>
    places.after(() => {
      const asked = wantsIn;
      // Asked for since the client went away again, it has its turn once that is back.
      if (asked === null || !toBeSeen) return;
      wantsIn = null;
      if (wentOn(asked)) return;
      void companionInsideFocus().catch(logFailure("companion.inside.focus"));
    }),
  );
}

/**
 * The keyboard goes into the client; no other way leads there. The shell forgets this while it has the client hidden, so it is asked for
 * in the line its places are said in, once the last of them shows it and no key is down. Until then it is kept, the newest alone, and
 * given up where the person went on in keeper or the client went away again.
 */
export function enterInside(): void {
  wantsIn = { from: document.activeElement, question: underDialog() };
  enterOnceSeen();
}

const hiddenListeners = new Set<() => void>();

/** Hear out-of-band hides so a mounted slot invalidates its cached `last` placement. */
export function onInsideHidden(listener: () => void): () => void {
  hiddenListeners.add(listener);
  return () => hiddenListeners.delete(listener);
}

function hideOutOfBand(): void {
  placeInside(ZERO_PLACE);
  for (const listener of hiddenListeners) listener();
}

/** Whether a keeper surface currently hosts the inside view on screen. */
const standsVisible = (): boolean =>
  primaryViewStore.getState().view === COMPANION_VIEW || stoneInSight();

/** Defensively hide the native inside view whenever no keeper surface hosts it. */
function hideIfNotStanding(): void {
  if (!getState().main || standsVisible()) return;
  const { vm, opening } = getState();
  if (opening === null && (vm.state === "none" || vm.place !== "inside")) return;
  hideOutOfBand();
}

/** The conversation came to stand on the stone; the answer says that it stands there no more. */
export function standOnStone(): () => void {
  setState({ onStone: true, stood: "stone" });
  return () => {
    setState({ onStone: false });
    hideIfNotStanding();
  };
}

/** T3 keeps a draft it was given, and the person may have changed it: it is never written there twice. */
function withoutDraft(target: CompanionTarget | null): CompanionTarget | null {
  if (target === null) return null;
  const { prompt: _, ...rest } = target;
  return names(rest) ? rest : null;
}

const ALLOWED_CODE_ONLY_CODES = new Set([
  "UNAVAILABLE",
  "REFUSED",
  "INVALID_ARGUMENT",
  "NOT_FOUND",
  "PERMISSION_DENIED",
  "TIMEOUT",
  "CONFLICT",
  "INTERNAL",
  "unsupported",
]);

const ALLOWED_CODE_ONLY_REASONS = new Set([
  "unavailable",
  "off",
  "no_cli",
  "not_running",
  "not_yours",
  "wrong_version",
  "not_connected",
  "revoked",
  "no_consent",
  "readers_changed",
  "zone_not_kept",
  "disk",
  "asleep",
  "busy",
  "timeout",
  "peer_unreachable",
  "about_node_unavailable",
  "about_timeout",
  "neighbours_busy",
]);

const CODE_ONLY_REFUSAL: Readonly<Record<string, string>> = {
  off: "Companion is switched off on this device.",
  unavailable: "Companion is not available right now.",
  no_cli: "Companion is not available right now.",
  not_running: "Companion is not running on this device.",
  not_yours: "Companion is not available right now.",
  wrong_version: "Companion is not available right now.",
  not_connected: "Keeper is not connected to Companion.",
  revoked: "Companion access was revoked. Connect again in Settings.",
};

function sanitizeCodeOnlyError(raw: unknown): {
  logError: Error;
  refusal: string;
  thrown: { code: string; reason?: string; message: string; retryable: boolean };
} {
  const record = typeof raw === "object" && raw !== null ? (raw as Record<string, unknown>) : null;
  const code =
    record !== null && typeof record.code === "string" && ALLOWED_CODE_ONLY_CODES.has(record.code)
      ? record.code
      : "open_refused";
  const reason =
    record !== null &&
    typeof record.reason === "string" &&
    ALLOWED_CODE_ONLY_REASONS.has(record.reason)
      ? record.reason
      : undefined;
  const logError = new Error(reason === undefined ? code : `${code}/${reason}`);
  logError.stack = undefined;
  const refusal = (reason !== undefined ? CODE_ONLY_REFUSAL[reason] : undefined) ?? NOT_OPENED;
  const retryable = record !== null && record.retryable === true;
  return {
    logError,
    refusal,
    thrown: {
      code,
      ...(reason === undefined ? {} : { reason }),
      message: refusal,
      retryable,
    },
  };
}

let turn = 0;
let activeOneShot: { turn: number; actionId: number | null } | null = null;

/**
 * Discard an in-flight one-shot Ask draft on watchdog expiry, failure, or companion disconnect:
 * advances the store turn fence so late native responses are ignored and clears pending opening
 * state without affecting unrelated draft workflows or newer Ask actions.
 */
export function discardPendingCompanionDraft(actionId?: number): void {
  if (activeOneShot === null) return;
  if (actionId !== undefined && activeOneShot.actionId !== actionId) return;
  turn += 1;
  activeOneShot = null;
  // One-shot Ask drafts are never inserted into `last`, so never strip an unrelated draft in `last`.
  setState({ opening: null, enters: false });
}

interface GoInsideOptions {
  oneShotDraft?: boolean;
  aboutRow?: boolean;
  actionId?: number;
  isCurrent?: () => boolean;
}

/** `where` is `null` where the view is on the screen already. */
async function goInside(
  target: CompanionTarget,
  enters: boolean,
  where: "stone" | "here" | null,
  { oneShotDraft = false, aboutRow = false, actionId, isCurrent }: GoInsideOptions = {},
): Promise<boolean> {
  if (isCurrent?.() === false) return false;
  const codeOnly = oneShotDraft || aboutRow;
  turn += 1;
  const mine = turn;
  activeOneShot = oneShotDraft ? { turn: mine, actionId: actionId ?? null } : null;
  const named = names(target);
  const { last: before } = getState();
  setState({
    opening: target,
    refusal: null,
    enters: named && enters,
    ...(named && !oneShotDraft ? { last: target } : {}),
  });
  // The list that covered the last one does not cover this.
  donePicking();
  // Only now: a view that comes up with nothing on its way asks for the companion as it was.
  if (where !== null) goTo(where, actionId);
  try {
    const opened = await companionInsideOpen(target);
    if (mine === turn) {
      if (activeOneShot?.turn === mine) activeOneShot = null;
      if (opened) {
        setState({
          opening: null,
          ...(oneShotDraft ? {} : { last: withoutDraft(getState().last) }),
        });
      } else {
        refuse(NOT_OPENED, before, oneShotDraft);
      }
    }
    return opened;
  } catch (raw: unknown) {
    if (codeOnly) {
      const safe = sanitizeCodeOnlyError(raw);
      logFailure("companion.inside.open")(safe.logError);
      if (mine === turn) {
        if (activeOneShot?.turn === mine) activeOneShot = null;
        refuse(safe.refusal, before, oneShotDraft);
      }
      throw safe.thrown;
    }
    logFailure("companion.inside.open")(raw);
    if (mine === turn) {
      if (activeOneShot?.turn === mine) activeOneShot = null;
      refuse(syncErrorMessage(raw, NOT_OPENED), before, oneShotDraft);
    }
    throw raw;
  }
}

/** Whoever asked says why. The slot keeps it only where no conversation is in it: a live one stays. */
function refuse(
  refusal: string,
  before: CompanionTarget | null,
  preserveLastOnEmpty = false,
): void {
  const { state, place } = getState().vm;
  const lives = state === "ready" && place === "inside";
  setState({
    opening: null,
    enters: false,
    ...(lives ? { last: before } : preserveLastOnEmpty ? { refusal, last: before } : { refusal }),
  });
}

export interface CompanionOpening {
  /** Else the place chosen last. */
  where?: CompanionWhere;
  /** `false` keeps the keyboard in keeper though the act names a conversation. */
  enters?: boolean;
  /**
   * `true` for one-shot Ask-about-node drafts: never stored in `last` (excluded from `bringBack`,
   * `detachCompanion`, and history replay), discarded by `actionId` on failure/timeout/disconnect,
   * and logged with allowlisted codes only.
   */
  oneShotDraft?: boolean;
  /** `true` for opening a verified live row from "Conversations about this" (code-only logging). */
  aboutRow?: boolean;
  /** Monotonic action id scoping a single one-shot Ask attempt. */
  actionId?: number;
  /** Checked immediately before invoking native IPC; returning `false` aborts without IPC or store turn. */
  isCurrent?: () => boolean;
}

async function openSeparateWindow(
  target: CompanionTarget,
  codeOnly: boolean,
  isCurrent?: () => boolean,
): Promise<boolean> {
  if (isCurrent?.() === false) return false;
  try {
    return await companionOpen(target);
  } catch (raw: unknown) {
    if (codeOnly) {
      const safe = sanitizeCodeOnlyError(raw);
      logFailure("companion.window.open")(safe.logError);
      throw safe.thrown;
    }
    throw raw;
  }
}

/**
 * Open the companion at `target`. Answers whether it is open and rejects with why not, as
 * `companion_open` does; what is refused here stands in the view, too.
 */
export async function openCompanion(
  target: CompanionTarget = {},
  {
    where,
    enters = true,
    oneShotDraft = false,
    aboutRow = false,
    actionId,
    isCurrent,
  }: CompanionOpening = {},
): Promise<boolean> {
  if (isCurrent?.() === false) return false;
  const codeOnly = oneShotDraft || aboutRow;
  if (!opensHere()) return await openSeparateWindow(target, codeOnly, isCurrent);
  // The companion itself, with its list, is the whole window's; the stone is for a conversation.
  const by = companionWhere();
  const at = where ?? (by === "stone" && !names(target) ? "here" : by);
  if (at === "window") {
    return where === undefined
      ? await openSeparateWindow(target, codeOnly, isCurrent)
      : await chooseWindow(() => openSeparateWindow(target, codeOnly, isCurrent));
  }
  if (where !== undefined) chooseInside(at, names(target));
  // Shown again as it was: the view stands there still, and nothing is loaded.
  const { state, place } = getState().vm;
  if (!names(target) && place === "inside" && (state === "starting" || state === "ready")) {
    goTo(at, actionId);
    return true;
  }
  return await goInside(target, enters, at, { oneShotDraft, aboutRow, actionId, isCurrent });
}

/** A step back to a stone brings the conversation that stood on it: asked for once, and no draft with it. */
export const standAgain = (target: CompanionTarget): Promise<boolean> =>
  goInside(target, false, null);

/** Say nothing of a refusal: the view the person looks at says it already. */
export const inView = (opening: Promise<boolean>): void => void opening.catch(() => false);

/** The same conversation again, after the view failed or was refused. */
export function bringBack(): Promise<boolean> {
  const { vm, last, refusal } = getState();
  // What was refused never reached the view, and its draft goes along again. With nothing named the
  // shell goes back to the conversation that was there.
  const where = standsNow();
  if (vm.threadId === null || refusal !== null) return openCompanion(last ?? {}, { where });
  const { threadId, environmentId } = vm;
  return openCompanion(
    { threadId, ...(environmentId === null ? {} : { environmentId }) },
    { where },
  );
}

/**
 * The same conversation in a window of its own. The person chose it, so the next one opens there too: once
 * it did, for a press on a row would else take the live conversation out of keeper.
 */
export async function detachCompanion(): Promise<boolean> {
  const { vm, last } = getState();
  return await chooseWindow(() =>
    vm.state === "none" ? companionOpen(last ?? {}) : companionInsideDetach(),
  );
}

/** The River has left the registry, or this device's home hides it. One that failed says so in its own place, and what leads on. */
const riverGone = (): boolean =>
  currentRiverState() === "not-here" && !riverFailureStore.getState().failed;

const wayBackTo = (view: PrimaryView | null): PrimaryView => {
  const hidden = hiddenViews();
  const ways: (PrimaryView | null)[] = [view, RIVER_VIEW, "inbox"];
  const leads = (one: PrimaryView | null): one is PrimaryView =>
    one !== null && !hidden.includes(one) && !(one === RIVER_VIEW && riverGone());
  return ways.find(leads) ?? "home";
};

const goBackTo = (view: PrimaryView | null): void =>
  primaryViewStore.getState().setView(wayBackTo(view));

/** Where `Shrink` leads out of the whole window. */
export const shrinksTo = ({
  cameFrom,
  fromStone,
}: Pick<CompanionInsideStore, "cameFrom" | "fromStone">): PrimaryView | "stone" =>
  fromStone && !riverGone() ? "stone" : wayBackTo(cameFrom);

/**
 * The person went to the map and to nothing on it (`ground.tsx`): where the conversation's stone lies there, that is where it stands
 * now, and its flag brings it back there. The stone is mounted under every view, so it does not come to stand anew; and whoever goes on
 * to a flag or a node passes the map too, with that stone still on it.
 */
export function stoneInSightAgain(): void {
  if (getState().onStone) setState({ stood: "stone" });
}

/** To the map, which stands where it was left; the view is hidden and keeps its page. */
export const leaveToAtlas = (): void => goBackTo(RIVER_VIEW);

/**
 * Out of the whole window, back to exactly where the person came from: the stone, or the view they were in.
 * `inside`: the keyboard is in the client, and stays there where the client does.
 */
export function shrinkCompanion(inside = false): void {
  const state = getState();
  if (shrinksTo(state) !== "stone") {
    goBackTo(state.cameFrom);
    return;
  }
  keep({ full: false });
  setState({ enters: inside });
  toStone();
  stoneInSightAgain();
}

/** The companion in the whole window as it was, wherever its conversations open: the view says where that is. */
export const showCompanion = (): void => show();

/** From the stone to the whole window: the next press on the map opens there, until they go back. */
export function fillWindow(inside = false): void {
  if (stoneInSight()) {
    keep({ full: true });
    setState({ enters: inside });
  }
  show();
}

/** What its flag does: the conversation put away stands again where it stood last. */
export const returnToCompanion = (): void => {
  const state = getState();
  goTo(state.stood === "stone" && stoneFits(state) ? "stone" : "here");
};

/** One key for both ways (AA/AD-8): it answers nothing in the companion, as Escape would. */
export const toggleCompanion = (inside = false): void =>
  primaryViewStore.getState().view === COMPANION_VIEW
    ? shrinkCompanion(inside)
    : fillWindow(inside);

/** It stands somewhere out of sight, with its conversation and its draft. */
export const useShrunk = (): boolean => {
  const onMap = usePrimaryView() === RIVER_VIEW;
  return useCompanionInside(
    (s) => s.vm.state !== "none" && s.vm.place === "inside" && !(s.onStone && onMap),
  );
};

const held = new Set<string>();
let released: (() => void) | null = null;
/** Cancellable waiters fired only on real key release (never on window blur). */
const releaseWaiters = new Set<() => void>();
/** The focus on its way back to a control of keeper's: apart, for it takes no place from the client's. */
let refocused: HTMLElement | null = null;

const refocus = (to: HTMLElement): void => {
  const { activeElement: now } = document;
  const nowhere = now === null || now === document.body;
  if (nowhere && to.isConnected) to.focus({ preventScroll: true });
};

/**
 * A key that is still down goes on in whatever has the focus next: none is handed to an agent so. keeper's
 * main window knows the keys that are down from now on, until the answer is called, on every system.
 */
export function followKeys(): () => void {
  /** Non-modifiers that went down while Command was: a Mac says nothing of their release. */
  const withCommand = new Set<string>();
  const isModifier = (code: string) =>
    code.startsWith("Meta") ||
    code.startsWith("Shift") ||
    code.startsWith("Control") ||
    code.startsWith("Alt");
  // A repeat of a key that went down in the client has no release here, and Caps Lock has one on a Mac
  // only when it is switched off.
  const down = ({ code, repeat, metaKey }: KeyboardEvent) => {
    if (repeat || code === "CapsLock") return;
    held.add(code);
    if (metaKey && !isModifier(code)) withCommand.add(code);
  };
  const done = () => {
    if (held.size > 0) return;
    const [to, run] = [refocused, released];
    const waiters = [...releaseWaiters];
    refocused = null;
    released = null;
    releaseWaiters.clear();
    if (to !== null) refocus(to);
    run?.();
    for (const waiter of waiters) waiter();
  };
  const up = ({ code }: KeyboardEvent) => {
    held.delete(code);
    withCommand.delete(code);
    const metaStillHeld = held.has("MetaLeft") || held.has("MetaRight");
    if (code.startsWith("Meta") && !metaStillHeld && !linuxChords()) {
      for (const one of withCommand) held.delete(one);
      withCommand.clear();
    }
    done();
  };
  // The keys of a window that is left are let go elsewhere. Cancellable keyboard-open waiters are
  // dropped on blur so leaving keeper never dispatches a deferred open.
  const gone = () => {
    releaseWaiters.clear();
    held.clear();
    withCommand.clear();
    done();
  };
  window.addEventListener("keydown", down, true);
  window.addEventListener("keyup", up, true);
  window.addEventListener("blur", gone);
  return () => {
    window.removeEventListener("keydown", down, true);
    window.removeEventListener("keyup", up, true);
    window.removeEventListener("blur", gone);
    held.clear();
    released = null;
    releaseWaiters.clear();
    refocused = null;
  };
}

/** Whether any tracked key is currently held down in the main window. */
export const hasHeldKeys = (): boolean => held.size > 0;

/** Do `run` once no key is down, now if none is; what waited before it is dropped. */
export function onceReleased(run: () => void): void {
  released = null;
  if (held.size === 0) run();
  else released = run;
}

/**
 * Queue `run` to execute once all held keys are released via `keyup`, or immediately if no key is
 * held. Returns a cancel function. Window blur cancels queued waiters instead of running them.
 */
export function afterKeysReleased(run: () => void): () => void {
  if (held.size === 0) {
    run();
    return () => {};
  }
  let active = true;
  const entry = () => {
    if (!active) return;
    active = false;
    run();
  };
  releaseWaiters.add(entry);
  return () => {
    active = false;
    releaseWaiters.delete(entry);
  };
}

/**
 * The focus goes back to `to` once no key is down, now if none is: the key that closed what stood over it
 * would go on in it, press it at each repeat, and it may be what answers an agent. Not where the focus went
 * somewhere else meanwhile.
 */
export function refocusOnceReleased(to: HTMLElement): void {
  refocused = null;
  if (held.size === 0) refocus(to);
  else refocused = to;
}

/** What has the focus, or gets it back once no key is down: where the next dialog leads back to. */
export function focusedNow(): HTMLElement | null {
  const { activeElement: now } = document;
  return now instanceof HTMLElement && now !== document.body ? now : refocused;
}

/**
 * Below this T3 would have less than 980 px beside the list, and lay its files over the conversation: the
 * list is away, and stands over the view only while it is picked from (design.md, size rules).
 */
export const NARROW = "(max-width: 1315px)";

/** The list that stood over the view goes away: something was chosen in it. */
export const donePicking = (): void => setState({ peek: false });

export const askForNeeds = (): void =>
  setState(({ needsAsked }) => ({ needsAsked: needsAsked + 1 }));

/** The keyboard is meant for keeper after all, or it is on its way in. */
export const entered = (): void => {
  wantsIn = null;
  if (getState().enters) setState({ enters: false });
};

/**
 * keeper's main window hears the view from now on, until the answer is called. Until this page shows it,
 * a view left by a page that was loaded again is hidden: it would lie over whatever is drawn there.
 */
export function followCompanionInside(): () => void {
  let live = true;
  let heard = false;
  let off = () => {};
  const kept = readFoldFlags(readCookies(), COMPANION_COOKIE, KEPT, FRESH);
  confirmed = kept.window;
  setState({ main: true, ...kept });
  const hear = (vm: CompanionInsideVm) => {
    if (!live) return;
    heard = true;
    setState({ vm });
    if (vm.state !== "none" && vm.place === "inside" && !standsVisible()) {
      hideOutOfBand();
    }
  };
  const follow = async () => {
    const unlisten = await listenCompanionInside(hear, ({ back, shrink }) => {
      if (!live) return;
      if (!shrink) {
        entered();
        setState({ left: { back } });
      } else if (standsVisible()) {
        toggleCompanion(true);
      }
    });
    if (!live) {
      unlisten();
      return;
    }
    off = unlisten;
    const vm = await companionInsideState();
    if (!live) return;
    // What was heard meanwhile is newer.
    if (!heard) setState({ vm });
    const current = getState().vm;
    if (current.state !== "none" && current.place === "inside" && !standsVisible()) {
      hideOutOfBand();
    }
  };
  follow().catch(logFailure("companion.inside.follow"));
  const offView = primaryViewStore.subscribe(({ view }, before) => {
    if (view === COMPANION_VIEW && before.view !== view) {
      const fromStone = before.view === RIVER_VIEW && getState().onStone;
      setState({ cameFrom: before.view, fromStone, stood: "here" });
    }
    if (view !== COMPANION_VIEW && before.view === COMPANION_VIEW) donePicking();
    if (view !== before.view) hideIfNotStanding();
  });
  const offCompanion = companionStore.subscribe(({ on, status }) => {
    if (
      on === false ||
      (status !== null && (!status.enabled || !status.connected || !status.available))
    ) {
      discardPendingCompanionDraft();
    }
  });
  return () => {
    live = false;
    offCompanion();
    offView();
    off();
    setState({ main: false });
  };
}

/** Test-only: as a window that has heard nothing. */
export function resetCompanionInsideForTest(state: Partial<CompanionInsideStore> = {}): void {
  turn += 1;
  activeOneShot = null;
  anew = null;
  asked.clear();
  releaseWaiters.clear();
  hiddenListeners.clear();
  placeInside.reset();
  confirmed = state.window ?? false;
  setState({ ...START, ...state });
}
