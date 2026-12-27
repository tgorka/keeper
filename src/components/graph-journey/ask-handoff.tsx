/**
 * Lazy pressed handoff runner for Ask about this (story 3.4, A3-REQ-05).
 *
 * Holds full target resolution & validation (`ask-target.ts`), stone/file action builders,
 * Linux `Alt+A` dispatch, held-key queueing, single-flight watchdog & fixed refusals
 * (`ask-about.ts`), open-file leave-guard approval, and Ask-from-Inspector return token.
 */
import { MessageCirclePlus } from "lucide-react";
import type { ReactNode } from "react";
import { underDialog } from "@/lib/chord";
import type { GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { nodeLink, parseKeeperLink } from "@/lib/links/keeper-link";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { askAbout } from "./ask-about";
import { askAboutHint, canAskAbout, claimAskToken, releaseAskToken } from "./ask-gate";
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
  type Place,
  type SearchHit,
} from "./atlas";
import type { FileDoor, OpenFileState, OpenLeaf } from "./open-file/use-open-file";
import type { FileOpenMode } from "./open-file-mode";
import type { PlaceVm } from "./places/contract";
import { isAskAboutKey, isAskAboutRepeat } from "./places/keys";
import type { LinkState } from "./places/links";
import { SEARCH_STONE } from "./search-found";
import type { AboutNodeTarget, JourneyShell } from "./shell-port";
import type { Inspector } from "./use-inspector";

export const ASK_ICON: ReactNode = <MessageCirclePlus className="size-4" aria-hidden />;

const SYNTH = new Set(["", SEARCH_STONE, "journey-place", "journey-came-from"]);

export const leafKeyOf = (leaf: OpenLeaf): string =>
  `${leaf.place.drive.server}\0${leaf.place.drive.domain}\0${leaf.place.id}`;

export const askFileHint = (domain: string, linux: boolean): string =>
  askAboutHint({ domain, linux });

export interface StoneAskAction {
  title: string;
  shortcut?: string;
  icon: ReactNode;
  onAsk(options?: { keyboard?: boolean }): void;
}

export interface ApprovedFileLeave {
  leafKey: string;
  editVersion: number;
  walkTicket: number;
}

export interface InspectorReturnToken {
  target: AskNodeTarget;
  inspectedId: string | null;
  driveKey: string;
  expanded: boolean;
  focusSelector: string | null;
  departed: boolean;
}

export type AskSource =
  | AskNodeResolution
  | { kind: "atlas"; id: string; title: string }
  | { kind: "leaf"; leaf: OpenLeaf }
  | { kind: "focus" };

export interface AskLaunchOptions {
  keyboard?: boolean;
  fromInspector?: boolean;
  fromMenu?: boolean;
  fileOwnsEvent?: boolean;
}

export interface AskLiveContext {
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
  readLink(link: string): Promise<LinkState>;
  openViewer(
    target?: GraphRiverNodeVm,
    leafPath?: readonly GraphRiverNodeVm[],
    mode?: FileOpenMode,
    through?: string | null,
  ): void;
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
  token: symbol;
  source: AskSource;
  keyboard: boolean;
  fromInspector: boolean;
  fromMenu: boolean;
  fileOwnsEvent: boolean;
  startTicket: number;
  startFocus: string | null;
  startPlace: string | null;
  startStanding: boolean;
  startFiled: boolean;
  startLeafKey: string | null;
  startActive: Element | null;
  startFocusSelector: string | null;
}

export interface AskDispatchHost {
  mounted: { current: boolean };
  live: { current: AskLiveContext };
  refuse(sentence: string): void;
}

let returnToken: InspectorReturnToken | null = null;
let fileApproval: ApprovedFileLeave | null = null;
let askTaken = false;
let releaseInstalled = false;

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
    onAsk: (opts?: { keyboard?: boolean }) =>
      launchAsk({ kind: "atlas", id: node.id, title: node.title }, host, cancelRef, opts),
  };
}

