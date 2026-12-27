/**
 * In-memory unsaved drafts for files opened in `LeafViewer` inside the River view
 * (epic-open-and-read, story 1.3; INV-3).
 *
 * Pure zustand store with zero shell/IPC imports so the River chunk and Web UI extension bundle
 * stay free of shell commands (`check:web-extension`). Keyed by `(domain, entryId)` so switching
 * primary views or opening a second file never drops unsaved edits, and storing `baseText` so
 * external changes while away are caught and routed through the conflict path.
 */
import { createStore } from "zustand/vanilla";
import type { DomainVm, GraphRiverNodeVm } from "@/lib/core/gen/operations";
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
}

export function leafDraftKey(domain: string, entryId: string): string {
  return `${domain}\0${entryId}`;
}

export interface LeafDraftsState {
  drafts: Readonly<Record<string, KeptLeafDraft>>;
  comments: Readonly<Record<string, KeptLeafComments>>;
  openLeaf: KeptOpenLeaf | null;
  getDraft: (domain: string, entryId: string) => KeptLeafDraft | null;
  setDraft: (entry: KeptLeafDraft) => void;
  renameDraft: (domain: string, entryId: string, name: string) => void;
  clearDraft: (domain: string, entryId: string) => void;
  listDrafts: () => KeptLeafDraft[];
  getComments: (domain: string, entryId: string) => readonly PassageComment[];
  setComments: (entry: KeptLeafComments) => void;
  clearComments: (domain: string, entryId: string) => void;
  moveComments: (domain: string, fromEntryId: string, toEntryId: string, nodeId: string) => void;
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
  setDraft: (entry) =>
    set((state) => ({
      drafts: { ...state.drafts, [leafDraftKey(entry.domain, entry.entryId)]: entry },
    })),
  renameDraft: (domain, entryId, name) =>
    set((state) => {
      const key = leafDraftKey(domain, entryId);
      const current = state.drafts[key];
      if (current === undefined || current.name === name) return state;
      return { drafts: { ...state.drafts, [key]: { ...current, name } } };
    }),
  clearDraft: (domain, entryId) =>
    set((state) => {
      const key = leafDraftKey(domain, entryId);
      if (!(key in state.drafts)) return state;
      const next = { ...state.drafts };
      delete next[key];
      return { drafts: next };
    }),
  listDrafts: () => Object.values(get().drafts),
  getComments: (domain, entryId) =>
    get().comments[leafDraftKey(domain, entryId)]?.items ?? EMPTY_COMMENTS,
  setComments: (entry) =>
    set((state) => {
      const key = leafDraftKey(entry.domain, entry.entryId);
      if (entry.items.length === 0) {
        if (!(key in state.comments)) return state;
        const next = { ...state.comments };
        delete next[key];
        return { comments: next };
      }
      return { comments: { ...state.comments, [key]: entry } };
    }),
  clearComments: (domain, entryId) =>
    set((state) => {
      const key = leafDraftKey(domain, entryId);
      if (!(key in state.comments)) return state;
      const next = { ...state.comments };
      delete next[key];
      return { comments: next };
    }),
  moveComments: (domain, fromEntryId, toEntryId, nodeId) =>
    set((state) => {
      if (fromEntryId === toEntryId) return state;
      const fromKey = leafDraftKey(domain, fromEntryId);
      const current = state.comments[fromKey];
      if (current === undefined) return state;
      const next = { ...state.comments };
      delete next[fromKey];
      next[leafDraftKey(domain, toEntryId)] = { ...current, entryId: toEntryId, nodeId };
      return { comments: next };
    }),
  setOpenLeaf: (openLeaf) =>
    set((state) => {
      if (
        openLeaf !== null &&
        state.openLeaf !== null &&
        state.openLeaf.place.drive.domain === openLeaf.place.drive.domain &&
        state.openLeaf.place.id === openLeaf.place.id
      ) {
        const keptEntryId =
          openLeaf.entryId === undefined ? state.openLeaf.entryId : openLeaf.entryId;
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
      const resolvedNodeId = nextNodeId ?? open.node.id;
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
      if (open === null || open.place.drive.domain !== domain || open.node.id !== nodeId) {
        return state;
      }
      return { openLeaf: { ...open, node: { ...open.node, title: name } } };
    }),
  restorableOpenLeaf: () => {
    const { openLeaf, drafts, comments } = get();
    if (openLeaf === null) return null;
    const domain = openLeaf.place.drive.domain;
    const id = openLeaf.node.id;
    const hasDraft = Object.values(drafts).some(
      (entry) => entry.domain === domain && entry.nodeId === id,
    );
    const hasComments = Object.values(comments).some(
      (entry) => entry.domain === domain && entry.nodeId === id && entry.items.length > 0,
    );
    return hasDraft || hasComments ? openLeaf : null;
  },
}));

/** Test-only: clear all kept file drafts, comments and remembered open leaf. */
export function resetLeafDraftsForTest(): void {
  leafDraftsStore.setState({ drafts: {}, comments: {}, openLeaf: null });
}
