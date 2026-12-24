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

/** Unsaved text of one drive file in this run. */
export interface KeptLeafDraft {
  domain: string;
  entryId: string;
  nodeId: string;
  name: string;
  draft: string;
  /** The text the file held when editing began. */
  baseText: string;
}

/** The River file workspace that was open when leaving the River view. */
export interface KeptOpenLeaf {
  node: GraphRiverNodeVm;
  place: { drive: DomainVm; id: string };
  path: readonly GraphRiverNodeVm[];
}

export function leafDraftKey(domain: string, entryId: string): string {
  return `${domain}\0${entryId}`;
}

export interface LeafDraftsState {
  drafts: Readonly<Record<string, KeptLeafDraft>>;
  openLeaf: KeptOpenLeaf | null;
  getDraft: (domain: string, entryId: string) => KeptLeafDraft | null;
  setDraft: (entry: KeptLeafDraft) => void;
  renameDraft: (domain: string, entryId: string, name: string) => void;
  clearDraft: (domain: string, entryId: string) => void;
  listDrafts: () => KeptLeafDraft[];
  setOpenLeaf: (leaf: KeptOpenLeaf | null) => void;
  renameOpenLeaf: (domain: string, nodeId: string, name: string) => void;
  /** Returns `openLeaf` only while it still has a kept unsaved draft. */
  restorableOpenLeaf: () => KeptOpenLeaf | null;
}

export const leafDraftsStore = createStore<LeafDraftsState>()((set, get) => ({
  drafts: {},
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
  setOpenLeaf: (openLeaf) => set({ openLeaf }),
  renameOpenLeaf: (domain, nodeId, name) =>
    set((state) => {
      const open = state.openLeaf;
      if (open === null || open.place.drive.domain !== domain || open.node.id !== nodeId) {
        return state;
      }
      return { openLeaf: { ...open, node: { ...open.node, title: name } } };
    }),
  restorableOpenLeaf: () => {
    const { openLeaf, drafts } = get();
    if (openLeaf === null) return null;
    const hasDraft = Object.values(drafts).some(
      (entry) => entry.domain === openLeaf.place.drive.domain && entry.nodeId === openLeaf.node.id,
    );
    return hasDraft ? openLeaf : null;
  },
}));

/** Test-only: clear all kept file drafts and remembered open leaf. */
export function resetLeafDraftsForTest(): void {
  leafDraftsStore.setState({ drafts: {}, openLeaf: null });
}
