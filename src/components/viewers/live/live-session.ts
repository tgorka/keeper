/**
 * Lazy live collaborative file session controller (story 6.6, C6-REQ-14, -15, CV/AD-12).
 *
 * Loaded ONLY via dynamic `import()` when a text file opens on a domain whose server supports live
 * files. Never logs file characters or stores file text in settings.
 */
import type { CoreClient } from "@/lib/core";
import type {
  LiveEditorBridge,
  LiveFileState,
  LiveJoinStatus,
  LivePeerCursor,
  LiveRole,
  LiveSplice,
} from "./types";

/** Coalescing window matching Rust (`DEFAULT_COALESCE_WINDOW` = 250 ms). */
export const LIVE_COALESCE_MS = 250;

/** Plain-English sentences for every live file state and refusal (C6-REQ-14, -15). */
export const LIVE_MESSAGES = {
  tooLarge: "This file is larger than 512 KiB and is edited normally rather than live.",
  readOnly: "You have read-only access and are watching live changes.",
  roleLost:
    "Your permission to edit this file was removed. Your unsaved edits stay on screen so you can copy them.",
  noEligibleWriter:
    "Nobody who can save this file still has edit permission. The file stays open and unsaved here — save it if your role is restored, or copy your text.",
  offline: "Offline — your edits stay here and will merge when you reconnect.",
  entryDeleted:
    "This file was removed from the drive. Your text stays open and unsaved here so nothing is lost.",
  htmlSourceNotice:
    "Live HTML is edited as source so everyone edits the same text. Switch to Source to type.",
} as const;

export interface LiveJoinUnsaved {
  readonly baseText: string;
  readonly draftText: string;
}

export interface LiveLeaveResult {
  readonly text: string;
  readonly savedText: string;
  readonly dirty: boolean;
  readonly baseRevision: string;
  readonly closed: boolean;
  readonly message: string | null;
}

export interface LiveCheckpointResult {
  readonly checkpointed: boolean;
  readonly mergedOutside: boolean;
  readonly baseRevision: string;
  readonly text: string;
  readonly dirty: boolean;
  readonly noEligibleWriter: boolean;
  readonly message: string | null;
}

interface RawLivePeer {
  actor_id: string;
  client_id: string;
  display_name: string;
  anchor?: number | null;
  head?: number | null;
}

export interface RawLiveJoinAnswer {
  status: LiveJoinStatus;
  role: LiveRole;
  live_key?: string | null;
  text?: string | null;
  base_revision?: string | null;
  dirty: boolean;
  can_undo: boolean;
  can_redo: boolean;
  no_eligible_writer: boolean;
  link_state: string;
  peers: RawLivePeer[];
  doc_version: number;
  message?: string | null;
}

interface RawLiveEditAnswer {
  doc_version: number;
  dirty: boolean;
  can_undo: boolean;
  can_redo: boolean;
  flushed: boolean;
  outbox_pending: number;
  refused_code?: string | null;
  message?: string | null;
}

interface RawLiveUndoAnswer {
  changed: boolean;
  text: string;
  doc_version: number;
  dirty: boolean;
  can_undo: boolean;
  can_redo: boolean;
}

interface RawLiveCheckpointAnswer {
  checkpointed: boolean;
  merged_outside: boolean;
  base_revision: string;
  text: string;
  doc_version: number;
  dirty: boolean;
  no_eligible_writer: boolean;
  message?: string | null;
}

interface RawLiveLeaveAnswer {
  text: string;
  saved_text: string;
  dirty: boolean;
  base_revision: string;
  closed: boolean;
  message?: string | null;
}

interface RawLiveFollowEvent {
  doc_version: number;
  text_changed: boolean;
  text?: string | null;
  base_revision: string;
  dirty: boolean;
  role: LiveRole;
  can_undo: boolean;
  can_redo: boolean;
  no_eligible_writer: boolean;
  link_state: string;
  outbox_pending: number;
  peers: RawLivePeer[];
  refused_code?: string | null;
  message?: string | null;
  closed: boolean;
  role_lost: boolean;
}

