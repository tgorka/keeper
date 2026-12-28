/**
 * Handling `window.show` events from an agent (CV/AD-7, story 3.2).
 *
 * - Marked with keeper's own knowledge of the caller (`by: "mcp" | "cli" | "local"`), never a
 *   caller-supplied name.
 * - Preserves the person's drafts (`leaveKeepingDrafts`), unsaved text, selection and place; one
 *   press on Back restores the original place from before the agent sequence began.
 * - Never steals keyboard focus from somebody typing: if an input/textarea/contenteditable has
 *   focus, or when the foreground rate limit (`bringForward: false`) was reached, the request
 *   waits quietly with a sign (`waiting`) until the person chooses Show or Dismiss.
 * - Several calls in a row: only the latest counts; none piles up windows.
 */
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { type EntryPlace, openOnItsStone, stillHere, withNode } from "@/lib/open-entry";
import { canLandOnRiverNow, forgetNodeRequestOf } from "@/lib/places/requested-place";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { inClient } from "@/lib/stores/companion-inside";
import { type FilesTarget, filesTargetStore } from "@/lib/stores/files-target";
import { hiddenViews } from "@/lib/stores/home";
import {
  hasViewDoor,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import {
  agentShown,
  mountedRiver,
  providePendingRiverRestore,
  type RiverShowSnapshot,
  type WindowShowBy,
  type WindowShowEvent,
} from "./agent-show-river";
import { findInDrives } from "./open-link";

export type { WindowShowBy, WindowShowEvent };

export interface AgentShowReturnTo {
  view: PrimaryView;
  filesTarget: FilesTarget | null;
  river: RiverShowSnapshot | null;
}

export interface AgentShowState {
  /** Waiting quietly with a sign (past foreground rate or person is typing). */
  waiting: WindowShowEvent | null;
  /** Currently shown in keeper's window by an agent. */
  active: WindowShowEvent | null;
  /** Highest sequence number observed so stale/duplicate events are ignored. */
  seenSeq: number;
  /** The person's original place before the first agent show in this sequence. */
  returnTo: AgentShowReturnTo | null;
  /** Pending river restore when returning from another view (e.g. Files -> Journey). */
  pendingRiverRestore: RiverShowSnapshot | null;
  /** Handle an incoming `window.show` event from Rust. */
  receive(event: WindowShowEvent): void;
  /** Apply `event` (immediately or when the person clicks Show on a waiting sign). */
  apply(event: WindowShowEvent): void;
  /** One press leads back to the person's saved place, selection and drafts. */
  goBack(): void;
  /** Dismiss a quiet waiting sign without leaving the current place. */
  dismissWaiting(): void;
  /** Dismiss the active agent mark while staying where the agent showed. */
  dismissActive(): void;
  /** Take any pending river restore once `river-view` mounts. */
  takePendingRiverRestore(): RiverShowSnapshot | null;
}

/** Whether the person currently has keyboard focus in a text-entry control. */
export function isUserTyping(active: Element | null = document.activeElement): boolean {
  if (!(active instanceof HTMLElement)) {
    return false;
  }
  const tag = active.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
    return true;
  }
  if (active.isContentEditable || active.getAttribute("contenteditable") === "true") {
    return true;
  }
  if (active.getAttribute("role") === "textbox" || active.closest(".cm-content") !== null) {
    return true;
  }
  return false;
}

const penDown = (): boolean => mountedRiver()?.penDown() === true;

/** Fixed label for who showed this, strictly from keeper's `WindowShowBy`. */
export function agentShowByLabel(by: WindowShowBy): string {
  switch (by) {
    case "mcp":
      return "an agent (MCP)";
    case "cli":
      return "a local program (CLI)";
    case "local":
      return "keeper";
  }
}

/** Short fixed badge for who showed this. */
export function agentShowByBadge(by: WindowShowBy): string {
  switch (by) {
    case "mcp":
      return "Agent (MCP)";
    case "cli":
      return "Program (CLI)";
    case "local":
      return "Keeper";
  }
}

/** Short keeper-written description of what is waiting to be shown (never HTML). */
export function agentShowSummary(event: WindowShowEvent): string {
  switch (event.kind) {
    case "node":
      return `an item in ${event.domain}`;
    case "path":
      return `a file in ${event.domain}`;
    case "search":
      return `a search in ${event.domain}`;
    case "cypher":
      return `a query in ${event.domain}`;
  }
}

