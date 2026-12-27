/**
 * Which view each registry action belongs to, so that an action of a view this
 * device's home hides is neither offered nor run.
 *
 * The palette, the phone's search and the cheat sheet leave such actions out
 * here; `dispatchPaletteAction`, which the native menu and the tray also reach,
 * refuses them. `null` is an action of no one view. Every action keeper handles
 * is listed: `actions.test.ts` fails on one that is not.
 */
import type { PaletteResultsVm } from "@/lib/ipc/client";
import { type PrimaryView, RIVER_VIEW } from "@/lib/stores/primary-view";

export const ACTION_VIEW: Record<string, PrimaryView | null> = {
  "open-river": RIVER_VIEW,
  "open-home": "home",
  "open-inbox": "inbox",
  "open-archive": "archive",
  "open-agents": "agents",
  "open-approval": "approval",
  "open-bridges": "bridges",
  "open-recording": "recording",
  "open-recordings": "recordings",
  "open-sync": "sync",
  "open-files": "files",
  "open-notes": "notes",
  "open-keeperbook": "keeperbook",
  "open-graph": "graph",
  "open-settings": "settings",
  "recording-start": "recording",
  // Not offered with the rest, but always run: see `dispatchPaletteAction`.
  "recording-stop": "recording",
  "recording-open-folder": "recordings",
  // Any audio file, from Settings too, and its transcript opens in a dialog.
  "transcription-transcribe-file": null,
  "notes-new": "notes",
  "notes-capture": "notes",
  "notes-journal-today": "notes",
  // The panels' shared history, a file's as much as a note's.
  "notes-back": null,
  "notes-forward": null,
  "notes-open": "notes",
  "notes-search": "notes",
  "notes-switch-vault": "notes",
  "voice-toggle-listening": null,
  "new-chat": "inbox",
  "open-search": "inbox",
  "start-export": "inbox",
  "add-account": null,
  "toggle-incognito-global": null,
  "sync-now": null,
  "archive-chat": "inbox",
  "unarchive-chat": "inbox",
  "pin-chat": "inbox",
  "unpin-chat": "inbox",
  "favorite-chat": "inbox",
  "unfavorite-chat": "inbox",
  "mark-read": "inbox",
  "mark-unread": "inbox",
  "toggle-incognito-chat": "inbox",
  "mute-chat": "inbox",
  "mention-only-chat": "inbox",
  "unmute-chat": "inbox",
  "export-chat": "inbox",
};

/** The actions of `items` whose view is not among `hidden`. */
export function offeredActions<T extends { id: string }>(
  items: readonly T[],
  hidden: readonly string[],
): T[] {
  return items.filter((item) => !hidden.includes(ACTION_VIEW[item.id] ?? ""));
}

/** Palette results without the actions of a hidden view, nor chats while Chats is hidden. */
export function offeredResults(
  results: PaletteResultsVm,
  hidden: readonly string[],
): PaletteResultsVm {
  const chats = !hidden.includes("inbox");
  return {
    contacts: chats ? results.contacts : [],
    chats: chats ? results.chats : [],
    actions: offeredActions(results.actions, hidden),
  };
}
