/**
 * Lazy pressed handoff runner for Ask about this and Inspector saved/live
 * "Conversations about this" activation (story 3.4).
 *
 * Holds full target resolution & validation (`ask-target.ts`), stone/file action builders,
 * Linux `Alt+A` dispatch, held-key queueing, single-flight watchdog & fixed refusals
 * (`ask-about.ts`), action-scoped open-file leave-guard approval, and Ask-from-Inspector return
 * token.
 */
import { MessageCirclePlus } from "lucide-react";
import type { ReactNode } from "react";
import { underDialog } from "@/lib/chord";
import type { CoreClient } from "@/lib/core";
import type {
  GraphRiverNodeVm,
  GraphRiverStoneVm,
  GraphViewNodeOutput,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { leafKey } from "@/lib/leaf-key";
import { nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import { givesFocusBack } from "@/lib/places/question-focus";
import { currentPlaceViewActionId } from "@/lib/places/requested-place";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { askAbout } from "./ask-about";
import {
  askAboutHint,
  canAskAbout,
  claimAskToken,
  nextAskActionId,
  releaseAskToken,
} from "./ask-gate";
import {
  type AskNodeResolution,
  type AskNodeTarget,
  hasDuplicateDomain,
  resolveAtlasNode,
  resolveInspectorTarget,
  resolveOpenFileTarget,
  resolveRiverFocusTarget,
  sameAskTarget,
  validateAskTarget,
} from "./ask-target";
import {
  ALL_DRIVES,
  type Atlas,
  type AtlasFrame,
  driveKey,
  type FinderHit,
  isGone,
  type Place,
  type SearchHit,
} from "./atlas";
import type { FileDoor, OpenFileState, OpenLeaf } from "./open-file/use-open-file";
import type { FileOpenMode } from "./open-file-mode";
import type { PlaceVm } from "./places/contract";
import { isAskAboutKey, isAskAboutRepeat } from "./places/keys";
import type { LinkState, ReadLinkOptions } from "./places/links";
import { SEARCH_STONE } from "./search-found";
import type { AboutNodeTarget, JourneyShell } from "./shell-port";
import type { Inspector } from "./use-inspector";

export const ASK_ICON: ReactNode = <MessageCirclePlus className="size-4" aria-hidden />;

const SYNTH = new Set(["", SEARCH_STONE, "journey-place", "journey-came-from"]);

const isSamePlace = (a: Place, b: Place): boolean =>
  a.drive.server === b.drive.server && a.drive.domain === b.drive.domain && a.id === b.id;

export const leafKeyOf: (leaf: OpenLeaf) => string = leafKey;

export const askFileHint = (domain: string, linux: boolean): string =>
  askAboutHint({ domain, linux });

export interface StoneAskAction {
  title: string;
  shortcut?: string;
  icon: ReactNode;
  onAsk(options?: { keyboard?: boolean }): void;
}

export interface OpenViewerOptions {
  /** Exact verified place to open (never falls back to `atlas.placesOf(node.id)[0]`). */
  place?: Place;
  /** Re-checked right before committing `file.open(next)` (including inside deferred `file.leave`). */
  guard?: () => boolean;
  /** Stay-open leave approval already completed for this transition: verify `guard()` then commit directly without closing source on refusal. */
  preApproved?: boolean;
}

export interface ApprovedFileLeave {
  actionId: number;
  leafKey: string;
  editVersion: number;
  originTicket: number;
  /** Set once `goPlace("conversation")` claims this approval and advances the walk ticket. */
  claimedTicket: number | null;
}

export interface InspectorReturnToken {
  actionId: number;
  target: AskNodeTarget;
  inspectedId: string | null;
  driveKey: string;
  expanded: boolean;
  focusSelector: string | null;
  departed: boolean;
  /** Set once `goPlace("conversation")` claims this transition across its async stone load. */
  claimedTicket: number | null;
}

export type AskSource =
  | AskNodeResolution
  | { kind: "atlas"; id: string; title: string }
  | { kind: "leaf"; leaf: OpenLeaf };

export interface AskLaunchOptions {
  keyboard?: boolean;
  /** Menu activation key currently held at press time (e.g. `"Enter"` or `" "`), consumed on repeat until release. */
  activationKey?: string;
  fromInspector?: boolean;
  fromMenu?: boolean;
  fromAltA?: boolean;
  fileOwnsEvent?: boolean;
  /** Exact opener element River's `lost()` may restore focus to once when closing the menu. */
  menuRestore?: HTMLElement | null;
}

/** Compact press-time snapshot captured in `RiverView` before a cold `ASK_HANDOFF.load()`. */
export interface ColdAskPress {
  actionId: number;
  source: AskSource;
  options?: AskLaunchOptions;
  startTicket: number;
  startAuthorityGen: number;
  startFocus: string | null;
  startPlace: string | null;
  startStanding: boolean;
  startFiled: boolean;
  startLeafKey: string | null;
  startLeafEditVersion: number | null;
  startActive: Element | null;
  menuRestore?: HTMLElement | null;
  activationKey?: string;
}

/** Immutable press-time snapshot captured BEFORE cold imports, key release, or leave approval. */
export interface CapturedAskPress {
  readonly actionId: number;
  readonly source: AskSource;
  readonly keyboard: boolean;
  readonly activationKey: string | null;
  readonly fromInspector: boolean;
  readonly fromMenu: boolean;
  readonly fromAltA: boolean;
  readonly fileOwnsEvent: boolean;
  readonly startTicket: number;
  readonly startAuthorityGen: number;
  readonly startFocus: string | null;
  readonly startPlace: string | null;
  readonly startStanding: boolean;
  readonly startFiled: boolean;
  readonly startLeafKey: string | null;
  readonly startLeafEditVersion: number | null;
  readonly startActive: Element | null;
  readonly menuRestore: HTMLElement | null;
  readonly startFocusSelector: string | null;
}

/** Shared mutable cancellation record passed by reference across key release, leave check, formatter import, and dispatch. */
export interface AskCancellationState {
  blurred: boolean;
  focusMoved: boolean;
  awaitingLeave: boolean;
  modalOpen: boolean;
  modalEverOpened: boolean;
  /** The map gave the focus back once a question was gone: where it lies now is not the person's choice. */
  focusGiven: boolean;
  expectedFocus: Element | null;
}

export interface AskLiveContext {
  client: Pick<CoreClient, "call">;
  viewEl: HTMLElement | null;
  mapEl: HTMLElement | null;
  atlas: Atlas | null;
  frame: AtlasFrame | null;
  hidden: readonly string[];
  current: GraphRiverStoneVm | null;
  finderHits: readonly FinderHit[];
  selection: { id: string; node: GraphRiverNodeVm | null; connections?: unknown } | null;
  crumbs: readonly GraphRiverNodeVm[];
  lastCrumb: GraphRiverNodeVm | null;
  onPlace: string | null;
  standing: boolean;
  found: { hits: readonly SearchHit[] } | null;
  picked: SearchHit | null;
  placeHere: PlaceVm | null;
  inFolder: PlaceVm | null;
  filed: boolean;
  openLeaf: OpenLeaf | null;
  rawFile: OpenFileState;
  fileOwns(event: Event): boolean;
  ticket(): number;
  press(): number;
  authorityGen(): number;
  getLink(link: string): LinkState | undefined;
  readLink(link: string, options?: ReadLinkOptions): Promise<LinkState>;
  isFrameDriveFresh?: (driveKey: string) => boolean;
  isMenuRestoring?: () => boolean;
  openViewer(
    target?: GraphRiverNodeVm,
    leafPath?: readonly GraphRiverNodeVm[],
    mode?: FileOpenMode,
    through?: string | null,
    options?: OpenViewerOptions,
  ): boolean | undefined;
  shell: JourneyShell | undefined;
  detached: boolean;
  linuxAskShortcuts: boolean;
  covered: boolean;
  mapModal: boolean;
  room: unknown;
  hasRooms: boolean;
  searchUnfolded: boolean;
  contextMenuOpen: boolean;
  pinningReplacing: boolean;
  relatedOpen: boolean;
  inspectorOpen: boolean;
  inspected: string | null;
  inspectedAt: Place | null;
  inspector: { current: Inspector | null };
  ofNode: boolean;
  inspectorFull: boolean;
}

export interface AskRestoreHost {
  setInspectIn(key: string): void;
  setInspectorFull(full: boolean): void;
  setInspectorOpen(open: boolean): void;
  setFocusAfter(selector: string): void;
  inspectorFoldSelector: string;
}

export interface AskDispatchSnapshot {
  readonly press: CapturedAskPress;
  readonly token: symbol;
  readonly state: AskCancellationState;
}

export interface AskDispatchHost {
  mounted: { current: boolean };
  live: { current: AskLiveContext };
  refuse(sentence: string): void;
}

export interface OpenSavedAboutOptions {
  actionId?: number;
  originTicket: number;
  originAuthorityGen: number;
  isCurrent(): boolean;
  onModalFocus?: (open: boolean) => void;
}

export interface PrepareAboutLiveOptions {
  actionId?: number;
  keyboard?: boolean;
  originTicket: number;
  originAuthorityGen: number;
  isCurrent(): boolean;
  onModalFocus?: (open: boolean) => void;
}

let returnToken: InspectorReturnToken | null = null;
let fileApproval: ApprovedFileLeave | null = null;
let askTaken = false;
let releaseInstalled = false;

const isModalElement = (target: EventTarget | null): boolean =>
  target instanceof Element &&
  target.closest('[role="alertdialog"], [role="dialog"], [aria-modal="true"], dialog[open]') !==
    null;

const matchesActivationKey = (event: globalThis.KeyboardEvent, key: string): boolean =>
  event.key === key ||
  (key === " " && event.code === "Space") ||
  (key === "Enter" && (event.code === "Enter" || event.code === "NumpadEnter"));

function logCodeOnly(source: string, code: string): void {
  const err = new Error(code);
  err.stack = undefined;
  logFailure(source)(err);
}

function markAskTaken(): void {
  askTaken = true;
  if (releaseInstalled) return;
  releaseInstalled = true;
  const off = () => {
    askTaken = false;
  };
  window.addEventListener(
    "keyup",
    (event) => {
      if (event.code === "KeyA" || event.code === "AltLeft" || event.code === "AltRight") off();
    },
    true,
  );
  window.addEventListener("blur", off);
}

/** Capture one immutable press snapshot synchronously before any lazy import or async wait. */
export function captureAskPress(
  source: AskSource,
  cur: AskLiveContext,
  options: AskLaunchOptions = {},
): CapturedAskPress {
  const fromInspector = options.fromInspector === true;
  const startActive = document.activeElement;
  return {
    actionId: nextAskActionId(),
    source,
    keyboard: options.keyboard === true,
    activationKey:
      options.fromMenu === true && options.keyboard === true
        ? (options.activationKey ?? null)
        : null,
    fromInspector,
    fromMenu: options.fromMenu === true,
    fromAltA: options.fromAltA === true,
    fileOwnsEvent: options.fileOwnsEvent === true,
    startTicket: cur.ticket(),
    startAuthorityGen: cur.authorityGen(),
    startFocus: cur.frame?.focus ?? null,
    startPlace: cur.onPlace,
    startStanding: cur.standing,
    startFiled: cur.filed,
    startLeafKey: cur.openLeaf === null ? null : leafKeyOf(cur.openLeaf),
    startLeafEditVersion:
      cur.filed && cur.openLeaf !== null ? (cur.rawFile.door.current?.editVersion() ?? null) : null,
    startActive,
    menuRestore: options.fromMenu === true ? (options.menuRestore ?? null) : null,
    startFocusSelector:
      fromInspector && startActive instanceof HTMLElement
        ? startActive.dataset.testid === "inspector-ask-about"
          ? '[data-testid="inspector-ask-about"]'
          : ".journey-water-inspector [data-fold]"
        : null,
  };
}

/** Build the stone/preview Ask icon action for `node`, or `null` when ineligible. */
export function askForNode(
  node: Pick<GraphRiverNodeVm, "id" | "title">,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
): StoneAskAction | null {
  const cur = host.live.current;
  const { atlas, hidden, inspected, inspectedAt, inspectorOpen, linuxAskShortcuts } = cur;
  if (atlas === null || SYNTH.has(node.id)) return null;
  const raw = atlas.placesOf(node.id);
  if (
    raw.length === 0 ||
    (atlas.isRoot(node.id) && (raw.length > 1 || node.title === ALL_DRIVES))
  ) {
    return null;
  }
  const places = (atlas.isRoot(node.id) ? atlas.foldersOf(node.id) : raw).filter(
    ({ drive }) => !hidden.includes(driveKey(drive)),
  );
  if (places.length === 0) return null;
  const match =
    inspectorOpen && inspected === node.id && inspectedAt !== null
      ? places.find(({ drive }) => driveKey(drive) === driveKey(inspectedAt.drive))
      : undefined;
  const domain = (match ?? places[0]).drive.domain;
  return {
    title: askAboutHint({ domain, merged: places.length > 1, linux: linuxAskShortcuts }),
    shortcut: linuxAskShortcuts ? "Alt+A" : undefined,
    icon: ASK_ICON,
    onAsk: (opts?: { keyboard?: boolean }) => {
      const liveNow = host.live.current;
      const resolved = resolveAtlasNode(node.id, node.title, {
        atlas: liveNow.atlas,
        hidden: liveNow.hidden,
        inspectorChoice: {
          nodeId: liveNow.inspected,
          at: liveNow.inspectedAt,
          open: liveNow.inspectorOpen,
        },
      });
      launchAsk(resolved, host, cancelRef, opts);
    },
  };
}

export function clearFileApproval(): void {
  fileApproval = null;
}

/**
 * Keep an action-scoped file approval alive across its own `walk.press()` transition ticket while
 * clearing it immediately on any intervening edit, leaf change, or unrelated navigation.
 */
export function pruneFileApproval(
  currentTicket: number,
  leaf: OpenLeaf | null,
  door: FileDoor | null,
): void {
  if (fileApproval === null) return;
  const ticketOk =
    currentTicket === fileApproval.originTicket ||
    (fileApproval.claimedTicket !== null && currentTicket === fileApproval.claimedTicket);
  const leafOk = leaf !== null && leafKeyOf(leaf) === fileApproval.leafKey;
  const editOk = door !== null && door.editVersion() === fileApproval.editVersion;
  if (!ticketOk || !leafOk || !editOk) {
    fileApproval = null;
  }
}

export function peekFileApproval(walkTicket: number, actionId?: number): ApprovedFileLeave | null {
  return actionId !== undefined &&
    fileApproval !== null &&
    fileApproval.actionId === actionId &&
    fileApproval.claimedTicket === null &&
    fileApproval.originTicket === walkTicket
    ? fileApproval
    : null;
}

export function claimFileApproval(walkTicket: number, actionId?: number): ApprovedFileLeave | null {
  return peekFileApproval(walkTicket, actionId);
}

export function bindClaimedTransition(
  approval: ApprovedFileLeave | null,
  claimedTicket: number,
  actionId?: number,
): void {
  if (approval !== null && fileApproval === approval && approval.actionId === actionId) {
    approval.claimedTicket = claimedTicket;
  }
  if (
    actionId !== undefined &&
    returnToken !== null &&
    returnToken.actionId === actionId &&
    !returnToken.departed &&
    returnToken.claimedTicket === null
  ) {
    returnToken.claimedTicket = claimedTicket;
  }
}

export function releaseFailedTransition(
  approval: ApprovedFileLeave | null,
  claimedTicket: number,
  actionId?: number,
): void {
  if (approval !== null && fileApproval === approval) {
    fileApproval = null;
  }
  if (
    actionId !== undefined &&
    returnToken !== null &&
    returnToken.actionId === actionId &&
    !returnToken.departed &&
    returnToken.claimedTicket === claimedTicket
  ) {
    returnToken = null;
  }
}

export function consumeOrClearApproval(
  expected: ApprovedFileLeave | null,
  claimedTicket: number,
  currentTicket: number,
  leaf: OpenLeaf | null,
  door: FileDoor | null,
  go: () => void,
  actionId?: number,
): boolean {
  const ok =
    actionId !== undefined &&
    expected !== null &&
    fileApproval === expected &&
    expected.actionId === actionId &&
    expected.claimedTicket === claimedTicket &&
    currentTicket === claimedTicket &&
    leaf !== null &&
    door !== null &&
    leafKeyOf(leaf) === expected.leafKey &&
    door.editVersion() === expected.editVersion;
  if (expected !== null && fileApproval === expected) {
    fileApproval = null;
  }
  if (ok && door !== null) {
    door.closeApproved(go);
    return true;
  }
  return false;
}

export interface PlaceTransition {
  bind(asked: number): void;
  abort(): void;
  enter(): void;
  consume(
    currentTicket: number,
    leaf: OpenLeaf | null,
    door: FileDoor | null,
    go: () => void,
  ): boolean;
}

export function beginPlaceTransition(
  id: string,
  walkTicket: number,
  actionId?: number,
): PlaceTransition {
  if (id !== "conversation") clearFileApproval();
  const approval = id === "conversation" ? claimFileApproval(walkTicket, actionId) : null;
  let asked: number | undefined;
  return {
    bind(ticket) {
      asked = ticket;
      if (id === "conversation") bindClaimedTransition(approval, ticket, actionId);
    },
    abort() {
      if (id === "conversation" && asked !== undefined) {
        releaseFailedTransition(approval, asked, actionId);
      }
    },
    enter() {
      onGoPlace(id, asked, actionId);
    },
    consume(currentTicket, leaf, door, go) {
      return (
        id === "conversation" &&
        asked !== undefined &&
        consumeOrClearApproval(approval, asked, currentTicket, leaf, door, go, actionId)
      );
    },
  };
}

function settleActionState(actionId: number, opened: boolean): void {
  if (!opened) {
    if (fileApproval?.actionId === actionId) fileApproval = null;
    if (returnToken?.actionId === actionId && !returnToken.departed) returnToken = null;
    return;
  }
  // When an open succeeds without departing River (e.g. separate-window mode) or without claiming
  // the stone transition, expire any unused return token or leave approval immediately so a later
  // ordinary Companion visit can never inherit it.
  if (fileApproval?.actionId === actionId && fileApproval.claimedTicket === null) {
    fileApproval = null;
  }
  if (
    returnToken?.actionId === actionId &&
    !returnToken.departed &&
    returnToken.claimedTicket === null
  ) {
    returnToken = null;
  }
}

export function onGoPlace(id: string, claimedTicket?: number, actionId?: number): void {
  if (
    id === "conversation" &&
    actionId !== undefined &&
    returnToken !== null &&
    returnToken.actionId === actionId &&
    (returnToken.claimedTicket === null ||
      claimedTicket === undefined ||
      returnToken.claimedTicket === claimedTicket)
  ) {
    returnToken.departed = true;
    returnToken.claimedTicket = null;
  } else {
    returnToken = null;
  }
}

export function onPlaceLeft(
  prev: string | null,
  next: string | null,
  live: AskLiveContext,
  restore: AskRestoreHost,
): void {
  if (prev === "conversation" && next === null) {
    restoreInspector(live, restore);
  } else if (next !== null && next !== "conversation") {
    returnToken = null;
  }
}

export function watchReturn(
  liveRef: { current: AskLiveContext },
  restore: AskRestoreHost,
): () => void {
  return primaryViewStore.subscribe(({ view }, before) => {
    if (view === COMPANION_VIEW && before.view === RIVER_VIEW) {
      const actionId = currentPlaceViewActionId();
      if (
        returnToken !== null &&
        actionId !== undefined &&
        returnToken.actionId === actionId &&
        !returnToken.departed
      ) {
        returnToken.departed = true;
        returnToken.claimedTicket = null;
      } else if (returnToken !== null && !returnToken.departed) {
        returnToken = null;
      }
    } else if (view === RIVER_VIEW && before.view === COMPANION_VIEW) {
      restoreInspector(liveRef.current, restore);
    } else if (view !== RIVER_VIEW && view !== COMPANION_VIEW) {
      returnToken = null;
    }
  });
}

export function restoreInspector(live: AskLiveContext, restore: AskRestoreHost): void {
  const token = returnToken;
  if (token === null || !token.departed) return;
  returnToken = null;
  const { atlas, frame, room, onPlace, standing, picked, selection, hidden } = live;
  if (atlas === null || frame === null || room !== null || onPlace !== null) return;
  const expectedId = standing ? (picked?.placed?.node.id ?? null) : (selection?.id ?? frame.focus);
  if (token.inspectedId === null || expectedId !== token.inspectedId) return;
  const raw = atlas.placesOf(token.inspectedId);
  const places = atlas.isRoot(token.inspectedId) ? atlas.foldersOf(token.inspectedId) : raw;
  const visible = places.filter(({ drive }) => !hidden.includes(driveKey(drive)));
  const stillThere = visible.some(
    (place) => driveKey(place.drive) === token.driveKey && place.id === token.target.nodeId,
  );
  if (!stillThere || hasDuplicateDomain(atlas.drives, token.target.domain)) return;
  restore.setInspectIn(token.driveKey);
  restore.setInspectorFull(token.expanded);
  restore.setInspectorOpen(true);
  const selector = token.focusSelector ?? restore.inspectorFoldSelector;
  if (live.viewEl === null) restore.setFocusAfter(selector);
  else bringFocusBack(live.viewEl, selector);
}

/** How often it is looked for, for how long at most, and how many looks in a row it has to have the focus. */
const LOOK_EVERY_MS = 50;
const COMES_WITHIN_MS = 5_000;
const HELD_LOOKS = 6;
let stopBringing: (() => void) | null = null;

/**
 * Gives the focus to what `selector` names in `view`, once that has come. The map comes back in steps: its
 * stone takes the focus, then the row it stood on, and the Inspector's section is loaded after both. Each of
 * them would be the last word otherwise. The person's own next step is: a key or a press ends it.
 */
function bringFocusBack(view: HTMLElement, selector: string): void {
  stopBringing?.();
  const until = Date.now() + COMES_WITHIN_MS;
  let held = 0;
  const timer = setInterval(() => {
    if (!view.isConnected || Date.now() > until) return stop();
    const target = view.querySelector<HTMLElement>(selector);
    if (target === null) return;
    if (document.activeElement !== target) {
      held = 0;
      target.focus();
    } else if (++held >= HELD_LOOKS) stop();
  }, LOOK_EVERY_MS);
  const onAct = (event: Event) => {
    // The key that led here may still be down.
    if (!(event instanceof KeyboardEvent && event.repeat)) stop();
  };
  const stop = () => {
    clearInterval(timer);
    removeEventListener("keydown", onAct, true);
    removeEventListener("pointerdown", onAct, true);
    stopBringing = null;
  };
  addEventListener("keydown", onAct, true);
  addEventListener("pointerdown", onAct, true);
  stopBringing = stop;
}

export function resetAskHandoffForTest(): void {
  stopBringing?.();
  returnToken = null;
  fileApproval = null;
  askTaken = false;
}

function resolveFocus(
  cur: AskLiveContext,
  activeElement: Element | null,
  fileOwnsEvent: boolean,
): AskNodeResolution {
  return resolveRiverFocusTarget({
    activeElement,
    viewEl: cur.viewEl,
    mapEl: cur.mapEl,
    atlas: cur.atlas,
    frame: cur.frame,
    hidden: cur.hidden,
    current: cur.current,
    finderHits: cur.finderHits,
    selection: cur.selection,
    crumbs: cur.crumbs,
    lastCrumb: cur.lastCrumb,
    found: cur.found,
    picked: cur.picked,
    placeHere: cur.placeHere,
    inFolder: cur.inFolder,
    inspectorOpen: cur.inspectorOpen,
    inspected: cur.inspected,
    inspectedAt: cur.inspectedAt,
    inspector: cur.inspector.current,
    ofNode: cur.ofNode,
    filed: cur.filed,
    openLeaf: cur.openLeaf,
    fileOwnsEvent,
    getLink: cur.getLink,
    isFrameDriveFresh: cur.isFrameDriveFresh,
  });
}

function resolveSource(snap: CapturedAskPress, cur: AskLiveContext): AskNodeResolution {
  const { source } = snap;
  if (source.kind === "target" || source.kind === "refuse" || source.kind === "none") return source;
  if (source.kind === "atlas") {
    return resolveAtlasNode(source.id, source.title, {
      atlas: cur.atlas,
      hidden: cur.hidden,
      inspectorChoice: { nodeId: cur.inspected, at: cur.inspectedAt, open: cur.inspectorOpen },
    });
  }
  return resolveOpenFileTarget(source.leaf, cur.atlas?.drives);
}

/** Queue held-key release, claim single-flight token, and dispatch a press-captured Ask. */
export function launchCapturedAsk(
  press: CapturedAskPress,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
): void {
  if (press.source.kind === "none") return;
  if (press.source.kind === "refuse") {
    host.refuse(press.source.sentence);
    return;
  }
  if (!host.mounted.current) return;
  const cur = host.live.current;
  cancelRef.current?.();
  cancelRef.current = null;

  const state: AskCancellationState = {
    blurred: false,
    focusMoved: false,
    awaitingLeave: false,
    modalOpen: false,
    modalEverOpened: false,
    focusGiven: false,
    expectedFocus: press.startActive,
  };
  let pendingMenuRestore: HTMLElement | null = press.fromMenu ? press.menuRestore : null;
  const askController = new AbortController();
  let started = false;
  let dispatched = false;
  let checkStillValid: (() => boolean) | null = null;

  let cancelKeys: (() => void) | null = null;
  const dropPendingKeys = () => {
    const cancel = cancelKeys;
    cancelKeys = null;
    cancel?.();
  };

  let repeatCleaned = false;
  const ownedKey = press.fromMenu && press.keyboard ? press.activationKey : null;
  const onRepeatKeyDown = (event: globalThis.KeyboardEvent) => {
    if (ownedKey !== null && event.repeat && matchesActivationKey(event, ownedKey)) {
      event.preventDefault();
      event.stopPropagation();
    }
  };
  const onActivationKeyUp = (event: globalThis.KeyboardEvent) => {
    if (ownedKey !== null && matchesActivationKey(event, ownedKey)) {
      releaseRepeatGuard();
    }
  };
  const releaseRepeatGuard = () => {
    if (repeatCleaned) return;
    repeatCleaned = true;
    window.removeEventListener("keydown", onRepeatKeyDown, true);
    window.removeEventListener("keyup", onActivationKeyUp, true);
  };
  if (ownedKey !== null) {
    window.addEventListener("keydown", onRepeatKeyDown, true);
    window.addEventListener("keyup", onActivationKeyUp, true);
  }

  let cleaned = false;
  const cancelPending = () => {
    if (started && host.mounted.current) {
      if (state.awaitingLeave || state.modalOpen || checkStillValid?.() === true) return;
    }
    abandon("blur");
  };
  const cleanupAll = () => {
    if (cleaned) return;
    cleaned = true;
    releaseRepeatGuard();
    dropPendingKeys();
    if (cancelRef.current === cancelPending) {
      cancelRef.current = null;
    }
    window.removeEventListener("blur", onBlur);
    document.removeEventListener("visibilitychange", onVis);
    document.removeEventListener("focusin", onFocusIn, true);
    document.removeEventListener("focusout", onFocusOut, true);
  };

  const abandon = (reason: "blur" | "focus") => {
    if (reason === "blur") state.blurred = true;
    else state.focusMoved = true;
    if (!dispatched && !askController.signal.aborted) {
      askController.abort();
    }
    cleanupAll();
  };

  const isAllowedMenuRestore = (target: EventTarget | null): target is HTMLElement =>
    pendingMenuRestore !== null &&
    target === pendingMenuRestore &&
    host.live.current.isMenuRestoring?.() === true;

  const onBlur = () => abandon("blur");
  const onVis = () => {
    if (document.visibilityState !== "visible") abandon("blur");
  };
  const onFocusIn = (event: FocusEvent) => {
    if ((state.modalOpen || state.awaitingLeave) && isModalElement(event.target)) {
      state.modalOpen = true;
      state.modalEverOpened = true;
      return;
    }
    if (isAllowedMenuRestore(event.target)) {
      state.expectedFocus = pendingMenuRestore;
      pendingMenuRestore = null;
      return;
    }
    // A question is gone, this Ask's own or the one closed just before it: from here on the stone has
    // the focus, and nobody moved.
    if (givesFocusBack() && event.target instanceof Element) {
      state.expectedFocus = event.target;
      state.focusGiven = true;
      return;
    }
    if (event.target !== state.expectedFocus) {
      abandon("focus");
    }
  };
  const onFocusOut = (event: FocusEvent) => {
    if (state.modalOpen || givesFocusBack()) return;
    const next = event.relatedTarget;
    if (next !== null) {
      if (state.awaitingLeave && isModalElement(next)) {
        state.modalOpen = true;
        state.modalEverOpened = true;
        return;
      }
      if (isAllowedMenuRestore(next)) {
        return;
      }
      if (next !== state.expectedFocus) {
        abandon("focus");
      }
      return;
    }
    const awaitingMenuClose =
      press.fromMenu &&
      (pendingMenuRestore !== null || state.expectedFocus?.closest('[role="menu"]') != null);
    if (
      !awaitingMenuClose &&
      state.expectedFocus !== null &&
      state.expectedFocus.isConnected &&
      event.target === state.expectedFocus
    ) {
      abandon("focus");
    }
  };

  window.addEventListener("blur", onBlur);
  document.addEventListener("visibilitychange", onVis);
  document.addEventListener("focusin", onFocusIn, true);
  document.addEventListener("focusout", onFocusOut, true);
  cancelRef.current = cancelPending;

  const start = () => {
    cancelKeys = null;
    if (state.blurred || state.focusMoved || !host.mounted.current) {
      cleanupAll();
      return;
    }
    const token = claimAskToken();
    if (token === null) {
      cleanupAll();
      return;
    }
    started = true;
    runAskDispatch({ press, token, state }, host, cleanupAll, {
      signal: askController.signal,
      onDispatched: () => {
        dispatched = true;
        cleanupAll();
      },
      registerValidator: (fn) => {
        checkStillValid = fn;
      },
    });
  };

  const waitKeys = cur.shell?.conversation?.afterKeysReleased;
  if (waitKeys !== undefined) {
    let waited = false;
    const stopKeys = waitKeys(() => {
      waited = true;
      start();
    });
    if (!waited) {
      cancelKeys = stopKeys;
    }
  } else {
    start();
  }
}

/** Finish launching an Ask whose press snapshot was captured before cold `ASK_HANDOFF.load()`. */
export function launchColdAsk(
  cold: ColdAskPress,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
): void {
  const fromInspector = cold.options?.fromInspector === true;
  const startFocusSelector =
    fromInspector && cold.startActive instanceof HTMLElement
      ? cold.startActive.dataset.testid === "inspector-ask-about"
        ? '[data-testid="inspector-ask-about"]'
        : ".journey-water-inspector [data-fold]"
      : null;
  launchCapturedAsk(
    {
      actionId: cold.actionId,
      source: cold.source,
      keyboard: cold.options?.keyboard === true,
      activationKey:
        cold.options?.fromMenu === true && cold.options?.keyboard === true
          ? (cold.activationKey ?? null)
          : null,
      fromInspector,
      fromMenu: cold.options?.fromMenu === true,
      fromAltA: cold.options?.fromAltA === true,
      fileOwnsEvent: cold.options?.fileOwnsEvent === true,
      startTicket: cold.startTicket,
      startAuthorityGen: cold.startAuthorityGen,
      startFocus: cold.startFocus,
      startPlace: cold.startPlace,
      startStanding: cold.startStanding,
      startFiled: cold.startFiled,
      startLeafKey: cold.startLeafKey,
      startLeafEditVersion: cold.startLeafEditVersion,
      startActive: cold.startActive,
      menuRestore: cold.options?.fromMenu === true ? (cold.menuRestore ?? null) : null,
      startFocusSelector,
    },
    host,
    cancelRef,
  );
}

/** Synchronously capture press state and launch Ask. */
export function launchAsk(
  source: AskSource,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
  options: AskLaunchOptions = {},
): void {
  const press = captureAskPress(source, host.live.current, options);
  launchCapturedAsk(press, host, cancelRef);
}

/** Single Linux `Alt+A` capture owner for River; returns `true` when the key was handled. */
export function handleRiverAltA(
  event: globalThis.KeyboardEvent,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
): boolean {
  const cur = host.live.current;
  const activeEl = document.activeElement;
  const onBankLink = activeEl instanceof Element && activeEl.closest("[data-place-link]") !== null;
  if (
    !cur.linuxAskShortcuts ||
    cur.detached ||
    cur.room !== null ||
    (cur.hasRooms && primaryViewStore.getState().view !== RIVER_VIEW) ||
    cur.covered ||
    cur.mapModal ||
    cur.rawFile.modal ||
    cur.rawFile.door.current?.penDown() ||
    cur.rawFile.door.current?.asking() ||
    cur.searchUnfolded ||
    cur.contextMenuOpen ||
    cur.pinningReplacing ||
    cur.placeHere?.face.cancel !== undefined ||
    (cur.placeHere?.face.draw !== undefined && !onBankLink) ||
    cur.relatedOpen ||
    document.visibilityState !== "visible" ||
    !document.hasFocus() ||
    document.querySelector('dialog[open], [role="menu"]') !== null ||
    cur.viewEl?.closest('[inert], [data-covered], [aria-hidden="true"]') !== null
  ) {
    return false;
  }
  if (askTaken && isAskAboutRepeat(event, cur.linuxAskShortcuts)) {
    event.preventDefault();
    event.stopPropagation();
    return true;
  }
  if (!isAskAboutKey(event, cur.linuxAskShortcuts)) return false;
  const ownsFile = cur.fileOwns(event);
  if (
    cur.filed &&
    cur.openLeaf !== null &&
    ownsFile &&
    cur.rawFile.door.current?.holds(event.target)
  ) {
    return false;
  }
  const t = event.target;
  if (
    t !== document.body &&
    t !== document.documentElement &&
    !(t instanceof Node && cur.viewEl?.contains(t) === true)
  ) {
    return false;
  }
  // Capture the immutable resolved target AT keydown — never re-resolve a reused element to a
  // different target after release.
  const resolved = resolveFocus(cur, activeEl, ownsFile);
  if (resolved.kind === "none") return false;
  markAskTaken();
  event.preventDefault();
  event.stopPropagation();
  launchAsk(resolved, host, cancelRef, {
    keyboard: true,
    fromInspector: activeEl?.closest(".journey-water-inspector") != null,
    fromAltA: true,
    fileOwnsEvent: ownsFile,
  });
  return true;
}

function focusStillOwned(press: CapturedAskPress, state: AskCancellationState): boolean {
  if (state.focusMoved) return false;
  if (!press.keyboard) return true;
  const expected = state.expectedFocus;
  if (expected === null || expected === document.body || expected === document.documentElement) {
    return true;
  }
  if (expected.isConnected) {
    return document.activeElement === expected;
  }
  // A closed menu item unmounts and resets activeElement to body if no opener was restored;
  // reject if focus moved to any other element.
  return (
    press.fromMenu && (document.activeElement === null || document.activeElement === document.body)
  );
}

export interface RunAskDispatchControl {
  signal?: AbortSignal;
  onDispatched?: () => void;
  registerValidator?: (fn: () => boolean) => void;
}

export function runAskDispatch(
  snap: AskDispatchSnapshot,
  host: AskDispatchHost,
  cleanup: () => void = () => {},
  control?: RunAskDispatchControl,
): void {
  const { press, token, state } = snap;
  const abort = () => {
    cleanup();
    releaseAskToken(token);
  };

  const checkEnvironment = (
    cur: AskLiveContext,
    expectedEditVersion: number | null,
    requireStartFocus: boolean,
  ): boolean => {
    if (
      !host.mounted.current ||
      state.blurred ||
      state.focusMoved ||
      document.visibilityState !== "visible" ||
      !document.hasFocus()
    ) {
      return false;
    }
    if (
      cur.covered ||
      cur.mapModal ||
      cur.room !== null ||
      (cur.hasRooms && primaryViewStore.getState().view !== RIVER_VIEW) ||
      cur.rawFile.modal ||
      cur.rawFile.door.current?.penDown() ||
      cur.rawFile.door.current?.asking() ||
      underDialog() ||
      document.querySelector("dialog[open]") !== null
    ) {
      return false;
    }
    if (
      cur.ticket() !== press.startTicket ||
      cur.authorityGen() !== press.startAuthorityGen ||
      (cur.frame?.focus ?? null) !== press.startFocus ||
      cur.onPlace !== press.startPlace ||
      cur.standing !== press.startStanding ||
      cur.filed !== press.startFiled ||
      (cur.openLeaf === null ? null : leafKeyOf(cur.openLeaf)) !== press.startLeafKey
    ) {
      return false;
    }
    if (press.startLeafKey !== null && expectedEditVersion !== null) {
      const doorNow = cur.rawFile.door.current;
      if (doorNow === null || doorNow.editVersion() !== expectedEditVersion) return false;
    }
    if (requireStartFocus && !focusStillOwned(press, state)) return false;
    return canAskAbout(cur.shell?.conversation);
  };

  const cur = host.live.current;
  if (!checkEnvironment(cur, press.startLeafEditVersion, true)) {
    abort();
    return;
  }
  const conv = cur.shell?.conversation;
  const resolved = resolveSource(press, cur);
  if (resolved.kind === "refuse") {
    abort();
    host.refuse(resolved.sentence);
    return;
  }
  if (resolved.kind !== "target") {
    abort();
    return;
  }
  const target = resolved.target;
  const checked = validateAskTarget(target, cur.atlas?.drives);
  if (checked.kind === "refuse") {
    abort();
    host.refuse(checked.sentence);
    return;
  }
  if (checked.kind !== "target" || !sameAskTarget(checked.target, target)) {
    abort();
    return;
  }

  const checkTarget = (liveNow: AskLiveContext, checkAltAFocus: boolean): boolean => {
    const rechecked = validateAskTarget(target, liveNow.atlas?.drives);
    if (rechecked.kind !== "target" || !sameAskTarget(rechecked.target, target)) return false;
    if (press.fromInspector) {
      if (!liveNow.inspectorOpen) return false;
      const freshInspector = resolveInspectorTarget(
        liveNow.inspector.current,
        liveNow.inspectedAt,
        liveNow.atlas?.drives,
      );
      if (freshInspector.kind !== "target" || !sameAskTarget(freshInspector.target, target)) {
        return false;
      }
    }
    if (press.fromAltA && checkAltAFocus) {
      const reFocused = resolveFocus(liveNow, document.activeElement, press.fileOwnsEvent);
      if (reFocused.kind !== "target" || !sameAskTarget(reFocused.target, target)) return false;
    }
    if (press.source.kind === "leaf") {
      if (!liveNow.filed || liveNow.openLeaf === null) return false;
      const reLeaf = resolveOpenFileTarget(liveNow.openLeaf, liveNow.atlas?.drives);
      if (reLeaf.kind !== "target" || !sameAskTarget(reLeaf.target, target)) return false;
    }
    return true;
  };

  if (!checkTarget(cur, !state.focusGiven)) {
    abort();
    return;
  }

  let expectedEditVersion = press.startLeafEditVersion;
  const isCurrent = (): boolean => {
    const liveNow = host.live.current;
    return (
      checkEnvironment(liveNow, expectedEditVersion, !state.modalEverOpened) &&
      checkTarget(liveNow, !state.modalEverOpened && !state.focusGiven)
    );
  };
  control?.registerValidator?.(isCurrent);

  const fileDoor = cur.filed && cur.openLeaf !== null ? cur.rawFile.door.current : null;
  const beforeAsk =
    fileDoor === null
      ? undefined
      : async (): Promise<boolean> => {
          state.awaitingLeave = true;
          let may: boolean;
          try {
            may = await new Promise<boolean>((resolve) =>
              fileDoor.ask(
                () => resolve(true),
                () => resolve(false),
                {
                  codeOnlyLog: true,
                  onModalFocus: (open) => {
                    state.modalOpen = open;
                    if (open) state.modalEverOpened = true;
                  },
                },
              ),
            );
          } finally {
            state.awaitingLeave = false;
            state.modalOpen = false;
          }
          if (!may || !host.mounted.current) return false;
          const after = host.live.current;
          const afterLeaf = after.openLeaf;
          const afterDoor = after.rawFile.door.current;
          if (
            afterLeaf === null ||
            afterDoor === null ||
            press.startLeafKey === null ||
            leafKeyOf(afterLeaf) !== press.startLeafKey
          ) {
            return false;
          }
          expectedEditVersion = afterDoor.editVersion();
          if (!isCurrent()) return false;
          fileApproval = {
            actionId: press.actionId,
            leafKey: press.startLeafKey,
            editVersion: expectedEditVersion,
            originTicket: press.startTicket,
            claimedTicket: null,
          };
          return true;
        };

  if (press.fromInspector && cur.inspectedAt !== null) {
    returnToken = {
      actionId: press.actionId,
      target: checked.target,
      inspectedId: cur.inspected,
      driveKey: driveKey(cur.inspectedAt.drive),
      expanded: cur.inspectorFull,
      focusSelector: press.startFocusSelector,
      departed: false,
      claimedTicket: null,
    };
  } else {
    returnToken = null;
  }

  const started = askAbout(
    { title: checked.target.title, link: checked.target.link },
    conv,
    (sentence) => {
      host.refuse(sentence);
    },
    {
      token,
      actionId: press.actionId,
      signal: control?.signal,
      isCurrent,
      ...(beforeAsk === undefined ? {} : { beforeAsk }),
      onDispatched: control?.onDispatched,
      onSettled: (outcome) => {
        cleanup();
        settleActionState(press.actionId, outcome === "opened");
      },
    },
  );
  if (!started) {
    cleanup();
    settleActionState(press.actionId, false);
  }
}

const SAVED_OPEN_REFUSAL: Record<"gone" | "away" | "failed", string> = {
  gone: "The saved conversation is no longer in this drive.",
  away: "This drive is not on this device.",
  failed: "keeper could not open this saved conversation right now.",
};
const SAVED_VERIFY_REFUSAL = "This saved conversation could not be verified.";

/** Clear staged open guards when an Inspector live-row open fails or is refused before opening. */
export function clearAboutOpenFailure(actionId?: number): void {
  if (actionId !== undefined) {
    settleActionState(actionId, false);
  }
}

/** Settle staged return/leave guards once `openAboutRow` resolves for `actionId`. */
export function settleAboutOpen(actionId: number, opened: boolean): void {
  settleActionState(actionId, opened);
}

/**
 * Resolve and open a verified saved Chat Log node from `NodeConversations` inside River (story 3.4).
 * Requires a fresh link resolution (never cached positive hits), an active live file
 * binding (`graph.view_node` internal locator + non-empty `entry_id`), the exact `(server, domain,
 * local nodeId)` place, and stay-open leave approval followed by a final synchronous authorization
 * check BEFORE closing or replacing any open file. Resolves `true` only once the transition commits.
 */
export async function openSavedAboutNode(
  target: AboutNodeTarget,
  host: AskDispatchHost,
  onRefuse: (sentence: string) => void,
  options?: OpenSavedAboutOptions,
): Promise<boolean> {
  const stillAlive = (): boolean => {
    if (!host.mounted.current) return false;
    if (document.visibilityState !== "visible" || !document.hasFocus()) return false;
    if (options === undefined) return true;
    if (!options.isCurrent()) return false;
    const now = host.live.current;
    return (
      now.ticket() === options.originTicket && now.authorityGen() === options.originAuthorityGen
    );
  };
  if (!stillAlive()) return false;

  const cur = host.live.current;
  if (
    cur.covered ||
    cur.mapModal ||
    cur.room !== null ||
    (cur.hasRooms && primaryViewStore.getState().view !== RIVER_VIEW) ||
    cur.rawFile.modal ||
    cur.rawFile.door.current?.penDown() ||
    cur.rawFile.door.current?.asking() ||
    underDialog() ||
    document.querySelector("dialog[open]") !== null
  ) {
    return false;
  }
  if (cur.atlas === null || cur.frame === null) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return false;
  }
  const link = nodeLink(target.domain, target.nodeId);
  const parsed = parseKeeperLink(link);
  if (
    parsed?.kind !== "node" ||
    parsed.domain !== target.domain ||
    parsed.node !== target.nodeId ||
    nodeLink(parsed.domain, parsed.node) !== link
  ) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return false;
  }

  const originTicket = options?.originTicket ?? cur.ticket();
  const originAuthorityGen = options?.originAuthorityGen ?? cur.authorityGen();
  const state = await cur.readLink(link, {
    fresh: true,
    server: target.server,
    codeOnlyLog: true,
  });
  if (
    !stillAlive() ||
    host.live.current.ticket() !== originTicket ||
    host.live.current.authorityGen() !== originAuthorityGen
  ) {
    return false;
  }
  if (typeof state === "string") {
    onRefuse(SAVED_OPEN_REFUSAL[state]);
    return false;
  }
  const afterRead = host.live.current;
  if (
    afterRead.atlas === null ||
    state.drive.server !== target.server ||
    state.drive.domain !== target.domain ||
    state.hit.node.kind !== "Resource" ||
    state.hit.node.source !== undefined ||
    (state.hit.node.stands_for !== undefined && state.hit.node.stands_for !== "file")
  ) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return false;
  }
  const exactPlace = afterRead.atlas
    .placesOf(state.hit.node.id)
    .find(
      (place) =>
        place.drive.server === target.server &&
        place.drive.domain === target.domain &&
        place.id === target.nodeId,
    );
  if (exactPlace === undefined) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return false;
  }

  // Prove an actual live file binding (never a graph-only Resource, collection, or external source).
  let view: GraphViewNodeOutput;
  try {
    view = await afterRead.client.call("graph.view_node", {
      target: { server: target.server, domain: target.domain },
      node: target.nodeId,
    });
  } catch (raw: unknown) {
    if (
      !stillAlive() ||
      host.live.current.ticket() !== originTicket ||
      host.live.current.authorityGen() !== originAuthorityGen
    ) {
      return false;
    }
    logCodeOnly("journey.aboutNode.savedOpen", "saved_open_failed");
    onRefuse(isGone(raw) ? SAVED_OPEN_REFUSAL.gone : SAVED_VERIFY_REFUSAL);
    return false;
  }
  if (
    !stillAlive() ||
    host.live.current.ticket() !== originTicket ||
    host.live.current.authorityGen() !== originAuthorityGen
  ) {
    return false;
  }
  const entryId = view.locator?.entry_id?.trim() ?? "";
  if (
    !view.ok ||
    view.lifecycle !== "active" ||
    view.node.id !== target.nodeId ||
    view.node.kind !== "Resource" ||
    view.node.source !== undefined ||
    view.locator?.kind !== "internal" ||
    entryId === ""
  ) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return false;
  }

  // Stay-open approval BEFORE closing or replacing any open file: if the action is invalidated
  // while the leave modal is open, the source file remains open and no target opens.
  const beforeLeave = host.live.current;
  const currentLeaf = beforeLeave.openLeaf;
  const needsLeaveApproval = currentLeaf !== null && !isSamePlace(currentLeaf.place, exactPlace);
  let approvedLeafKey: string | null = null;
  let approvedEditVersion: number | null = null;
  if (needsLeaveApproval) {
    const door = beforeLeave.rawFile.door.current;
    if (door !== null) {
      if (door.penDown() || door.asking()) return false;
      const leafKeyBefore = leafKeyOf(currentLeaf);
      const may = await new Promise<boolean>((resolve) =>
        door.ask(
          () => resolve(true),
          () => resolve(false),
          {
            codeOnlyLog: true,
            onModalFocus: options?.onModalFocus,
          },
        ),
      );
      if (!may || !stillAlive()) return false;
      const afterLeave = host.live.current;
      const afterLeaf = afterLeave.openLeaf;
      const afterDoor = afterLeave.rawFile.door.current;
      if (afterLeaf === null || afterDoor === null || leafKeyOf(afterLeaf) !== leafKeyBefore) {
        return false;
      }
      approvedLeafKey = leafKeyBefore;
      approvedEditVersion = afterDoor.editVersion();
    }
  }

  const finalGuard = (): boolean => {
    if (!stillAlive()) return false;
    const now = host.live.current;
    if (
      now.atlas === null ||
      now.ticket() !== originTicket ||
      now.authorityGen() !== originAuthorityGen ||
      now.covered ||
      now.mapModal ||
      now.room !== null ||
      (now.hasRooms && primaryViewStore.getState().view !== RIVER_VIEW) ||
      now.rawFile.modal ||
      now.rawFile.door.current?.penDown() ||
      now.rawFile.door.current?.asking() ||
      underDialog() ||
      document.querySelector("dialog[open]") !== null
    ) {
      return false;
    }
    if (approvedLeafKey !== null) {
      const nowLeaf = now.openLeaf;
      const nowDoor = now.rawFile.door.current;
      if (
        nowLeaf === null ||
        nowDoor === null ||
        leafKeyOf(nowLeaf) !== approvedLeafKey ||
        nowDoor.editVersion() !== approvedEditVersion
      ) {
        return false;
      }
    }
    if (!now.atlas.drives.some((d) => d.server === target.server && d.domain === target.domain)) {
      return false;
    }
    return now.atlas
      .placesOf(state.hit.node.id)
      .some(
        (place) =>
          place.drive.server === exactPlace.drive.server &&
          place.drive.domain === exactPlace.drive.domain &&
          place.id === exactPlace.id,
      );
  };
  if (!finalGuard()) return false;
  const committed = host.live.current.openViewer(state.hit.node, state.hit.path, "inside", null, {
    place: exactPlace,
    guard: finalGuard,
    ...(approvedLeafKey !== null ? { preApproved: true } : {}),
  });
  return committed !== false;
}

