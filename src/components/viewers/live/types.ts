/**
 * Type-only contract shared between the lazy live co-editing module (`src/components/viewers/live/`)
 * and the file viewers (`text-editor-host.ts`, `text-viewer.tsx`, `markdown-preview.ts`,
 * `raw-rendered-view.tsx`, `leaf-viewer.tsx`).
 *
 * Erased completely at build time so non-live viewers pay zero bytes.
 */
import type { ChangeSet } from "@codemirror/state";

export type LiveJoinStatus =
  | "live"
  | "read_only"
  | "too_large"
  | "not_text"
  | "too_many_open"
  | "offline"
  | "unsupported"
  | "unavailable";

export type LiveRole = "editor" | "reader" | "none";

export interface LivePeerCursor {
  readonly actorId: string;
  readonly clientId: string;
  readonly displayName: string;
  readonly anchor: number | null;
  readonly head: number | null;
}

export interface LiveSplice {
  readonly from: number;
  readonly to: number;
  readonly insert: string;
}

/** Bridge handed into `TextEditorSurface` and `MarkdownPane` when a file is live. */
export interface LiveEditorBridge {
  /** Whether the local user can push live edits to the core (false for readers or lost role). */
  readonly canWrite: boolean;
  /** Other people currently present in this file (already mapped into view coordinates). */
  readonly peers: readonly LivePeerCursor[];
  /** Report a local CodeMirror `ChangeSet` (used by `CollabDocState` OT bookkeeping). */
  onEditChange(change: ChangeSet): void;
  /**
   * The person composes a word, which {@link onEditChange} brings only once it is whole. Called before the editor says that its
   * text is another one: until then they alone know that the letters are theirs.
   */
  onComposing(): void;
  /** Report local cursor/selection in view UTF-16 offsets, or `null` when unfocused. */
  onCursor(anchor: number | null, head: number | null): void;
  /** Flush pending coalesced edits immediately (blur / close / save). */
  onBlur(): void;
  /** Undo ONLY this person's own edits via Rust `yrs::UndoManager`. */
  onUndo(): void;
  /** Redo ONLY this person's own undone edits via Rust `yrs::UndoManager`. */
  onRedo(): void;
  /** Subscribe to incoming mapped remote `ChangeSet`s from `CollabDocState`. */
  subscribeRemoteChange?(listener: (change: ChangeSet) => void): () => void;
}

/** Snapshot of one open live file session presented to the UI. */
export interface LiveFileState {
  readonly status: LiveJoinStatus;
  readonly role: LiveRole;
  readonly liveKey: string | null;
  readonly active: boolean;
  readonly dirty: boolean;
  readonly canUndo: boolean;
  readonly canRedo: boolean;
  readonly noEligibleWriter: boolean;
  readonly linkState: string;
  readonly outboxPending: number;
  readonly peers: readonly LivePeerCursor[];
  readonly refusedCode: string | null;
  readonly refusedPending: boolean;
  readonly message: string | null;
  readonly closed: boolean;
  readonly roleLost: boolean;
  /** The revision of the drive's file this live text was last seen to come from. */
  readonly baseRevision: string | null;
}