export function clearFileApproval(): void {
  fileApproval = null;
}

export function peekFileApproval(walkTicket: number): ApprovedFileLeave | null {
  return fileApproval !== null && fileApproval.walkTicket === walkTicket ? fileApproval : null;
}

export function consumeOrClearApproval(
  expected: ApprovedFileLeave | null,
  leaf: OpenLeaf | null,
  door: FileDoor | null,
  go: () => void,
): boolean {
  const ok =
    expected !== null &&
    fileApproval === expected &&
    leaf !== null &&
    door !== null &&
    leafKeyOf(leaf) === expected.leafKey &&
    door.editVersion() === expected.editVersion;
  fileApproval = null;
  if (ok && door !== null) {
    door.closeApproved(go);
    return true;
  }
  return false;
}

export function onGoPlace(id: string): void {
  if (id === "conversation" && returnToken !== null) {
    returnToken.departed = true;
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
    if (view === COMPANION_VIEW && before.view === RIVER_VIEW && returnToken !== null) {
      returnToken.departed = true;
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
  restore.setFocusAfter(token.focusSelector ?? restore.inspectorFoldSelector);
}

export function resetAskHandoffForTest(): void {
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
  });
}

function resolveSource(snap: AskDispatchSnapshot, cur: AskLiveContext): AskNodeResolution {
  const { source } = snap;
  if (source.kind === "target" || source.kind === "refuse" || source.kind === "none") return source;
  if (source.kind === "atlas") {
    return resolveAtlasNode(source.id, source.title, {
      atlas: cur.atlas,
      hidden: cur.hidden,
      inspectorChoice: { nodeId: cur.inspected, at: cur.inspectedAt, open: cur.inspectorOpen },
    });
  }
  if (source.kind === "leaf") {
    return resolveOpenFileTarget(source.leaf, cur.atlas?.drives);
  }
  return resolveFocus(cur, snap.startActive, snap.fileOwnsEvent);
}

/** Queue held-key release, claim single-flight token, and dispatch Ask. */
export function launchAsk(
  source: AskSource,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
  options: AskLaunchOptions = {},
): void {
  if (source.kind === "none") return;
  if (source.kind === "refuse") {
    host.refuse(source.sentence);
    return;
  }
  const cur = host.live.current;
  const keyboard = options.keyboard === true;
  const fromInspector = options.fromInspector === true;
  const fromMenu = options.fromMenu === true;
  const startActive = document.activeElement;
  const snapBase = {
    source,
    keyboard,
    fromInspector,
    fromMenu,
    fileOwnsEvent: options.fileOwnsEvent === true,
    startTicket: cur.ticket(),
    startFocus: cur.frame?.focus ?? null,
    startPlace: cur.onPlace,
    startStanding: cur.standing,
    startFiled: cur.filed,
    startLeafKey: cur.openLeaf === null ? null : leafKeyOf(cur.openLeaf),
    startActive,
    startFocusSelector:
      fromInspector && startActive instanceof HTMLElement
        ? startActive.dataset.testid === "inspector-ask-about"
          ? '[data-testid="inspector-ask-about"]'
          : ".journey-water-inspector [data-fold]"
        : null,
  };
  cancelRef.current?.();
  cancelRef.current = null;

  const start = () => {
    cancelRef.current = null;
    const token = claimAskToken();
    if (token === null) return;
    runAskDispatch({ ...snapBase, token }, host);
  };

  const waitKeys = cur.shell?.conversation?.afterKeysReleased;
  if (waitKeys !== undefined) {
    let focusOff = () => {};
    const cancelKeys = waitKeys(() => {
      focusOff();
      start();
    });
    if (keyboard && !fromMenu) {
      const drop = () => {
        cancelRef.current?.();
        cancelRef.current = null;
      };
      document.addEventListener("focusin", drop, true);
      focusOff = () => document.removeEventListener("focusin", drop, true);
    }
    cancelRef.current = () => {
      focusOff();
      cancelKeys();
    };
  } else {
    start();
  }
}

