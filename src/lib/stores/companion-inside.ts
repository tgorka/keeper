/**
 * Where a conversation opens, and what the shell says of the view it opens in (AA/AD-1, AA/AD-4): here,
 * in the view the shell lays over keeper's own page, or in the companion's separate window.
 *
 * {@link openCompanion} is the one way in, from the map, a row, the bar, a node or the pinned
 * conversation. A press may name the place, and the place named last is the next one's. "Here" is there
 * only in keeper's main window, which says so with {@link followCompanionInside}, and only where the
 * shell can make the view; anywhere else all stays as it was.
 *
 * Nothing here loads T3's page again: the view is made once, and going to the map only hides it.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { readCookies } from "@/components/ui/cookie-writer";
import { logFailure } from "@/lib/failure";
import { type CapabilitiesVm, companionOpen } from "@/lib/ipc/client";
import {
  type CompanionInsideVm,
  type CompanionTarget,
  companionInsideDetach,
  companionInsideOpen,
  companionInsidePlace,
  companionInsideState,
  listenCompanionInside,
  NO_VIEW,
} from "@/lib/ipc/companion-inside";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { capabilitiesStore, useCapabilitiesStore } from "@/lib/stores/capabilities";
import { foldFlagsCookie, persistFold, readFoldFlags } from "@/lib/stores/fold-cookie";
import { hiddenViews } from "@/lib/stores/hidden-views";
import {
  COMPANION_VIEW,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { syncErrorMessage } from "@/lib/stores/sync";

export { COMPANION_VIEW };

export type CompanionWhere = "here" | "window";

export const NOT_OPENED = "The conversation did not open.";

/** What this device keeps of the companion view: each `false` until the person did it. */
const KEPT = ["window", "folded", "pinnedFolded"] as const;
type Kept = Record<(typeof KEPT)[number], boolean>;
export const COMPANION_COOKIE = "keeper_companion_view";
const FRESH: Kept = { window: false, folded: false, pinnedFolded: false };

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
  peek: false,
} satisfies CompanionInsideStore;

export const companionInsideStore = createStore<CompanionInsideStore>()(() => START);

export function useCompanionInside<T>(select: (state: CompanionInsideStore) => T): T {
  return useStore(companionInsideStore, select);
}

const { getState, setState } = companionInsideStore;