function canShowView(id: string): boolean {
  const registry = shellRegistryStore.getState().registry;
  if (registry === null) {
    // Allow navigation in unit tests or before hydration when the view id is a known desktop view.
    return id === "journey" || id === "files";
  }
  return presentViews(registry, capabilitiesStore.getState(), hiddenViews()).some(
    (candidate) => candidate.id === id,
  );
}

/**
 * Switch to `view` while keeping drafts, honoring any standing room's `holdViewDoor`.
 *
 * When a room holds `viewDoor` and `view` differs from the current view, `Ground`
 * wraps the actual commit in `leaveKeepingDrafts` AFTER `beforeLeave` approves —
 * skipping an outer `leaveKeepingDrafts` prevents blurring `document.activeElement`
 * before the user answers an async unsaved-work prompt, and `onCommit` fires only
 * if and when the switch commits.
 */
function switchViewKeepingDrafts(view: PrimaryView, onCommit?: () => void): void {
  if (hasViewDoor() && primaryViewStore.getState().view !== view) {
    primaryViewStore.getState().setView(view, onCommit);
    return;
  }
  leaveKeepingDrafts(() => primaryViewStore.getState().setView(view, onCommit));
}

/** Monotonic token invalidating in-flight `findInDrives` lookups superseded by a newer apply/Back/dismiss. */
let pendingApplyToken = 0;

/** The show asked for last, however far it came; a file's `may` tells what is its own of the map's requests. */
let coming: { seq: number; may?: () => boolean } | null = null;

/** Where a show that stopped on the way left them: whether they are there still. */
let stopped: (() => boolean) | null = null;

/** The file of an earlier show is not wanted any more; what the person asked for goes on. */
function giveUpComing(): void {
  if (coming?.may !== undefined) forgetNodeRequestOf(coming.may);
  coming = null;
}

/** What waits already, where it came after `event`: the one that is late does not take its place. */
const newer = (waiting: WindowShowEvent | null, event: WindowShowEvent): WindowShowEvent | null =>
  waiting !== null && waiting.seq > event.seq ? waiting : null;

function openPathTarget(
  event: Extract<WindowShowEvent, { kind: "path" }>,
  commitActive: () => void,
  token: number,
  wait: (onTheWay: boolean) => void,
): void {
  const { domain, drive, folder, entryId } = event;
  const known =
    drive !== undefined && folder !== undefined && entryId !== undefined
      ? { domain, drive, folder, entryId }
      : null;
  const still = stillHere();
  const typing = isUserTyping();
  // It takes a while to find the file and to go there: whoever begins to write meanwhile is asked first.
  const may = () => {
    if (token !== pendingApplyToken) return false;
    if ((typing || !isUserTyping()) && !penDown()) return true;
    // It may have led them out of a room and to the folder already.
    wait(true);
    return false;
  };
  coming = { seq: event.seq, may };
  /** It was asked for itself: a file opens, as one a link leads to does. */
  const show = ({ node, bare, ...target }: EntryPlace) => {
    if (token !== pendingApplyToken) return;
    if (!still()) {
      wait(false);
      return;
    }
    if (!may()) return;
    const files = canShowView("files");
    const inFiles = () => {
      if (token !== pendingApplyToken || !files) return;
      switchViewKeepingDrafts("files", () => {
        if (token !== pendingApplyToken) return;
        commitActive();
        filesTargetStore.getState().show({ ...target, open: true });
      });
    };
    const asked = openOnItsStone(
      { ...target, node, bare },
      files ? inFiles : undefined,
      commitActive,
      may,
    );
    if (!asked) inFiles();
  };
  if (known !== null && !canLandOnRiverNow()) {
    show({ ...known, node: null });
    return;
  }
  // Rust may name the place, never the node: that is in the listing of the folder.
  void (known !== null ? withNode(known) : findInDrives(domain, event.path))
    .then((place) => {
      if (place !== null) show(place);
    })
    .catch(logFailure("window.show.path"));
}

