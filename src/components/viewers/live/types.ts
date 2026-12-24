/**
 * Type-only contract shared between the lazy live co-editing module (`src/components/viewers/live/`)
 * and the file viewers (`text-editor-host.ts`, `text-viewer.tsx`, `markdown-preview.ts`,
 * `raw-rendered-view.tsx`, `leaf-viewer.tsx`).
 *
 * Erased completely at build time so non-live viewers pay zero bytes.
 */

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
  /** Whether the local user can edit (false for readers / lost role). */
  readonly canWrite: boolean;
  /** Other people currently present in this file. */
  readonly peers: readonly LivePeerCursor[];
  /** Report incremental UTF-16 splices produced by local typing. */
  onEdit(splices: readonly LiveSplice[]): void;
  /** Report local cursor/selection in UTF-16 offsets, or `null` when unfocused. */
  onCursor(anchor: number | null, head: number | null): void;
  /** Flush pending coalesced edits immediately (blur / close / save). */
  onBlur(): void;
  /** Undo ONLY this person's own edits via Rust `yrs::UndoManager`. */
  onUndo(): void;
  /** Redo ONLY this person's own undone edits via Rust `yrs::UndoManager`. */
  onRedo(): void;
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
  readonly message: string | null;
  readonly closed: boolean;
  readonly roleLost: boolean;
}