function keep(change: Partial<Kept>): void {
  setState(change);
  const { window, folded, pinnedFolded } = getState();
  persistFold(foldFlagsCookie(COMPANION_COOKIE, KEPT, { window, folded, pinnedFolded }));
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

/** Where a press that names no place opens a conversation now. */
export const companionWhere = (): CompanionWhere =>
  opensHere() && !getState().window ? "here" : "window";

/** Whether the separate window was the last choice that came to something: what a refusal goes back to. */
let confirmed = false;
/** The presses on the separate window that are not answered yet. */
const asked = new Set<symbol>();

/** A press chose the view here: that stands for the next one, whatever is still on its way. */
function chooseHere(): void {
  asked.clear();
  confirmed = false;
  keep({ window: false });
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
  return stands && primaryViewStore.getState().view === COMPANION_VIEW;
};

/** The place a press may choose instead; `null` where there is only the separate window. */
export function useOtherPlace(): CompanionWhere | null {
  const here = useOpensHere();
  const window = useCompanionInside((s) => s.window);
  return !here ? null : window ? "here" : "window";
}

export const PLACE_WORDS: Record<CompanionWhere, string> = {
  here: "Open here",
  window: "Open in a separate window",
};

/** Whether `target` names somewhere to go; else the companion is shown as it was. */
const names = ({ threadId, prompt, workflowRunId }: CompanionTarget) =>
  threadId !== undefined || prompt !== undefined || workflowRunId !== undefined;

function show(): void {
  if (primaryViewStore.getState().view === COMPANION_VIEW) return;
  leaveKeepingDrafts(() => primaryViewStore.getState().setView(COMPANION_VIEW));
}

/** T3 keeps a draft it was given, and the person may have changed it: it is never written there twice. */
function withoutDraft(target: CompanionTarget | null): CompanionTarget | null {
  if (target === null) return null;
  const { prompt: _, ...rest } = target;
  return names(rest) ? rest : null;
}

let turn = 0;

async function goInside(target: CompanionTarget, enters: boolean): Promise<boolean> {
  turn += 1;
  const mine = turn;
  const named = names(target);
  const { last: before } = getState();
  setState({
    opening: target,
    refusal: null,
    enters: named && enters,
    ...(named ? { last: target } : {}),
  });
  // The list that covered the last one does not cover this.
  donePicking();
  // Only now: a view that comes up with nothing on its way asks for the companion as it was.
  show();
  try {
    const opened = await companionInsideOpen(target);
    if (mine === turn) {
      if (opened) setState({ opening: null, last: withoutDraft(getState().last) });
      else refuse(NOT_OPENED, before);
    }
    return opened;
  } catch (raw: unknown) {
    logFailure("companion.inside.open")(raw);
    if (mine === turn) refuse(syncErrorMessage(raw, NOT_OPENED), before);
    throw raw;
  }
}

/** Whoever asked says why. The slot keeps it only where no conversation is in it: a live one stays. */
function refuse(refusal: string, before: CompanionTarget | null): void {
  const { state, place } = getState().vm;
  const lives = state === "ready" && place === "inside";
  setState({ opening: null, enters: false, ...(lives ? { last: before } : { refusal }) });
}

export interface CompanionOpening {
  /** Else the place chosen last. */
  where?: CompanionWhere;
  /** `false` keeps the keyboard in keeper though the act names a conversation. */
  enters?: boolean;
}

/**
 * Open the companion at `target`. Answers whether it is open and rejects with why not, as
 * `companion_open` does; what is refused here stands in the view, too.
 */
export async function openCompanion(
  target: CompanionTarget = {},
  { where, enters = true }: CompanionOpening = {},
): Promise<boolean> {
  if (!opensHere()) return await companionOpen(target);
  if ((where ?? companionWhere()) === "window") {
    return where === undefined
      ? await companionOpen(target)
      : await chooseWindow(() => companionOpen(target));
  }
  if (where !== undefined) chooseHere();
  // Shown again as it was: the view stands there still, and nothing is loaded.
  const { state, place } = getState().vm;
  if (!names(target) && place === "inside" && (state === "starting" || state === "ready")) {
    show();
    return true;
  }
  return await goInside(target, enters);
}

/** Say nothing of a refusal: the view the person looks at says it already. */
export const inView = (opening: Promise<boolean>): void => void opening.catch(() => false);

/** The same conversation again, after the view failed or was refused. */
export function bringBack(): Promise<boolean> {
  const { vm, last, refusal } = getState();
  // What was refused never reached the view, and its draft goes along again. With nothing named the
  // shell goes back to the conversation that was there.
  if (vm.threadId === null || refusal !== null) return openCompanion(last ?? {}, { where: "here" });
  const { threadId, environmentId } = vm;
  return openCompanion(
    { threadId, ...(environmentId === null ? {} : { environmentId }) },
    { where: "here" },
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

const goBackTo = (view: PrimaryView | null): void => {
  const hidden = hiddenViews();
  const ways: (PrimaryView | null)[] = [view, RIVER_VIEW, "inbox"];
  const back = ways.find((one) => one !== null && !hidden.includes(one)) ?? "home";
  primaryViewStore.getState().setView(back);
};

/** To the map, which stands where it was left; the view is hidden and keeps its page. */
export const leaveToAtlas = (): void => goBackTo(RIVER_VIEW);

/** Put the companion away: back to the view the person came from. Its agents work on. */
export const shrinkCompanion = (): void => goBackTo(getState().cameFrom);

/** The companion again as it was, wherever its conversations open: the view says where that is. */
export const returnToCompanion = (): void => show();

/** One key for both ways (AA/AD-8): it answers nothing in the companion, as Escape would. */
export const toggleCompanion = (): void =>
  primaryViewStore.getState().view === COMPANION_VIEW ? shrinkCompanion() : show();

/** It stands somewhere out of sight, with its conversation and its draft. */
export const useShrunk = (): boolean =>
  useCompanionInside((s) => s.vm.state !== "none" && s.vm.place === "inside");

const held = new Set<string>();
let released: (() => void) | null = null;

/** A key that is still down goes on in whatever has the focus next: none is handed to an agent so. */
function followKeys(): () => void {
  // A repeat of a key that went down in the client has no release here.
  const down = ({ code, repeat }: KeyboardEvent) => {
    if (!repeat) held.add(code);
  };
  const done = () => {
    if (held.size > 0) return;
    released?.();
    released = null;
  };
  const up = ({ code }: KeyboardEvent) => {
    held.delete(code);
    done();
  };
  // The keys of a window that is left are let go elsewhere.
  const gone = () => {
    held.clear();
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
  };
}

/** Do `run` once no key is down, now if none is; what waited before it is dropped. */
export function onceReleased(run: () => void): void {
  released = null;
  if (held.size === 0) run();
  else released = run;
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

/** The keyboard is meant for keeper after all, or it went in. */
export const entered = (): void => {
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
  };
  const follow = async () => {
    const unlisten = await listenCompanionInside(hear, ({ back, shrink }) => {
      if (!live) return;
      if (!shrink) setState({ left: { back }, enters: false });
      else if (primaryViewStore.getState().view === COMPANION_VIEW) shrinkCompanion();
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
    if (getState().vm.state !== "none" && primaryViewStore.getState().view !== COMPANION_VIEW) {
      await companionInsidePlace({ x: 0, y: 0, width: 0, height: 0, shown: false });
    }
  };
  follow().catch(logFailure("companion.inside.follow"));
  const offKeys = followKeys();
  const offView = primaryViewStore.subscribe(({ view }, before) => {
    if (view === COMPANION_VIEW && before.view !== view) setState({ cameFrom: before.view });
    if (view !== COMPANION_VIEW && before.view === COMPANION_VIEW) donePicking();
  });
  return () => {
    live = false;
    offKeys();
    offView();
    off();
    setState({ main: false });
  };
}

/** Test-only: as a window that has heard nothing. */
export function resetCompanionInsideForTest(state: Partial<CompanionInsideStore> = {}): void {
  turn += 1;
  asked.clear();
  confirmed = state.window ?? false;
  setState({ ...START, ...state });
}
