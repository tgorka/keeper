/**
 * Going to a view a person asked for, where this device's home may hide it.
 *
 * The one rule every action, shortcut and notification shares: ask before
 * acting. A hidden view is said in one sentence and nothing else happens — the
 * person stays where they are, and what the action would have done is not done
 * out of sight. Only what is *hidden* is asked here; a view a capability leaves
 * out is gated where it always was (AD-27).
 */
import { toast } from "sonner";
import { hiddenViews } from "@/lib/stores/hidden-views";
import { type PrimaryView, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";

/**
 * Each view's name, as the shell registry titles it. Spelled here because quick
 * capture shares this code and may not read the registry (A-15);
 * `go-to-view.test.ts` holds the two together.
 */
export const VIEW_NAME: Record<PrimaryView, string> = {
  home: "Home",
  inbox: "Chats",
  archive: "Archive",
  agents: "Agents",
  approval: "Approvals",
  bridges: "Bridges",
  recording: "Recording",
  recordings: "Recordings",
  sync: "Sync",
  files: "Files",
  notes: "Notes",
  keeperbook: "Keeperbook",
  graph: "Graph",
  settings: "Settings",
};

/** What a person reads when they ask for something of a hidden view. */
export function hiddenViewSentence(view: PrimaryView): string {
  const name = view === RIVER_VIEW ? "River" : VIEW_NAME[view];
  return `keeper does not show ${name} on this device.`;
}

/** Whether `view` is not hidden; when it is, the person is told so. */
export function viewIsThere(view: PrimaryView): boolean {
  if (!hiddenViews().includes(view)) {
    return true;
  }
  // One id: pressing again replaces the notice rather than stacking another.
  toast(hiddenViewSentence(view), { id: "hidden-view" });
  return false;
}

/**
 * Go to `view` and answer `true`, or say that it is hidden and answer `false`.
 * `onCommit`, when given, runs only once the view switch actually commits
 * (after any standing room's `holdViewDoor` approves).
 */
export function goToView(view: PrimaryView, onCommit?: () => void): boolean {
  if (!viewIsThere(view)) {
    return false;
  }
  primaryViewStore.getState().setView(view, onCommit);
  return true;
}

/** Go back to the root: the Inbox, or Home where this device's home hides the Inbox. */
export function goToRootView(): void {
  primaryViewStore.getState().setView(hiddenViews().includes("inbox") ? "home" : "inbox");
}