function mapPeers(raw: readonly RawLivePeer[] | undefined): LivePeerCursor[] {
  if (!raw || raw.length === 0) return [];
  return raw.map((p) => ({
    actorId: p.actor_id,
    clientId: p.client_id,
    displayName: p.display_name,
    anchor: p.anchor ?? null,
    head: p.head ?? null,
  }));
}

function emptyState(status: LiveJoinStatus, message: string | null = null): LiveFileState {
  return {
    status,
    role: "none",
    liveKey: null,
    active: false,
    dirty: false,
    canUndo: false,
    canRedo: false,
    noEligibleWriter: false,
    linkState: "connected",
    outboxPending: 0,
    peers: [],
    refusedCode: null,
    message,
    closed: false,
    roleLost: false,
  };
}

export interface LiveFileSessionCallbacks {
  onState: (state: LiveFileState) => void;
  onRemoteText: (text: string) => void;
}

/**
 * Manages one open live collaborative editing session over `CoreClient`.
 * Coalesces rapid edits (~250 ms) and flushes immediately on blur, save, undo, redo, or leave.
 */
export class LiveFileSession {
  private readonly client: CoreClient;
  private readonly target: { server: string; domain: string };
  private readonly entryId: string;
  private readonly callbacks: LiveFileSessionCallbacks;
  private state: LiveFileState;
  private stopWatch: (() => void) | null = null;
  private pendingSplices: LiveSplice[] = [];
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private cursorTimer: ReturnType<typeof setTimeout> | null = null;
  private lastSentCursor: string | null = null;
  private inFlightEdit: Promise<void> = Promise.resolve();

  private constructor(
    client: CoreClient,
    target: { server: string; domain: string },
    entryId: string,
    initial: LiveFileState,
    callbacks: LiveFileSessionCallbacks,
  ) {
    this.client = client;
    this.target = target;
    this.entryId = entryId;
    this.state = initial;
    this.callbacks = callbacks;
  }

  /**
   * Attaches a `LiveFileSession` to an already-resolved `files.live_join` answer so callers can
   * probe `files.live_join` before loading any live UI or session chunks.
   */
  static attach(
    client: CoreClient,
    target: { server: string; domain: string },
    entryId: string,
    raw: RawLiveJoinAnswer,
    callbacks: LiveFileSessionCallbacks,
  ): { state: LiveFileState; text: string | null; session: LiveFileSession | null } {
    const active =
      (raw.status === "live" || raw.status === "read_only") &&
      raw.live_key !== null &&
      raw.live_key !== undefined;
    const state: LiveFileState = {
      status: raw.status,
      role: raw.role,
      liveKey: raw.live_key ?? null,
      active,
      dirty: raw.dirty,
      canUndo: raw.can_undo,
      canRedo: raw.can_redo,
      noEligibleWriter: raw.no_eligible_writer,
      linkState: raw.link_state,
      outboxPending: 0,
      peers: mapPeers(raw.peers),
      refusedCode: null,
      message: raw.message ?? null,
      closed: false,
      roleLost: false,
    };

    if (!active) {
      return { state, text: raw.text ?? null, session: null };
    }

    const session = new LiveFileSession(client, target, entryId, state, callbacks);
    session.startFollow();
    return { state, text: raw.text ?? null, session };
  }

  /**
   * Attempts to join live editing for `entryId`.
   * Returns both the initial `LiveFileState` (which may be `unsupported`, `too_large`, `offline`,
   * etc.) and the live session handle when active (`live` or `read_only`).
   */
  static async join(
    client: CoreClient,
    target: { server: string; domain: string },
    entryId: string,
    unsaved: LiveJoinUnsaved | null,
    callbacks: LiveFileSessionCallbacks,
  ): Promise<{ state: LiveFileState; text: string | null; session: LiveFileSession | null }> {
    const callRaw = client.call as (op: string, input: unknown) => Promise<unknown>;
    let raw: RawLiveJoinAnswer;
    try {
      raw = (await callRaw("files.live_join", {
        target,
        entry_id: entryId,
        unsaved:
          unsaved !== null ? { base_text: unsaved.baseText, draft_text: unsaved.draftText } : null,
      })) as RawLiveJoinAnswer;
    } catch {
      // Unknown operation or transport unavailable -> treat as unsupported and offer nothing.
      const st = emptyState("unsupported", null);
      return { state: st, text: null, session: null };
    }
    return LiveFileSession.attach(client, target, entryId, raw, callbacks);
  }