/**
 * Pre-open guard for activating a verified live row in `NodeConversations` (story 3.4):
 * shares held-key release (cancelled on blur), stay-open file leave approval, and the action-scoped
 * Inspector return token with Ask while respecting `options.isCurrent()` across every async boundary.
 */
export async function prepareAboutLiveOpen(
  target: AboutNodeTarget,
  host: AskDispatchHost,
  options?: PrepareAboutLiveOptions | { keyboard?: boolean },
): Promise<boolean> {
  if (!host.mounted.current) return false;
  const start = host.live.current;
  const keyboard = options?.keyboard === true;
  const originTicket =
    options !== undefined && "originTicket" in options ? options.originTicket : start.ticket();
  const originAuthorityGen =
    options !== undefined && "originAuthorityGen" in options
      ? options.originAuthorityGen
      : start.authorityGen();
  const callerCurrent =
    options !== undefined && "isCurrent" in options ? options.isCurrent : undefined;
  const onModalFocus =
    options !== undefined && "onModalFocus" in options ? options.onModalFocus : undefined;
  const actionId =
    (options !== undefined && "actionId" in options ? options.actionId : undefined) ??
    nextAskActionId();
  const stillCurrent = (): boolean =>
    host.mounted.current &&
    document.visibilityState === "visible" &&
    document.hasFocus() &&
    (callerCurrent === undefined || callerCurrent()) &&
    host.live.current.ticket() === originTicket &&
    host.live.current.authorityGen() === originAuthorityGen;

  if (!stillCurrent()) return false;
  const startFocus = start.frame?.focus ?? null;
  const startPlace = start.onPlace;
  const startStanding = start.standing;
  const startFiled = start.filed;
  const startLeafKey = start.openLeaf === null ? null : leafKeyOf(start.openLeaf);

  const waitKeys = start.shell?.conversation?.afterKeysReleased;
  if (keyboard && waitKeys !== undefined) {
    const released = await new Promise<boolean>((resolve) => {
      let settled = false;
      let cancel = () => {};
      const done = (ok: boolean) => {
        if (settled) return;
        settled = true;
        window.removeEventListener("blur", onBlur);
        cancel();
        resolve(ok);
      };
      const onBlur = () => done(false);
      window.addEventListener("blur", onBlur);
      cancel = waitKeys(() => done(true));
    });
    if (!released || !stillCurrent()) {
      return false;
    }
  }

  if (!stillCurrent()) return false;
  const cur = host.live.current;
  if (
    cur.covered ||
    cur.mapModal ||
    cur.room !== null ||
    (cur.hasRooms && primaryViewStore.getState().view !== RIVER_VIEW) ||
    cur.rawFile.modal ||
    cur.rawFile.door.current?.penDown() ||
    cur.rawFile.door.current?.asking() ||
    underDialog() ||
    document.querySelector("dialog[open]") !== null
  ) {
    return false;
  }
  if (
    (cur.frame?.focus ?? null) !== startFocus ||
    cur.onPlace !== startPlace ||
    cur.standing !== startStanding ||
    cur.filed !== startFiled ||
    (cur.openLeaf === null ? null : leafKeyOf(cur.openLeaf)) !== startLeafKey
  ) {
    return false;
  }
  if (
    !cur.inspectorOpen ||
    cur.inspectedAt === null ||
    cur.inspectedAt.drive.server !== target.server ||
    cur.inspectedAt.drive.domain !== target.domain ||
    cur.inspectedAt.id !== target.nodeId
  ) {
    return false;
  }

  const fileDoor = cur.filed && cur.openLeaf !== null ? cur.rawFile.door.current : null;
  if (fileDoor !== null) {
    const may = await new Promise<boolean>((resolve) =>
      fileDoor.ask(
        () => resolve(true),
        () => resolve(false),
        { codeOnlyLog: true, onModalFocus },
      ),
    );
    if (!may || !stillCurrent()) return false;
    const after = host.live.current;
    const afterLeaf = after.openLeaf;
    const afterDoor = after.rawFile.door.current;
    if (
      !after.filed ||
      afterLeaf === null ||
      afterDoor === null ||
      startLeafKey === null ||
      leafKeyOf(afterLeaf) !== startLeafKey ||
      !after.inspectorOpen ||
      after.inspectedAt === null ||
      after.inspectedAt.drive.server !== target.server ||
      after.inspectedAt.drive.domain !== target.domain ||
      after.inspectedAt.id !== target.nodeId
    ) {
      return false;
    }
    fileApproval = {
      actionId,
      leafKey: startLeafKey,
      editVersion: afterDoor.editVersion(),
      originTicket,
      claimedTicket: null,
    };
  }

  const latest = host.live.current;
  if (latest.inspectedAt !== null) {
    returnToken = {
      actionId,
      target: {
        server: target.server,
        domain: target.domain,
        nodeId: target.nodeId,
        title: latest.inspector.current?.model?.node.title ?? "",
        link: nodeLink(target.domain, target.nodeId),
      },
      inspectedId: latest.inspected,
      driveKey: driveKey(latest.inspectedAt.drive),
      expanded: latest.inspectorFull,
      focusSelector: '[data-testid="node-conversations-heading"]',
      departed: false,
      claimedTicket: null,
    };
  }
  return true;
}
