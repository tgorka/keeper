/**
 * What the host of an open file says to the frame's bar (`HostSaid`): what its own head says in a window
 * or over a small map, as data. Pure, so that every state of a file has its words here and a test.
 */
import {
  AppWindow,
  History,
  MessageSquarePlus,
  MessagesSquare,
  Pencil,
  RefreshCw,
  Save,
  Trash2,
} from "lucide-react";
import { peerColorFor } from "@/components/viewers/live/live-colors";
import type { LiveFileState } from "@/components/viewers/live/live-file";
import { isPageName, PAGE_EXTENSION } from "@/lib/keeperbook/page-name";
import type { FileControl, FilePerson, FileState } from "@/lib/viewers/file-frame";
import { extensionOf } from "@/lib/viewers/registry";
import type { HostSaid } from "./frame-store";

const ICON = "size-4";

export interface LeafNow {
  /** What the map calls it, and the file's own name. */
  title: string;
  fileName: string;
  /** A page of Keeperbook, one too that lost the ending of its name. */
  page: boolean;
  /** It is a text, and here to be read. */
  text: boolean;
  /** This person may write it here; `canSave` while something is to be kept. */
  savable: boolean;
  canSave: boolean;
  dirty: boolean;
  saving: boolean;
  /** Keeping it was refused, or it changed under them: said in full under the bar. */
  refused: boolean;
  live: LiveFileState | null;
  /** It has an entry of a drive: it can be renamed, deleted and has versions. */
  managed: boolean;
  /** Nothing may be changed from here (`lib/viewers/may-change.ts`): it is neither renamed nor deleted. */
  fixed?: boolean;
  /** The map has no node for it, which a rename and a delete are of: neither is offered. */
  bare?: boolean;
  versionsOpen: boolean;
  commentsOpen: boolean;
  comments: number;
  selected: boolean;
  windows: boolean;
  modal: boolean;
  onlyFull: boolean;
}

export interface LeafActs {
  save(): void;
  versions(): void;
  comment(): void;
  comments(): void;
  reload(): void;
  rename(): void;
  remove(): void;
  window(): void;
}

export function leafState(now: LeafNow): FileState | null {
  if (!now.text) return null;
  if (now.saving) return { words: "Saving…", lamp: "working" };
  if (now.dirty) {
    return now.refused ? { words: "Not saved", lamp: "fault" } : { words: "Unsaved", lamp: "idle" };
  }
  return now.savable ? { words: "Saved", lamp: "live" } : { words: "Read only", lamp: "idle" };
}

/** One of each person, though they have the file open in two windows. */
export function leafPeople(live: LiveFileState | null): FilePerson[] {
  if (live === null || !live.active) return [];
  const people = new Map<string, FilePerson>();
  for (const { actorId, displayName } of live.peers) {
    // One token: under the river's ground it has its night value (`open-file.css`).
    const { bg } = peerColorFor(actorId);
    people.set(actorId, { id: actorId, name: displayName, ink: { light: bg, dark: bg } });
  }
  return [...people.values()];
}

export function leafSays(now: LeafNow, acts: LeafActs): HostSaid {
  const controls: FileControl[] = [];
  if (now.savable) {
    controls.push({
      id: "save",
      label: "Save",
      text: "Save",
      icon: <Save className={ICON} aria-hidden />,
      strong: true,
      disabled: !now.canSave || now.saving,
      keys: "Control+S",
      run: acts.save,
    });
  }
  controls.push({
    id: "versions",
    label: "Versions",
    text: "Versions",
    icon: <History className={ICON} aria-hidden />,
    pressed: now.versionsOpen,
    disabled: !now.managed,
    run: acts.versions,
  });
  // A comment is for a conversation, and there is none where nothing is changed.
  if (now.text && now.fixed !== true) {
    controls.push(
      {
        id: "comment",
        label: "Comment on selection",
        icon: <MessageSquarePlus className="size-3.5" aria-hidden />,
        group: "comments",
        at: "more",
        disabled: !now.selected,
        keys: "Alt+Shift+C",
        run: acts.comment,
      },
      {
        id: "comments",
        label: now.comments > 0 ? `Comments (${now.comments})` : "Comments",
        icon: <MessagesSquare className="size-3.5" aria-hidden />,
        group: "comments",
        at: "more",
        opens: "dialog",
        run: acts.comments,
      },
    );
  }
  controls.push({
    id: "reload",
    label: "Reload file",
    icon: <RefreshCw className="size-3.5" aria-hidden />,
    group: "open",
    at: "more",
    run: acts.reload,
  });
  if (now.windows) {
    controls.push({
      id: "window",
      label: "Open in a window",
      icon: <AppWindow className="size-3.5" aria-hidden />,
      group: "open",
      at: "more",
      run: acts.window,
    });
  }
  if (now.fixed !== true && now.bare !== true)
    controls.push(
      {
        id: "rename",
        label: "Rename…",
        icon: <Pencil className="size-3.5" aria-hidden />,
        group: "file",
        at: "more",
        disabled: !now.managed,
        run: acts.rename,
      },
      {
        id: "delete",
        label: "Delete…",
        icon: <Trash2 className="size-3.5" aria-hidden />,
        group: "file",
        at: "more",
        disabled: !now.managed,
        run: acts.remove,
      },
    );
  // As in its row: what lies in a page's file is no matter of the person's.
  const badge = now.page || isPageName(now.fileName) ? PAGE_EXTENSION : extensionOf(now.fileName);
  return {
    title: { text: now.title },
    fileName: now.fileName,
    badge: badge === null || badge.length > 5 ? null : badge.toUpperCase(),
    state: leafState(now),
    people: leafPeople(now.live),
    controls,
    modal: now.modal,
    onlyFull: now.onlyFull,
  };
}
