/**
 * Primary-view switch (Story 4.2).
 *
 * A tiny vanilla zustand store created at module load *outside* React so the
 * sidebar can switch which window the chat-list pane renders — the Unified Inbox
 * or the Archive — without prop-drilling. Pure UI state; nothing here is a source
 * of truth for domain state (the inbox/archive split is computed in Rust).
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { PrimaryView } from "@/lib/ipc/gen/PrimaryView";

/**
 * Which primary window the shell renders: the Unified Inbox, the Archive, the
 * Bridges surface (Story 6.1), the Approval Pane (Story 7.3), the Recording
 * view (Story 16.3), the Recordings browser (Story 42.3), the Sync view (Story
 * 32.5), the Files tab (Story 43.8), the Notes view (Story 37.1), or Settings.
 * "inbox"/"archive" pick which window the chat-list pane shows; "bridges",
 * "approval", "recording", "recordings", "sync", "files", "notes" and
 * "settings" each replace the chat-list + conversation cluster entirely.
 *
 * Settings joined this list rather than staying a dialog because it is a place
 * you go and stay, not a question you answer and dismiss — and a modal covers the
 * app, which is wrong for a surface whose Sync section you read *while* watching a
 * folder work.
 *
 * "recordings" (the browser over every session ever recorded) is a sibling of
 * "recording" (the capture surface) rather than a tab inside it: the epic calls
 * it a browser, and a browser buried under the capture settings is a browser
 * nobody opens. Both are gated on the same `recording` capability — a browser
 * for recordings you cannot make is a puzzle, not a surface.
 *
 * "files" is a sibling of "sync" for the same reason and rides the same `sync`
 * capability: Sync answers "is this folder working", Files answers "what is in
 * it", and folding the second into the first would bury a browser under a
 * diagnostics pane. Where folder sync cannot run there is no synced folder to
 * browse, so the entry is absent rather than empty.
 *
 * "tasks" is the third surface over that same `sync` capability (Epic 57,
 * FR-351, FR-352, AD-137). It answers a question neither of the other two does:
 * *which host will actually run this, and when*. It is its own view rather than
 * a tab inside Sync because the schedule is host-wide — a task can belong to the
 * machine and to no folder at all — so a per-folder pane has nowhere to put it.
 *
 * "agents" is the third chat-list window: the rooms agents speak in, kept out
 * of the Inbox so a running agent's stream never buries a person's chats.
 *
 * "home" is the first view, always present: the drives this person may open. It
 * is not where keeper starts, except where this device's home hides the Inbox —
 * `home.ts` then leaves "inbox", like any hidden view, for the first present one.
 *
 * The union is generated from the `app` module's `PrimaryView` enum in
 * `keeper-app-api` (story 124.1), the ids its view contributions carry, so the
 * frontend's list and the declared one cannot differ.
 */
export type { PrimaryView };

/**
 * The graph module's River view id (`keeper_graph_api::JOURNEY_VIEW`). Contributed outside
 * `keeper-app-api`'s static enum once domains bind, and opened at launch on desktops unless
 * `ui.start_view` chooses otherwise (epic-open-and-read, C1-REQ-08).
 */
export const RIVER_VIEW = "journey" as PrimaryView;

/**
 * The companion's own view (D-120): the shell draws it, no module contributes it and no home can hide it.
 */
export const COMPANION_VIEW = "companion" as PrimaryView;

export interface PrimaryViewState {
  /** The active primary view; initial fallback before the launch rule lands on the River. */
  view: PrimaryView;
  /**
   * Switch the active primary view. When `onCommit` is given, it runs only once the
   * switch commits (after any standing room's `holdViewDoor` approves, or immediately
   * when no door is held or `view` is already active).
   */
  setView: (view: PrimaryView, onCommit?: () => void) => void;
}

let legacySessionsRedirect: (() => void) | null = null;

/** Register the C2-REQ-16 handler that routes a legacy `"sessions"` view to Companion on the river. */
export function registerLegacySessionsRedirect(handler: () => void): void {
  legacySessionsRedirect = handler;
}

/**
 * What stands between a press and another view: the room the view stands in (D-123) asks the view first, and then lets `go`. While
 * nobody has to be asked it goes at once. `view` is where `go` leads, and `hasCommit` is true when the caller attached an `onCommit`
 * payload (e.g. a superseding `window.show` or `openOnRiver`) so a pending `toMap` leave is replaced instead of treated as a plain return.
 * Every way to a view leads through {@link PrimaryViewState.setView}, so none passes it by.
 */
type ViewDoor = (go: () => void, view: PrimaryView, hasCommit: boolean) => void;
let viewDoor: ViewDoor | null = null;

/** Holds the way to another view until the answer is called. */
export function holdViewDoor(door: ViewDoor): () => void {
  viewDoor = door;
  return () => {
    if (viewDoor === door) viewDoor = null;
  };
}

/** Whether a standing room currently holds the view door (`beforeLeave` + `leaveKeepingDrafts`). */
export function hasViewDoor(): boolean {
  return viewDoor !== null;
}

const askedFor = new Set<() => void>();

/**
 * Hears that somebody asked for a view, also for the one that stands already, which changes nothing: a start that is on its way to
 * another one stays with them then (`use-launch-into-agents.ts`). The answer ends it.
 */
export function hearViewAsked(hear: () => void): () => void {
  askedFor.add(hear);
  return () => {
    askedFor.delete(hear);
  };
}

/** For whoever does not set the view that stands already. {@link PrimaryViewState.setView} says it itself. */
export const viewAsked = (): void => {
  for (const hear of [...askedFor]) hear();
};

/** The vanilla store instance, created once at module load and shared app-wide. */
export const primaryViewStore = createStore<PrimaryViewState>()((set, get) => ({
  view: "inbox",
  setView: (view, onCommit) => {
    viewAsked();
    if ((view as string) === "sessions") {
      if (legacySessionsRedirect !== null) {
        legacySessionsRedirect();
      } else {
        set({ view: RIVER_VIEW });
      }
      return;
    }
    const go = () => {
      set({ view });
      if (get().view === view) onCommit?.();
    };
    if (viewDoor === null || get().view === view) go();
    else viewDoor(go, view, onCommit !== undefined);
  },
}));

/** Subscribe to the active primary view. */
export function usePrimaryView(): PrimaryView {
  return useStore(primaryViewStore, (s) => s.view);
}
