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
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { type FilesTarget, filesTargetStore, showEntryInFiles } from "@/lib/stores/files-target";
import { hiddenViews } from "@/lib/stores/home";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import { findInDrives } from "./open-link";

/** Who asked keeper to show something, as keeper's dispatcher knows it. */
export type WindowShowBy = "mcp" | "cli" | "local";

/** One verified `window.show` event from keeper's core host. */
export type WindowShowEvent =
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "node";
      node: string;
    }
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "path";
      path: string;
      drive?: string;
      folder?: string;
      entryId?: string;
    }
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "search";
      query: string;
    }
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "cypher";
      query: string;
    };

/** Opaque river snapshot captured by `river-view.tsx` and handed back verbatim on Back. */
export type RiverShowSnapshot = unknown;

export interface RiverShowHost {
  snapshot(): RiverShowSnapshot;
  restore(snapshot: RiverShowSnapshot): void;
}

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

let riverHost: RiverShowHost | null = null;

/** Register the mounted `river-view` snapshot/restore hooks (detached windows never register). */
export function registerRiverShowHost(host: RiverShowHost | null): () => void {
  riverHost = host;
  return () => {
    if (riverHost === host) {
      riverHost = null;
    }
  };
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

function switchViewKeepingDrafts(view: PrimaryView): void {
  if (primaryViewStore.getState().view !== view) {
    leaveKeepingDrafts(() => primaryViewStore.getState().setView(view));
  }
}

function openPathTarget(event: Extract<WindowShowEvent, { kind: "path" }>): void {
  if (!canShowView("files")) {
    return;
  }
  if (event.drive !== undefined && event.folder !== undefined && event.entryId !== undefined) {
    const place: Omit<FilesTarget, "seq"> = {
      domain: event.domain,
      drive: event.drive,
      folder: event.folder,
      entryId: event.entryId,
    };
    leaveKeepingDrafts(() => showEntryInFiles(place));
    return;
  }
  void findInDrives(event.domain, event.path)
    .then((place) => {
      if (place === null) return;
      // Only apply if this event is still the active one.
      if (agentShowStore.getState().active?.seq !== event.seq) return;
      leaveKeepingDrafts(() => showEntryInFiles(place));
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
    if (!event.bringForward || isUserTyping()) {
      set({ waiting: event });
      return;
    }
    get().apply(event);
  },

  apply(event) {
    const state = get();
    // Keep the person's ORIGINAL place from before the first agent show in a row.
    const returnTo: AgentShowReturnTo = state.returnTo ?? {
      view: primaryViewStore.getState().view,
      filesTarget: filesTargetStore.getState().target,
      river: riverHost?.snapshot() ?? null,
    };
    // Always preserve drafts on the current view (including editors on the same view).
    leaveKeepingDrafts(() => {
      set({
        active: event,
        waiting: null,
        returnTo,
        pendingRiverRestore: null,
      });
    });
    if (event.kind === "path") {
      openPathTarget(event);
    } else if (canShowView("journey")) {
      switchViewKeepingDrafts("journey" as PrimaryView);
    }
  },

  goBack() {
    const { returnTo } = get();
    if (returnTo === null) {
      set({ active: null, waiting: null });
      return;
    }
    const targetView = returnTo.view;
    const riverSnap = returnTo.river;
    const filesSnap = returnTo.filesTarget;
    set({
      active: null,
      waiting: null,
      returnTo: null,
      pendingRiverRestore: riverHost === null ? riverSnap : null,
    });
    switchViewKeepingDrafts(targetView);
    if (targetView === "files" && filesSnap !== null) {
      filesTargetStore.getState().show({
        domain: filesSnap.domain,
        drive: filesSnap.drive,
        folder: filesSnap.folder,
        entryId: filesSnap.entryId,
      });
    }
    if (riverSnap !== null && riverHost !== null) {
      riverHost.restore(riverSnap);
    }
  },

  dismissWaiting() {
    set({ waiting: null });
  },

  dismissActive() {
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

/** Reset store state between tests. */
export function resetAgentShowForTest(): void {
  agentShowStore.setState({
    waiting: null,
    active: null,
    seenSeq: 0,
    returnTo: null,
    pendingRiverRestore: null,
  });
}