/** Single Linux `Alt+A` capture owner for River; returns `true` when the key was handled. */
export function handleRiverAltA(
  event: globalThis.KeyboardEvent,
  host: AskDispatchHost,
  cancelRef: { current: (() => void) | null },
): boolean {
  const cur = host.live.current;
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
    cur.placeHere?.face.draw !== undefined ||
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
  const resolved = resolveFocus(cur, document.activeElement, ownsFile);
  if (resolved.kind === "none") return false;
  markAskTaken();
  event.preventDefault();
  event.stopPropagation();
  launchAsk(resolved.kind === "refuse" ? resolved : { kind: "focus" }, host, cancelRef, {
    keyboard: true,
    fromInspector: document.activeElement?.closest(".journey-water-inspector") != null,
    fileOwnsEvent: ownsFile,
  });
  return true;
}

export function runAskDispatch(snap: AskDispatchSnapshot, host: AskDispatchHost): void {
  const abort = () => {
    releaseAskToken(snap.token);
  };
  if (!host.mounted.current) {
    abort();
    return;
  }
  const cur = host.live.current;
  const conv = cur.shell?.conversation;
  if (snap.keyboard && (document.visibilityState !== "visible" || !document.hasFocus())) {
    abort();
    return;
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
    abort();
    return;
  }
  if (
    cur.ticket() !== snap.startTicket ||
    (cur.frame?.focus ?? null) !== snap.startFocus ||
    cur.onPlace !== snap.startPlace ||
    cur.standing !== snap.startStanding ||
    cur.filed !== snap.startFiled ||
    (cur.openLeaf === null ? null : leafKeyOf(cur.openLeaf)) !== snap.startLeafKey
  ) {
    abort();
    return;
  }
  if (
    snap.keyboard &&
    !snap.fromMenu &&
    snap.startActive !== null &&
    snap.startActive !== document.body &&
    snap.startActive !== document.documentElement &&
    document.activeElement !== snap.startActive
  ) {
    abort();
    return;
  }
  if (!canAskAbout(conv)) {
    abort();
    return;
  }
  const resolved = resolveSource(snap, cur);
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
  if (snap.fromInspector) {
    if (!cur.inspectorOpen) {
      abort();
      return;
    }
    const freshInspector = resolveInspectorTarget(
      cur.inspector.current,
      cur.inspectedAt,
      cur.atlas?.drives,
    );
    if (freshInspector.kind !== "target" || !sameAskTarget(freshInspector.target, target)) {
      abort();
      return;
    }
  }

  const fileDoor = cur.filed && cur.openLeaf !== null ? cur.rawFile.door.current : null;
  const beforeAsk =
    fileDoor === null
      ? undefined
      : async (): Promise<boolean> => {
          const may = await new Promise<boolean>((resolve) =>
            fileDoor.ask(
              () => resolve(true),
              () => resolve(false),
            ),
          );
          if (!may || !host.mounted.current) return false;
          const after = host.live.current;
          const afterLeaf = after.openLeaf;
          const afterDoor = after.rawFile.door.current;
          if (
            after.ticket() !== snap.startTicket ||
            !after.filed ||
            afterLeaf === null ||
            afterDoor === null ||
            snap.startLeafKey === null ||
            leafKeyOf(afterLeaf) !== snap.startLeafKey ||
            !canAskAbout(after.shell?.conversation)
          ) {
            return false;
          }
          const rechecked = validateAskTarget(target, after.atlas?.drives);
          if (rechecked.kind !== "target" || !sameAskTarget(rechecked.target, target)) {
            return false;
          }
          fileApproval = {
            leafKey: snap.startLeafKey,
            editVersion: afterDoor.editVersion(),
            walkTicket: snap.startTicket,
          };
          return true;
        };

  if (snap.fromInspector && cur.inspectedAt !== null) {
    returnToken = {
      target: checked.target,
      inspectedId: cur.inspected,
      driveKey: driveKey(cur.inspectedAt.drive),
      expanded: cur.inspectorFull,
      focusSelector: snap.startFocusSelector,
      departed: false,
    };
  } else {
    returnToken = null;
  }

  const started = askAbout(
    { title: checked.target.title, link: checked.target.link },
    conv,
    (sentence) => {
      fileApproval = null;
      if (returnToken?.departed === false) returnToken = null;
      host.refuse(sentence);
    },
    { token: snap.token, ...(beforeAsk === undefined ? {} : { beforeAsk }) },
  );
  if (!started && returnToken?.departed === false) {
    returnToken = null;
  }
}

