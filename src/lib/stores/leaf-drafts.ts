/**
 * In-memory unsaved drafts for files opened in `LeafViewer` inside the River view
 * (epic-open-and-read, story 1.3; INV-3).
 *
 * Pure zustand store with zero shell/IPC imports so the River chunk and Web UI extension bundle
 * stay free of shell commands (`check:web-extension`). Keyed by `(domain, entryId)` so switching
 * primary views or opening a second file never drops unsaved edits, and storing `baseText` so
 * external changes while away are caught and routed through the conflict path.
 *
 * Drafts and comments are only read here. They are written by the value an editor holds (`holdFile` in
 * `kept-texts.ts`), so that nobody replaces or clears another one's by the name of a file.
 */
import { createStore } from "zustand/vanilla";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import type { NoteId } from "@/lib/notes/gone";
import type { PassageComment } from "@/lib/viewers/comment-types";

/** Unsaved text of one drive file in this run. */
export interface KeptLeafDraft {
  domain: string;
  entryId: string;
  nodeId: string;
  name: string;
  draft: string;
  /** The text the file held when editing began. */
  baseText: string;
  /**
   * Others wrote it in the live file and this person nothing: it is kept, so that no word is lost, and
   * nobody is asked to save what is not theirs.
   */
  others?: boolean;
}

/** Unsaved passage comments waiting beside one drive file in this run (story 1.4, CV/AD-9). */
export interface KeptLeafComments {
  domain: string;
  entryId: string;
  nodeId: string;
  items: readonly PassageComment[];
}

/** The River file workspace that was open when leaving the River view. */
export interface KeptOpenLeaf {
  node: GraphRiverNodeVm;
  place: { drive: DomainVm; id: string };
  path: readonly GraphRiverNodeVm[];
  /** Resolved drive entry id once `LeafViewer` has read `locator.entry_id`. */
  entryId?: string;
  /**
   * The map had no node for it when it was opened: `node` and `place` hold its {@link LeafKey} in place of a
   * node's id (`src/lib/leaf-key.ts`), and no act on a node may use them.
   */
  bare?: true;
  /** The note it is, which the note editor holds and keeps by itself. */
  note?: NoteId;
  /** What the map has got for a `bare` one since. */
  found?: Pick<KeptOpenLeaf, "node" | "place" | "path">;
}

export function leafDraftKey(domain: string, entryId: string): string {
  return `${domain}\0${entryId}`;
}

export interface LeafDraftsState {
  drafts: Readonly<Record<string, KeptLeafDraft>>;
  comments: Readonly<Record<string, KeptLeafComments>>;
  openLeaf: KeptOpenLeaf | null;
  getDraft: (domain: string, entryId: string) => KeptLeafDraft | null;
  listDrafts: () => KeptLeafDraft[];
  getComments: (domain: string, entryId: string) => readonly PassageComment[];
  setOpenLeaf: (leaf: KeptOpenLeaf | null) => void;
  setOpenLeafEntryId: (
    domain: string,
    nodeId: string,
    entryId: string,
    nextNodeId?: string,
  ) => void;
  renameOpenLeaf: (domain: string, nodeId: string, name: string) => void;
  /** Returns `openLeaf` while it still has a kept unsaved draft or unsaved comments. */
  restorableOpenLeaf: () => KeptOpenLeaf | null;
}

const EMPTY_COMMENTS: readonly PassageComment[] = [];

export const leafDraftsStore = createStore<LeafDraftsState>()((set, get) => ({
  drafts: {},
  comments: {},
  openLeaf: null,
  getDraft: (domain, entryId) => get().drafts[leafDraftKey(domain, entryId)] ?? null,
  listDrafts: () => Object.values(get().drafts),
  getComments: (domain, entryId) =>
    get().comments[leafDraftKey(domain, entryId)]?.items ?? EMPTY_COMMENTS,
  setOpenLeaf: (openLeaf) =>
    set((state) => {
      if (
        openLeaf !== null &&
        state.openLeaf !== null &&
        state.openLeaf.place.drive.domain === openLeaf.place.drive.domain &&
        state.openLeaf.place.id === openLeaf.place.id
      ) {
        // One that was opened by its entry may have another by now: a save made it again.
        const keptEntryId =
          openLeaf.entryId === undefined || openLeaf.bare
            ? state.openLeaf.entryId
            : openLeaf.entryId;
        const keptNode =
          openLeaf.node.id === openLeaf.place.id &&
          state.openLeaf.node.id !== state.openLeaf.place.id
            ? { ...openLeaf.node, id: state.openLeaf.node.id }
            : openLeaf.node;
        if (keptEntryId !== openLeaf.entryId || keptNode !== openLeaf.node) {
          return {
            openLeaf: {
              ...openLeaf,
              node: keptNode,
              ...(keptEntryId === undefined ? {} : { entryId: keptEntryId }),
            },
          };
        }
      }
      return { openLeaf };
    }),
  setOpenLeafEntryId: (domain, nodeId, entryId, nextNodeId) =>
    set((state) => {
      const open = state.openLeaf;
      if (
        open === null ||
        open.place.drive.domain !== domain ||
        (open.place.id !== nodeId && open.node.id !== nodeId)
      ) {
        return state;
      }
      // The name of a `bare` one stays: its node is found by the entry.
      const resolvedNodeId = open.bare ? open.node.id : (nextNodeId ?? open.node.id);
      if (open.entryId === entryId && open.node.id === resolvedNodeId) {
        return state;
      }
      return {
        openLeaf: {
          ...open,
          entryId,
          node: resolvedNodeId === open.node.id ? open.node : { ...open.node, id: resolvedNodeId },
        },
      };
    }),
  renameOpenLeaf: (domain, nodeId, name) =>
    set((state) => {
      const open = state.openLeaf;
      if (
        open === null ||
        open.place.drive.domain !== domain ||
        (open.found ?? open).node.id !== nodeId
      ) {
        return state;
      }
      return { openLeaf: { ...open, node: { ...open.node, title: name } } };
    }),
  restorableOpenLeaf: () => {
    const { openLeaf, drafts, comments } = get();
    if (openLeaf === null) return null;
    const domain = openLeaf.place.drive.domain;
    const isIts = (entry: { domain: string; nodeId: string; entryId: string }) =>
      entry.domain === domain &&
      (openLeaf.bare ? entry.entryId === openLeaf.entryId : entry.nodeId === openLeaf.node.id);
    const hasDraft = Object.values(drafts).some(isIts);
    const hasComments = Object.values(comments).some(
      (entry) => isIts(entry) && entry.items.length > 0,
    );
    return hasDraft || hasComments ? openLeaf : null;
  },
}));

/** Test-only: clear all kept file drafts, comments and remembered open leaf. */
export function resetLeafDraftsForTest(): void {
  leafDraftsStore.setState({ drafts: {}, comments: {}, openLeaf: null });
}