  get currentState(): LiveFileState {
    return this.state;
  }

  /** Creates a `LiveEditorBridge` snapshot for the current render. */
  bridge(): LiveEditorBridge {
    return {
      canWrite: this.state.active && this.state.role === "editor" && !this.state.closed,
      peers: this.state.peers,
      onEdit: (splices) => this.enqueueEdits(splices),
      onCursor: (anchor, head) => this.scheduleCursor(anchor, head),
      onBlur: () => {
        void this.flushNow();
      },
      onUndo: () => {
        void this.undo();
      },
      onRedo: () => {
        void this.redo();
      },
    };
  }

  private emit(next: LiveFileState): void {
    this.state = next;
    if (!this.disposed) {
      this.callbacks.onState(next);
    }
  }

  private startFollow(): void {
    const watchRaw = this.client.watch as (
      op: string,
      input: unknown,
      handlers: { onEvent: (ev: RawLiveFollowEvent) => void; onEnd: () => void },
    ) => { started: Promise<void>; stop: () => void };

    const handle = watchRaw(
      "files.live_follow",
      { target: this.target, entry_id: this.entryId },
      {
        onEvent: (ev) => {
          if (this.disposed) return;
          const nextState: LiveFileState = {
            ...this.state,
            role: ev.role,
            dirty: ev.dirty,
            canUndo: ev.can_undo,
            canRedo: ev.can_redo,
            noEligibleWriter: ev.no_eligible_writer,
            linkState: ev.link_state,
            outboxPending: ev.outbox_pending,
            peers: mapPeers(ev.peers),
            refusedCode: ev.refused_code ?? null,
            message: ev.message ?? null,
            closed: ev.closed,
            roleLost: ev.role_lost || this.state.roleLost,
            status:
              ev.link_state === "offline"
                ? "offline"
                : ev.role === "reader"
                  ? "read_only"
                  : this.state.status,
          };
          this.emit(nextState);
          if (ev.text_changed && typeof ev.text === "string") {
            this.callbacks.onRemoteText(ev.text);
          }
        },
        onEnd: () => {},
      },
    );
    handle.started.catch(() => {});
    this.stopWatch = () => handle.stop();
  }

  private enqueueEdits(splices: readonly LiveSplice[]): void {
    if (this.disposed || splices.length === 0) return;
    this.pendingSplices.push(...splices);
    if (this.flushTimer === null) {
      this.flushTimer = setTimeout(() => {
        this.flushTimer = null;
        void this.flush(false);
      }, LIVE_COALESCE_MS);
    }
  }

  /** Immediately pushes any buffered edits to Rust and flushes the Yjs delta to the outbox. */
  async flushNow(): Promise<void> {
    if (this.flushTimer !== null) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
    await this.flush(true);
  }

  private flush(forceFlush: boolean): Promise<void> {
    const splices = this.pendingSplices;
    this.pendingSplices = [];
    if (splices.length === 0 && !forceFlush) {
      return this.inFlightEdit;
    }
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    this.inFlightEdit = this.inFlightEdit.then(async () => {
      if (this.disposed) return;
      try {
        const res = (await callRaw("files.live_edit", {
          target: this.target,
          entry_id: this.entryId,
          splices,
          flush: forceFlush,
        })) as RawLiveEditAnswer;
        if (this.disposed) return;
        const roleLost =
          res.refused_code === "files_live.not_editor" && this.state.role === "editor";
        this.emit({
          ...this.state,
          role: roleLost ? "none" : this.state.role,
          dirty: res.dirty,
          canUndo: res.can_undo,
          canRedo: res.can_redo,
          outboxPending: res.outbox_pending,
          refusedCode: res.refused_code ?? null,
          message: res.message ?? this.state.message,
          roleLost: roleLost || this.state.roleLost,
        });
      } catch {
        // Transport errors surface via link_state / follow stream.
      }
    });
    return this.inFlightEdit;
  }