const SAVED_OPEN_REFUSAL: Record<"gone" | "away" | "failed", string> = {
  gone: "The saved conversation is no longer in this drive.",
  away: "This drive is not on this device.",
  failed: "keeper could not open this saved conversation right now.",
};
const SAVED_VERIFY_REFUSAL = "This saved conversation could not be verified.";

/** Clear staged open guards when an Inspector live-row open fails or returns `false`. */
export function clearAboutOpenFailure(): void {
  fileApproval = null;
  if (returnToken?.departed === false) returnToken = null;
}

/**
 * Resolve and open a verified saved Chat Log node from `NodeConversations` inside River (story 3.4,
 * A3-REQ-06). Resolves via `places.links.read`, re-verifies server, domain, local nodeId, visit
 * ticket, and live file kind, then opens via `openViewer(hit.node, hit.path, "inside")` with its
 * normal leave guard (never generic `to: "file"` or OS window preference).
 */
export async function openSavedAboutNode(
  target: AboutNodeTarget,
  host: AskDispatchHost,
  onRefuse: (sentence: string) => void,
): Promise<void> {
  if (!host.mounted.current) return;
  const cur = host.live.current;
  if (cur.atlas === null || cur.frame === null) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return;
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
    return;
  }
  const asked = cur.press();
  const state = await cur.readLink(link);
  if (!host.mounted.current || asked !== host.live.current.ticket()) return;
  if (typeof state === "string") {
    onRefuse(SAVED_OPEN_REFUSAL[state]);
    return;
  }
  const after = host.live.current;
  if (
    after.atlas === null ||
    state.drive.server !== target.server ||
    state.drive.domain !== target.domain ||
    state.hit.node.kind === "Collection" ||
    state.hit.node.source !== undefined
  ) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return;
  }
  const matchesLocalId = after.atlas
    .placesOf(state.hit.node.id)
    .some(
      (place) =>
        place.drive.server === target.server &&
        place.drive.domain === target.domain &&
        place.id === target.nodeId,
    );
  if (!matchesLocalId) {
    onRefuse(SAVED_VERIFY_REFUSAL);
    return;
  }
  after.openViewer(state.hit.node, state.hit.path, "inside");
}

/**
 * Pre-open guard for activating a verified live row in `NodeConversations` (story 3.4, A3-REQ-06):
 * shares held-key release (cancelled on blur), open-file leave approval, and the Inspector return
 * token with Ask.
 */
export async function prepareAboutLiveOpen(
  target: AboutNodeTarget,
  host: AskDispatchHost,
  options?: { keyboard?: boolean },
): Promise<boolean> {
  if (!host.mounted.current) return false;
  const start = host.live.current;
  const keyboard = options?.keyboard === true;
  const startTicket = start.ticket();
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
    if (!released || document.visibilityState !== "visible" || !document.hasFocus()) return false;
  }

  if (!host.mounted.current) return false;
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
    cur.ticket() !== startTicket ||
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
      ),
    );
    if (!may || !host.mounted.current) return false;
    const after = host.live.current;
    const afterLeaf = after.openLeaf;
    const afterDoor = after.rawFile.door.current;
    if (
      after.ticket() !== startTicket ||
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
      leafKey: startLeafKey,
      editVersion: afterDoor.editVersion(),
      walkTicket: startTicket,
    };
  }

  const latest = host.live.current;
  if (latest.inspectedAt !== null) {
    returnToken = {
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
    };
  }
  return true;
}