export const agentShowStore = createStore<AgentShowState>()((set, get) => ({
  waiting: null,
  active: null,
  seenSeq: 0,
  returnTo: null,
  pendingRiverRestore: null,

  receive(event) {
    const state = get();
    if (event.seq <= state.seenSeq) {
      return;
    }
    set({ seenSeq: event.seq });
    // Never interrupt somebody typing, and never jump forward past the foreground rate limit.
    if (!event.bringForward || isUserTyping() || penDown() || inClient()) {
      set({ waiting: event });
      return;
    }
    get().apply(event);
  },

  apply(event) {
    const token = ++pendingApplyToken;
    const state = get();
    // Keep the person's ORIGINAL place from before the first agent show in a row. One kept for a show
    // that stopped counts no more once they went on from there by themselves.
    const kept = state.active !== null || stopped?.() ? state.returnTo : null;
    giveUpComing();
    coming = { seq: event.seq };
    const returnTo: AgentShowReturnTo = kept ?? {
      view: primaryViewStore.getState().view,
      filesTarget: filesTargetStore.getState().target,
      river: mountedRiver()?.snapshot() ?? null,
    };
    const commitActive = () => {
      if (token !== pendingApplyToken) return;
      set(({ waiting }) => ({
        active: event,
        waiting: newer(waiting, event),
        returnTo,
        pendingRiverRestore: null,
      }));
    };
    if (event.kind === "path") {
      openPathTarget(event, commitActive, token, (onTheWay) => {
        if (onTheWay) stopped = stillHere();
        set(({ waiting }) => ({
          waiting: newer(waiting, event) ?? event,
          // Where they were before it is where Back leads once they let it be shown.
          ...(onTheWay ? { returnTo } : {}),
        }));
      });
    } else if (canShowView(RIVER_VIEW)) {
      switchViewKeepingDrafts(RIVER_VIEW, commitActive);
    } else if (!hasViewDoor() && mountedRiver() !== null) {
      commitActive();
    }
  },

  goBack() {
    const token = ++pendingApplyToken;
    giveUpComing();
    const { returnTo } = get();
    if (returnTo === null) {
      set({ active: null, waiting: null });
      return;
    }
    const { view: targetView, river: riverSnap, filesTarget: filesSnap } = returnTo;
    const go = () => {
      if (token !== pendingApplyToken) return;
      switchViewKeepingDrafts(targetView, () => {
        if (token !== pendingApplyToken) return;
        const host = mountedRiver();
        set({
          active: null,
          waiting: null,
          returnTo: null,
          pendingRiverRestore: host === null ? riverSnap : null,
        });
        if (targetView === "files" && filesSnap !== null) {
          filesTargetStore.getState().show(filesSnap);
        }
        if (riverSnap !== null) host?.restore(riverSnap);
      });
    };
    // The file the agent showed is asked while it can be seen, before a room comes over it.
    const host = primaryViewStore.getState().view === RIVER_VIEW ? mountedRiver() : null;
    if (host !== null && riverSnap !== null) host.leave(riverSnap, go);
    else go();
  },

  dismissWaiting() {
    const { waiting, active } = get();
    // One they let be shown, and is on its way, keeps its sign until it is there.
    if (waiting !== null && waiting.seq === coming?.seq) {
      pendingApplyToken += 1;
      giveUpComing();
    }
    set(active === null ? { waiting: null, returnTo: null } : { waiting: null });
  },

  dismissActive() {
    // The next show, on its way already, is not the one they are done with; it knows where Back leads.
    const { active } = get();
    if (active === null || coming === null || coming.seq === active.seq) pendingApplyToken += 1;
    set({ active: null, returnTo: null });
  },

  takePendingRiverRestore() {
    const snap = get().pendingRiverRestore;
    if (snap !== null) {
      set({ pendingRiverRestore: null });
    }
    return snap;
  },
}));

// The river learns of it through its own port, which a browser can load.
agentShowStore.subscribe(({ active }) => {
  if (agentShown.getState().active !== active) agentShown.setState({ active });
});
providePendingRiverRestore(() => agentShowStore.getState().takePendingRiverRestore());

/** Reset store state between tests. */
export function resetAgentShowForTest(): void {
  pendingApplyToken += 1;
  coming = null;
  stopped = null;
  agentShowStore.setState({
    waiting: null,
    active: null,
    seenSeq: 0,
    returnTo: null,
    pendingRiverRestore: null,
  });
}