  private scheduleCursor(anchor: number | null, head: number | null): void {
    if (this.disposed) return;
    const key = `${anchor ?? ""}:${head ?? ""}`;
    if (key === this.lastSentCursor) return;
    if (this.cursorTimer !== null) {
      clearTimeout(this.cursorTimer);
    }
    const send = () => {
      this.cursorTimer = null;
      if (this.disposed) return;
      this.lastSentCursor = key;
      const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
      void callRaw("files.live_presence", {
        target: this.target,
        entry_id: this.entryId,
        anchor,
        head,
      }).catch(() => {});
    };
    if (anchor === null && head === null) {
      send();
    } else {
      this.cursorTimer = setTimeout(send, 50);
    }
  }

  async undo(): Promise<void> {
    if (this.disposed || this.state.role !== "editor") return;
    await this.flushNow();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    try {
      const res = (await callRaw("files.live_undo", {
        target: this.target,
        entry_id: this.entryId,
      })) as RawLiveUndoAnswer;
      if (this.disposed) return;
      this.emit({
        ...this.state,
        dirty: res.dirty,
        canUndo: res.can_undo,
        canRedo: res.can_redo,
      });
      if (res.changed) {
        this.callbacks.onRemoteText(res.text);
      }
    } catch {
      // Ignored if session already closed.
    }
  }

  async redo(): Promise<void> {
    if (this.disposed || this.state.role !== "editor") return;
    await this.flushNow();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    try {
      const res = (await callRaw("files.live_redo", {
        target: this.target,
        entry_id: this.entryId,
      })) as RawLiveUndoAnswer;
      if (this.disposed) return;
      this.emit({
        ...this.state,
        dirty: res.dirty,
        canUndo: res.can_undo,
        canRedo: res.can_redo,
      });
      if (res.changed) {
        this.callbacks.onRemoteText(res.text);
      }
    } catch {
      // Ignored if session already closed.
    }
  }

  /** Flushes local edits and requests a server checkpoint (`files.put`). */
  async checkpoint(): Promise<LiveCheckpointResult> {
    await this.flushNow();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    const res = (await callRaw("files.live_checkpoint", {
      target: this.target,
      entry_id: this.entryId,
    })) as RawLiveCheckpointAnswer;
    if (!this.disposed) {
      this.emit({
        ...this.state,
        dirty: res.dirty,
        noEligibleWriter: res.no_eligible_writer,
        message: res.message ?? null,
      });
      this.callbacks.onRemoteText(res.text);
    }
    return {
      checkpointed: res.checkpointed,
      mergedOutside: res.merged_outside,
      baseRevision: res.base_revision,
      text: res.text,
      dirty: res.dirty,
      noEligibleWriter: res.no_eligible_writer,
      message: res.message ?? null,
    };
  }

  /** Cleanly leaves live mode and returns lossless hand-over text and dirty state. */
  async leave(closeIfAlone = true): Promise<LiveLeaveResult | null> {
    if (this.disposed) return null;
    await this.flushNow();
    this.disposed = true;
    if (this.cursorTimer !== null) {
      clearTimeout(this.cursorTimer);
      this.cursorTimer = null;
    }
    this.stopWatch?.();
    this.stopWatch = null;
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    try {
      const res = (await callRaw("files.live_leave", {
        target: this.target,
        entry_id: this.entryId,
        close_if_alone: closeIfAlone,
      })) as RawLiveLeaveAnswer;
      return {
        text: res.text,
        savedText: res.saved_text,
        dirty: res.dirty,
        baseRevision: res.base_revision,
        closed: res.closed,
        message: res.message ?? null,
      };
    } catch {
      return null;
    }
  }
}
