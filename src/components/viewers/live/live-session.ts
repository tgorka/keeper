/**
 * Lazy live collaborative file session controller (story 6.6, C6-REQ-14, -15, CV/AD-12,
 * review Findings 1–5).
 *
 * Uses `CollabDocState` (CodeMirror collab-style shadow + `inFlight` + `unsent` `ChangeSet`s)
 * with versioned `files.live_edit` (`base_version` + `client_edit_id`), at-most-one edit in
 * flight, `files_live.resync` recovery, atomic refusal handling, and exact Rust wire schemas.
 *
 * Loaded ONLY via dynamic `import()` when a text file opens on a domain whose server supports live
 * files. Never logs file characters or stores file text in settings.
 */
import type { ChangeSet } from "@codemirror/state";
import { type CoreClient, isCoreError } from "@/lib/core";
import { logFailure, sayFailure } from "@/lib/failure";
import { CollabDocState, type TextDiff } from "./collab-state";
import type {
  LiveEditorBridge,
  LiveFileState,
  LiveJoinStatus,
  LivePeerCursor,
  LiveRole,
} from "./types";

/** Coalescing window matching Rust (`DEFAULT_COALESCE_WINDOW` = 250 ms). */
export const LIVE_COALESCE_MS = 250;

/** Plain-English sentences for every live file state and refusal (C6-REQ-14, -15). */
export const LIVE_MESSAGES = {
  tooLarge: "This file is larger than 512 KiB and is edited normally rather than live.",
  editTooLarge:
    "This file reached the live co-editing size limit (512 KiB). Your latest edit stays on screen as not taken — trim the text under 512 KiB or save and reopen.",
  readOnly: "You have read-only access and are watching live changes.",
  roleLost:
    "You no longer have permission to edit this file. You can keep editing or copying your text here — it stays as a local draft and will not sync to the drive.",
  noEligibleWriter:
    "Nobody who can save this file still has edit permission. The file stays open and unsaved here — save it if your role is restored, or copy your text.",
  notFollowed: "Changes other people make to this file could not be followed. Reopen the file.",
  notUndone: "The last change could not be undone.",
  notRedone: "The change could not be made again.",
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
  readonly closed: boolean;
  readonly message: string | null;
}

export interface LiveCheckpointResult {
  readonly checkpointed: boolean;
  readonly mergedOutside: boolean;
  readonly baseRevision: string;
  readonly text: string;
  readonly viewText: string;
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
  updated_at_ms?: number;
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
  /** For each window that named its acts the last one the text holds; absent where the core keeps none. */
  holds?: Readonly<Record<string, number>>;
  /** Which opening of the file this is. */
  opening?: string;
  message?: string | null;
}

interface RawLiveEditAnswer {
  doc_version: number;
  last_applied_edit_id?: number;
  applied?: Readonly<Record<string, number>>;
  accepted?: boolean;
  text?: string | null;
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
  last_applied_edit_id?: number;
  applied?: Readonly<Record<string, number>>;
  dirty: boolean;
  can_undo: boolean;
  can_redo: boolean;
  message?: string | null;
}

interface RawLiveCheckpointAnswer {
  checkpointed: boolean;
  merged_outside: boolean;
  base_revision: string;
  text: string;
  doc_version: number;
  last_applied_edit_id?: number;
  applied?: Readonly<Record<string, number>>;
  dirty: boolean;
  no_eligible_writer: boolean;
  message?: string | null;
}

interface RawLiveLeaveAnswer {
  text: string;
  saved_text: string;
  dirty: boolean;
  closed: boolean;
  message?: string | null;
}

/** Matches Rust `keeper_files_api::live_file::LiveFollowEvent` verbatim. */
interface RawLiveFollowEvent {
  kind: string;
  entry_id?: string;
  doc_version: number;
  last_applied_edit_id?: number;
  applied?: Readonly<Record<string, number>>;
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
    refusedPending: false,
    message,
    closed: false,
    roleLost: false,
    baseRevision: null,
  };
}

export interface LiveFileSessionCallbacks {
  onState: (state: LiveFileState) => void;
  /** Called with the exact mapped remote `ChangeSet` and the resulting full view text. */
  onRemoteChange?: (change: ChangeSet, nextViewText: string) => void;
  /** Legacy/fallback callback when a host only tracks the full string. */
  onRemoteText?: (text: string) => void;
}

export interface LiveAttachOptions {
  /** Text the viewer held when `files.live_join` started (for Finding 3 in-flight join typing). */
  readonly typedBaseText?: string;
  /** Current text in the viewer at the moment `files.live_join` resolved. */
  readonly currentViewText?: string;
  /** Override coalesce delay (ms) for deterministic tests. */
  readonly coalesceMs?: number;
  /** How a remote change is told, for a format whose lines must stay whole (KB/AD-2). */
  readonly diff?: TextDiff;
  /**
   * Who writes here, for a host that has to know when its work arrived and may be open in several windows:
   * they share the core's session and its one count of edits. With it every edit is let go at once, what the
   * core tells while an edit is out waits for the answer, and an edit without an answer ends the session: the
   * host joins again and brings its work itself.
   */
  readonly writer?: string;
  /** What `currentViewText` holds of the host's own acts ({@link LiveFileSession.holding}). */
  readonly holds?: Readonly<Record<string, number>>;
}

/** So long a host's edit may be without an answer: then the host joins anew, and hears there whether it arrived. */
export const EDIT_PATIENCE_MS = 10_000;
/** The most events kept while an edit is out. More of them, and the text is asked for instead. */
const EVENTS_HELD = 64;

async function patiently<T>(asked: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error("the live file did not answer")), EDIT_PATIENCE_MS);
  });
  try {
    return await Promise.race([asked, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** What is known when the core did not answer. */
const NO_ANSWER: Omit<RawLiveEditAnswer, "doc_version"> = {
  dirty: true,
  can_undo: false,
  can_redo: false,
  flushed: false,
  outbox_pending: 0,
};

/** Cores that take no `writer` with an edit: they are asked without from then on. */
const withoutWriters = new WeakSet<CoreClient>();

/**
 * Manages one open live collaborative editing session over `CoreClient`.
 * Enforces CodeMirror collab-style OT (`CollabDocState`) with at most one edit call in flight,
 * versioned `base_version` rebasing, `files_live.resync` recovery, and ~250 ms coalescing.
 */
export class LiveFileSession {
  private readonly client: CoreClient;
  private readonly target: { server: string; domain: string };
  private readonly entryId: string;
  private readonly callbacks: LiveFileSessionCallbacks;
  private readonly coalesceMs: number;
  private readonly collab: CollabDocState;
  /** Where the others are in `shadow` as it is now. */
  private rawPeers: LivePeerCursor[];
  /** The place each of them told last, as told: the core repeats it with every event. */
  private toldPlaces = new Map<string, string>();
  private state: LiveFileState;
  private stopWatch: (() => void) | null = null;
  private flushTimer: ReturnType<typeof setTimeout> | null = null;
  private disposed = false;
  private cursorTimer: ReturnType<typeof setTimeout> | null = null;
  private lastSentCursor: string | null = null;
  private nextEditId = 0;
  /** Its own name among the windows over the core's one session, whose edits are counted by it. */
  private readonly writer: string;
  /** The host keeps its own work and joins anew ({@link LiveAttachOptions.writer}). */
  private readonly hosted: boolean;
  private holds: Readonly<Record<string, number>>;
  private heldByCore: Readonly<Record<string, number>> = {};
  /** The core took an edit and did not say that it let it go. */
  private unflushed = false;
  /** What waited for the server when the core was asked last; `null` when it did not answer. */
  private outbox: number | null = 0;
  private applied: number | null = null;
  private calling = false;
  private heldEvents: RawLiveFollowEvent[] = [];
  /** The core is at a version whose text did not come with it: nothing is counted on until it is asked for. */
  private missesText = false;
  private pumpPromise: Promise<void> | null = null;
  private wantImmediateFlush = false;
  private remoteChangeListeners = new Set<(change: ChangeSet) => void>();

  private constructor(
    client: CoreClient,
    target: { server: string; domain: string },
    entryId: string,
    collab: CollabDocState,
    rawPeers: LivePeerCursor[],
    initial: LiveFileState,
    callbacks: LiveFileSessionCallbacks,
    coalesceMs: number,
    writer: string | null,
    holds: Readonly<Record<string, number>>,
  ) {
    this.client = client;
    this.target = target;
    this.entryId = entryId;
    this.collab = collab;
    this.rawPeers = rawPeers;
    this.state = initial;
    this.callbacks = callbacks;
    this.coalesceMs = coalesceMs;
    this.writer = writer ?? crypto.randomUUID();
    this.hosted = writer !== null;
    this.holds = holds;
    collab.onShadowChange = (change) => this.movePeers(change);
  }

  /**
   * Attaches a `LiveFileSession` to an already-resolved `files.live_join` answer, reconciling any
   * letters typed into the viewer while `files.live_join` was in flight (Finding 3).
   */
  static attach(
    client: CoreClient,
    target: { server: string; domain: string },
    entryId: string,
    raw: RawLiveJoinAnswer,
    callbacks: LiveFileSessionCallbacks,
    options: LiveAttachOptions = {},
  ): {
    state: LiveFileState;
    text: string | null;
    viewChange: ChangeSet | null;
    session: LiveFileSession | null;
  } {
    const active =
      (raw.status === "live" || raw.status === "read_only") &&
      raw.live_key !== null &&
      raw.live_key !== undefined;
    const rawPeers = mapPeers(raw.peers);

    if (!active) {
      const state: LiveFileState = {
        status: raw.status,
        role: raw.role,
        liveKey: raw.live_key ?? null,
        active: false,
        dirty: raw.dirty,
        canUndo: raw.can_undo,
        canRedo: raw.can_redo,
        noEligibleWriter: raw.no_eligible_writer,
        linkState: raw.link_state,
        outboxPending: 0,
        peers: rawPeers,
        refusedCode: null,
        refusedPending: false,
        message: raw.message ?? null,
        closed: false,
        roleLost: false,
        baseRevision: raw.base_revision ?? null,
      };
      return { state, text: raw.text ?? null, viewChange: null, session: null };
    }

    const serverText = raw.text ?? "";
    const typedBase = options.typedBaseText;
    const currentView = options.currentViewText;
    const { state: collab, viewChange } =
      typedBase !== undefined && currentView !== undefined && raw.role === "editor"
        ? CollabDocState.fromJoin(
            typedBase,
            currentView,
            serverText,
            raw.doc_version,
            0,
            options.diff,
          )
        : {
            state: new CollabDocState(serverText, raw.doc_version, 0, options.diff),
            viewChange: null,
          };

    const initial: LiveFileState = {
      status: raw.status,
      role: raw.role,
      liveKey: raw.live_key ?? null,
      active: true,
      dirty: raw.dirty || collab.hasLocalPending,
      canUndo: raw.can_undo,
      canRedo: raw.can_redo,
      noEligibleWriter: raw.no_eligible_writer,
      linkState: raw.link_state,
      outboxPending: 0,
      peers: collab.mapPeersToView(rawPeers),
      refusedCode: null,
      refusedPending: false,
      message: raw.message ?? null,
      closed: false,
      roleLost: false,
      baseRevision: raw.base_revision ?? null,
    };

    const session = new LiveFileSession(
      client,
      target,
      entryId,
      collab,
      rawPeers,
      initial,
      callbacks,
      options.coalesceMs ?? LIVE_COALESCE_MS,
      options.writer ?? null,
      options.holds ?? {},
    );
    session.takePeers(raw.peers);
    session.startFollow();
    // If the user typed letters while `files.live_join` was in flight, push them immediately!
    if (collab.hasUnsent && raw.role === "editor") {
      void session.flushNow();
    }
    return {
      state: initial,
      text: collab.viewString(),
      viewChange,
      session,
    };
  }

  /**
   * Attempts to join live editing for `entryId`.
   */
  static async join(
    client: CoreClient,
    target: { server: string; domain: string },
    entryId: string,
    unsaved: LiveJoinUnsaved | null,
    callbacks: LiveFileSessionCallbacks,
    options: LiveAttachOptions = {},
  ): Promise<{
    state: LiveFileState;
    text: string | null;
    viewChange: ChangeSet | null;
    session: LiveFileSession | null;
  }> {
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
      const st = emptyState("unsupported", null);
      return { state: st, text: null, viewChange: null, session: null };
    }
    return LiveFileSession.attach(client, target, entryId, raw, callbacks, options);
  }

  get currentState(): LiveFileState {
    return this.state;
  }

  /** Current full view text (`shadow + inFlight + unsent`). */
  viewText(): string {
    return this.collab.viewString();
  }

  /** Current core-confirmed shadow text. */
  shadowText(): string {
    return this.collab.shadowString;
  }

  /** Whether there are local edits still buffered or in flight. */
  hasLocalPending(): boolean {
    return this.collab.hasLocalPending;
  }

  /** Creates a `LiveEditorBridge` snapshot for the current render. */
  bridge(): LiveEditorBridge {
    return {
      canWrite:
        this.state.active &&
        this.state.role === "editor" &&
        !this.state.roleLost &&
        !this.state.closed,
      peers: this.state.peers,
      onEditChange: (change) => this.recordLocalChange(change),
      onComposing: () => {},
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
      subscribeRemoteChange: (listener) => {
        this.remoteChangeListeners.add(listener);
        return () => {
          this.remoteChangeListeners.delete(listener);
        };
      },
    };
  }

  /**
   * A place is a bare number in the text its teller had then, and the core tells the same number again
   * with every event, however the text has changed since. So one that was not told anew is kept as it
   * moved along with the text here ({@link movePeers}).
   */
  private takePeers(raw: readonly RawLivePeer[] | undefined): void {
    const held = new Map(this.rawPeers.map((peer) => [peer.clientId, peer]));
    const told = new Map<string, string>();
    this.rawPeers = mapPeers(raw).map((peer, at) => {
      const place = `${peer.anchor}:${peer.head}:${raw?.[at].updated_at_ms ?? ""}`;
      told.set(peer.clientId, place);
      const known = held.get(peer.clientId);
      if (known === undefined || this.toldPlaces.get(peer.clientId) !== place) return peer;
      return { ...peer, anchor: known.anchor, head: known.head };
    });
    this.toldPlaces = told;
  }

  private movePeers(change: ChangeSet): void {
    // What stands at a place moves with it when something is put in right before.
    const moved = (at: number | null) =>
      at === null ? null : change.mapPos(Math.max(0, Math.min(change.length, at)), 1);
    this.rawPeers = this.rawPeers.map((peer) => ({
      ...peer,
      anchor: moved(peer.anchor),
      head: moved(peer.head),
    }));
  }

  private emit(next: LiveFileState): void {
    this.state = next;
    if (!this.disposed) {
      this.callbacks.onState(next);
    }
  }

  private dispatchRemoteViewChange(change: ChangeSet | null): void {
    if (change === null || change.empty || this.disposed) return;
    const nextText = this.collab.viewString();
    for (const listener of this.remoteChangeListeners) {
      listener(change);
    }
    if (this.callbacks.onRemoteChange !== undefined) {
      this.callbacks.onRemoteChange(change, nextText);
    } else if (this.callbacks.onRemoteText !== undefined) {
      this.callbacks.onRemoteText(nextText);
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
          if (this.hosted && this.calling) {
            this.holdEvent(ev);
            return;
          }
          this.takeEvent(ev);
        },
        onEnd: () => {},
      },
    );
    handle.started.catch((error: unknown) => {
      if (!this.disposed) {
        sayFailure("files.live_follow", LIVE_MESSAGES.notFollowed)(error);
      }
    });
    this.stopWatch = () => handle.stop();
  }

  /**
   * While an edit is out: whether an event's text has it, only the edit's answer tells. They are kept one by one, since the
   * text of one is not the text of the next one's version. That nobody may write here any more does not wait.
   */
  private holdEvent(ev: RawLiveFollowEvent): void {
    if (this.heldEvents.length >= EVENTS_HELD) this.heldEvents = [{ ...ev, text: null }];
    else this.heldEvents.push(ev);
    if (ev.kind === "role_lost" && !this.state.roleLost) {
      this.emit({ ...this.state, role: "none", roleLost: true, message: LIVE_MESSAGES.roleLost });
    }
  }

  /** The last edit of this window that is in a text the core sent; of an older core, the last of all windows. */
  private ownApplied(from: {
    last_applied_edit_id?: number;
    applied?: Readonly<Record<string, number>>;
  }): number | undefined {
    if (withoutWriters.has(this.client)) return from.last_applied_edit_id;
    return from.applied === undefined ? undefined : (from.applied[this.writer] ?? 0);
  }

  private takeEvent(ev: RawLiveFollowEvent): void {
    let viewChange: ChangeSet | null = null;
    if (typeof ev.text === "string") {
      viewChange = this.collab.receiveFromCore(
        ev.doc_version,
        ev.text,
        this.hosted ? 0 : (this.ownApplied(ev) ?? 0),
      );
    } else if (ev.doc_version > this.collab.shadowVersion && !this.collab.hasInFlight) {
      // Left out because the page wrote it itself, and it did not: another text belongs to that version.
      this.missesText = true;
      void this.triggerPump(false);
    }

    this.takePeers(ev.peers);

    const closed = ev.kind === "closed" || this.state.closed;
    const roleLost = ev.kind === "role_lost" || this.state.roleLost;
    const nextRole: LiveRole = roleLost ? "none" : ev.role;
    const nextState: LiveFileState = {
      ...this.state,
      role: nextRole,
      dirty: ev.dirty || this.collab.hasLocalPending,
      canUndo: ev.can_undo,
      canRedo: ev.can_redo,
      noEligibleWriter: ev.no_eligible_writer,
      linkState: ev.link_state,
      outboxPending: ev.outbox_pending,
      peers: this.collab.mapPeersToView(this.rawPeers),
      refusedCode: ev.refused_code ?? (this.collab.refusedPending ? this.state.refusedCode : null),
      refusedPending: this.collab.refusedPending,
      message:
        ev.message ??
        (roleLost
          ? LIVE_MESSAGES.roleLost
          : this.collab.refusedPending
            ? this.state.message
            : null),
      closed,
      roleLost,
      // The file's version counts with the text that has it in: the last word of a closed file brings none.
      baseRevision:
        ev.kind === "closed" || ev.doc_version > this.collab.shadowVersion
          ? this.state.baseRevision
          : (ev.base_revision ?? this.state.baseRevision),
      status:
        ev.link_state === "offline"
          ? "offline"
          : nextRole === "reader"
            ? "read_only"
            : this.state.status,
    };
    this.emit(nextState);
    this.dispatchRemoteViewChange(viewChange);
  }

  private recordLocalChange(change: ChangeSet): void {
    if (this.disposed || change.empty || this.state.role !== "editor" || this.state.roleLost) {
      return;
    }
    this.collab.recordLocalChange(change);
    this.emit({
      ...this.state,
      dirty: true,
      refusedPending: this.collab.refusedPending,
      refusedCode: this.collab.refusedPending ? this.state.refusedCode : null,
      message: this.collab.refusedPending
        ? this.state.message
        : this.state.noEligibleWriter
          ? this.state.message
          : null,
      peers: this.collab.mapPeersToView(this.rawPeers),
    });
    if (this.coalesceMs <= 0) {
      void this.triggerPump(false);
    } else if (this.flushTimer === null) {
      this.flushTimer = setTimeout(() => {
        this.flushTimer = null;
        void this.triggerPump(false);
      }, this.coalesceMs);
    }
  }

  /** Immediately flushes any buffered & in-flight edits to Rust and Syncular outbox. */
  async flushNow(): Promise<void> {
    if (this.flushTimer !== null) {
      clearTimeout(this.flushTimer);
      this.flushTimer = null;
    }
    this.wantImmediateFlush = true;
    await this.triggerPump(true);
    // The round that was under way had ended already, only not said so yet: this asks for one more.
    if (this.wantImmediateFlush) await this.triggerPump(true);
  }

  /**
   * Whether everything written here has left this device: every edit was taken and let go, the core says so
   * of this writer, and nothing waits for the server any more. Asks the core anew each time; anything but a clear
   * yes, a missing answer too, is a no.
   */
  async letGo(): Promise<boolean> {
    this.outbox = null;
    await this.flushNow();
    const { closed, roleLost, linkState } = this.state;
    return (
      !this.disposed &&
      !closed &&
      !roleLost &&
      linkState === "connected" &&
      !this.collab.hasLocalPending &&
      !this.unflushed &&
      this.outbox === 0 &&
      // Told since: an edit still waits, or the server did not take one.
      this.state.outboxPending === 0 &&
      this.state.refusedCode === null &&
      (this.applied === null || this.applied >= this.nextEditId)
    );
  }

  /**
   * What the text holds of the host's acts from its next change on. It goes with that change in one step, so that whoever
   * joins later hears from the core which acts are there. 0 takes one away that nobody asks for any more.
   */
  holding(holds: Readonly<Record<string, number>>): void {
    this.holds = holds;
  }

  /** Of the host's acts those that the core has in its text for good. */
  get held(): Readonly<Record<string, number>> {
    return this.heldByCore;
  }

  /** One edit, with the writer's name where the core knows of writers. */
  private async edit(input: object): Promise<RawLiveEditAnswer> {
    const callCore = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    const callRaw = (op: string, asked: unknown) =>
      this.hosted ? patiently(callCore(op, asked)) : callCore(op, asked);
    const asked = { target: this.target, entry_id: this.entryId, ...input };
    // Until its answer was worked in ({@link takeHeldEvents}), not only until it came.
    this.calling = true;
    if (!withoutWriters.has(this.client)) {
      const { holds } = this;
      try {
        const answer = (await callRaw("files.live_edit", {
          ...asked,
          writer: this.writer,
          ...(Object.keys(holds).length === 0 ? {} : { holds }),
        })) as RawLiveEditAnswer;
        // On the core's disk, with the letters: whatever becomes of this window, or of the core, it is there.
        const taken = answer.accepted !== false && answer.flushed;
        if (taken && (asked as { splices?: readonly unknown[] }).splices?.length !== 0) {
          this.heldByCore = holds;
        }
        if (this.holds === holds) {
          this.holds = Object.fromEntries(Object.entries(holds).filter(([, last]) => last > 0));
        }
        return answer;
      } catch (error: unknown) {
        if (!isCoreError(error) || error.code !== "INVALID_ARGUMENT") throw error;
        // An older core: it was not applied, and is asked again as it knows it.
        withoutWriters.add(this.client);
      }
    }
    return (await callRaw("files.live_edit", asked)) as RawLiveEditAnswer;
  }

  /**
   * Asks the core for its text, and whether it came. An edit on a version it does not keep is answered with the whole
   * text and changes nothing, whoever asks.
   */
  private async askText(): Promise<boolean> {
    let res: RawLiveEditAnswer;
    try {
      res = await this.edit({
        base_version: 0,
        client_edit_id: this.nextEditId,
        splices: [{ from: 0, to: 0, insert: "" }],
        flush: false,
      });
    } catch (error: unknown) {
      logFailure("files.live_edit")(error);
      res = { ...NO_ANSWER, doc_version: this.collab.shadowVersion };
    }
    if (this.disposed) return false;
    if (typeof res.text !== "string") {
      this.calling = false;
      // A host that keeps its own work joins anew; any other asks again with its next edit.
      if (this.hosted) this.emit({ ...this.state, closed: true });
      return false;
    }
    this.missesText = false;
    const viewChange = this.collab.receiveFromCore(
      res.doc_version,
      res.text,
      this.collab.lastAppliedEditId,
    );
    this.emit({
      ...this.state,
      dirty: res.dirty || this.collab.hasLocalPending,
      peers: this.collab.mapPeersToView(this.rawPeers),
    });
    this.dispatchRemoteViewChange(viewChange);
    this.takeHeldEvents();
    return true;
  }

  /** What the core told while an edit was out. */
  private takeHeldEvents(): void {
    const { heldEvents } = this;
    this.calling = false;
    this.heldEvents = [];
    for (const event of heldEvents) if (!this.disposed) this.takeEvent(event);
  }

  private noteAnswer(res: RawLiveEditAnswer, edited: boolean): void {
    if (res.accepted === false || res.refused_code != null) {
      this.unflushed = true;
      this.outbox = null;
      return;
    }
    if (edited) this.unflushed = !res.flushed;
    else if (res.flushed) this.unflushed = false;
    this.outbox = res.outbox_pending;
    this.applied = res.applied === undefined ? null : (res.applied[this.writer] ?? 0);
  }

  private triggerPump(forceFlush: boolean): Promise<void> {
    if (forceFlush) {
      this.wantImmediateFlush = true;
    }
    if (this.pumpPromise !== null) {
      return this.pumpPromise;
    }
    this.pumpPromise = this.runPumpLoop().finally(() => {
      this.pumpPromise = null;
    });
    return this.pumpPromise;
  }

  private async runPumpLoop(): Promise<void> {
    let resyncRetries = 0;
    // A reader has nothing to send, and has to have the right text all the same.
    if (this.missesText && !this.disposed && !(await this.askText())) return;

    while (!this.disposed && this.state.role === "editor" && !this.state.roleLost) {
      // Ended by an edit without an answer: nothing goes after it.
      if (this.hosted && this.state.closed) break;
      if (this.missesText && !(await this.askText())) break;
      const flushFlag = this.wantImmediateFlush;
      const batch = this.collab.takeNextInFlight(this.nextEditId + 1);
      if (batch === null) {
        // If caller requested an explicit flush (blur/save) with no new splices, flush Rust's
        // coalesce buffer too so pending deltas leave immediately!
        if (flushFlag && !this.collab.refusedPending) {
          this.wantImmediateFlush = false;
          try {
            const res = await this.edit({
              base_version: this.collab.shadowVersion,
              client_edit_id: this.nextEditId,
              splices: [],
              flush: true,
            });
            this.noteAnswer(res, false);
            this.emit({ ...this.state, outboxPending: res.outbox_pending });
          } catch (error) {
            this.unflushed = true;
            // The follow stream tells the person; the letters stay in the core.
            logFailure("files.live_flush")(error);
          }
          this.takeHeldEvents();
          // Written, or asked to be flushed, while that answer was out: nobody else would send it.
          if (this.collab.hasUnsent || this.wantImmediateFlush || this.missesText) continue;
        }
        break;
      }

      this.nextEditId = batch.editId;
      this.wantImmediateFlush = false;
      let res: RawLiveEditAnswer;
      try {
        res = await this.edit({
          base_version: batch.baseVersion,
          client_edit_id: batch.editId,
          splices: batch.splices,
          flush: flushFlag || this.wantImmediateFlush || this.hosted,
        });
      } catch (error: unknown) {
        if (this.hosted) {
          // Taken or not, nobody knows: sent again it might stand there twice. The host joins anew.
          logFailure("files.live_edit")(error);
          this.unflushed = true;
          this.calling = false;
          this.emit({ ...this.state, closed: true });
          break;
        }
        // Transport failure: fold in-flight back into unsent without losing letters; stop loop.
        this.collab.resyncInFlight(
          batch.editId,
          this.collab.shadowVersion,
          this.collab.shadowString,
          this.collab.lastAppliedEditId,
        );
        break;
      }

      if (this.disposed) break;

      const accepted =
        res.accepted ?? (res.refused_code === null || res.refused_code === undefined);
      const own = this.hosted ? 0 : this.ownApplied(res);
      if (accepted) {
        resyncRetries = 0;
        this.noteAnswer(res, true);
        // More changed than this edit, and the answer does not say what.
        const skipped = res.doc_version > this.collab.shadowVersion + 1;
        if (typeof res.text !== "string" && skipped) this.missesText = true;
        const viewChange = this.collab.ackInFlight(
          batch.editId,
          res.doc_version,
          res.text ?? null,
          own ?? batch.editId,
        );
        this.emit({
          ...this.state,
          dirty: res.dirty || this.collab.hasLocalPending,
          canUndo: res.can_undo,
          canRedo: res.can_redo,
          outboxPending: res.outbox_pending,
          peers: this.collab.mapPeersToView(this.rawPeers),
          refusedCode: res.refused_code ?? null,
          refusedPending: false,
          message: res.message ?? this.state.message,
        });
        this.dispatchRemoteViewChange(viewChange);
        this.takeHeldEvents();
        continue;
      }

      // Without its text the core's version says nothing: the page stays where it is, and asks.
      const refusedAt = typeof res.text === "string" ? res.doc_version : this.collab.shadowVersion;
      if (refusedAt < res.doc_version) this.missesText = true;
      if (res.refused_code === "files_live.resync") {
        const viewChange = this.collab.resyncInFlight(
          batch.editId,
          refusedAt,
          res.text ?? this.collab.shadowString,
          own ?? this.collab.lastAppliedEditId,
        );
        this.emit({
          ...this.state,
          dirty: true,
          peers: this.collab.mapPeersToView(this.rawPeers),
        });
        this.dispatchRemoteViewChange(viewChange);
        this.takeHeldEvents();
        resyncRetries += 1;
        if (resyncRetries <= 4) {
          continue;
        }
        break;
      }

      if (res.refused_code === "files_live.not_open") {
        // Closed while the edit was on its way: the letters stay, and whoever joins again hears what role this person has.
        const change = this.collab.resyncInFlight(
          batch.editId,
          refusedAt,
          res.text ?? this.collab.shadowString,
          own ?? this.collab.lastAppliedEditId,
        );
        this.emit({ ...this.state, dirty: true, closed: true });
        this.dispatchRemoteViewChange(change);
        this.takeHeldEvents();
        break;
      }

      // Hard refusal (`files_live.too_large`, `files_live.not_editor`, `files_live.invalid_request`):
      // Reconcile shadow with core while keeping the person's letters on screen marked as not taken.
      const viewChange = this.collab.rejectInFlight(
        batch.editId,
        refusedAt,
        res.text ?? this.collab.shadowString,
        own ?? this.collab.lastAppliedEditId,
      );
      const roleLost = res.refused_code === "files_live.not_editor" && this.state.role === "editor";
      this.emit({
        ...this.state,
        role: roleLost ? "none" : this.state.role,
        dirty: res.dirty || this.collab.hasLocalPending,
        canUndo: res.can_undo,
        canRedo: res.can_redo,
        outboxPending: res.outbox_pending,
        peers: this.collab.mapPeersToView(this.rawPeers),
        refusedCode: res.refused_code ?? null,
        refusedPending: this.collab.refusedPending,
        message: roleLost
          ? LIVE_MESSAGES.roleLost
          : (res.message ??
            (res.refused_code === "files_live.too_large"
              ? LIVE_MESSAGES.editTooLarge
              : this.state.message)),
        roleLost: roleLost || this.state.roleLost,
      });
      this.dispatchRemoteViewChange(viewChange);
      this.takeHeldEvents();
      break;
    }
  }

  private scheduleCursor(anchor: number | null, head: number | null): void {
    if (this.disposed) return;
    const mappedAnchor = anchor === null ? null : this.collab.mapViewPosToShadow(anchor, 1);
    const mappedHead = head === null ? null : this.collab.mapViewPosToShadow(head, 1);
    const key = `${mappedAnchor ?? ""}:${mappedHead ?? ""}`;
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
        anchor: mappedAnchor,
        head: mappedHead,
      }).catch(logFailure("files.live_presence"));
    };
    if (mappedAnchor === null && mappedHead === null) {
      send();
    } else {
      this.cursorTimer = setTimeout(send, 50);
    }
  }

  async undo(): Promise<void> {
    if (this.disposed || this.state.role !== "editor" || this.state.roleLost) return;
    await this.flushNow();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    try {
      const res = (await callRaw("files.live_undo", {
        target: this.target,
        entry_id: this.entryId,
      })) as RawLiveUndoAnswer;
      if (this.disposed) return;
      const viewChange = this.collab.receiveFromCore(
        res.doc_version,
        res.text,
        this.ownApplied(res) ?? this.collab.lastAppliedEditId,
      );
      this.emit({
        ...this.state,
        dirty: res.dirty || this.collab.hasLocalPending,
        canUndo: res.can_undo,
        canRedo: res.can_redo,
        peers: this.collab.mapPeersToView(this.rawPeers),
      });
      this.dispatchRemoteViewChange(viewChange);
    } catch (error) {
      if (!this.disposed) {
        sayFailure("files.live_undo", LIVE_MESSAGES.notUndone)(error);
      }
    }
  }

  async redo(): Promise<void> {
    if (this.disposed || this.state.role !== "editor" || this.state.roleLost) return;
    await this.flushNow();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    try {
      const res = (await callRaw("files.live_redo", {
        target: this.target,
        entry_id: this.entryId,
      })) as RawLiveUndoAnswer;
      if (this.disposed) return;
      const viewChange = this.collab.receiveFromCore(
        res.doc_version,
        res.text,
        this.ownApplied(res) ?? this.collab.lastAppliedEditId,
      );
      this.emit({
        ...this.state,
        dirty: res.dirty || this.collab.hasLocalPending,
        canUndo: res.can_undo,
        canRedo: res.can_redo,
        peers: this.collab.mapPeersToView(this.rawPeers),
      });
      this.dispatchRemoteViewChange(viewChange);
    } catch (error) {
      if (!this.disposed) {
        sayFailure("files.live_redo", LIVE_MESSAGES.notRedone)(error);
      }
    }
  }

  /**
   * Flushes local edits and requests a server checkpoint (`files.put`).
   * Any letters typed while `files.live_checkpoint` is in flight are preserved via
   * `CollabDocState.receiveFromCore` (Finding 3)!
   */
  async checkpoint(): Promise<LiveCheckpointResult> {
    await this.flushNow();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    const res = (await callRaw("files.live_checkpoint", {
      target: this.target,
      entry_id: this.entryId,
    })) as RawLiveCheckpointAnswer;
    let viewChange: ChangeSet | null = null;
    if (!this.disposed) {
      // Whether this text has an edit that went out meanwhile, only that edit's answer tells a writer. What else is new
      // in it comes with the events.
      if (!this.hosted || !this.calling) {
        viewChange = this.collab.receiveFromCore(
          res.doc_version,
          res.text,
          this.hosted ? 0 : (this.ownApplied(res) ?? this.collab.lastAppliedEditId),
        );
      }
      const stillDirty = res.dirty || this.collab.hasLocalPending;
      this.emit({
        ...this.state,
        dirty: stillDirty,
        noEligibleWriter: res.no_eligible_writer,
        peers: this.collab.mapPeersToView(this.rawPeers),
        message: res.message ?? null,
      });
      this.dispatchRemoteViewChange(viewChange);
    }
    return {
      checkpointed: res.checkpointed,
      mergedOutside: res.merged_outside,
      baseRevision: res.base_revision,
      text: res.text,
      viewText: this.collab.viewString(),
      dirty: res.dirty || this.collab.hasLocalPending,
      noEligibleWriter: res.no_eligible_writer,
      message: res.message ?? null,
    };
  }

  /** Ends it here and now: nothing more is sent, whatever is still to be. */
  async abandon(): Promise<void> {
    this.disposed = true;
    for (const timer of [this.cursorTimer, this.flushTimer]) {
      if (timer !== null) clearTimeout(timer);
    }
    this.stopWatch?.();
    this.stopWatch = null;
    this.remoteChangeListeners.clear();
    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    await callRaw("files.live_leave", {
      target: this.target,
      entry_id: this.entryId,
      close_if_alone: true,
    }).catch(logFailure("files.live_leave"));
  }

  /**
   * Cleanly leaves live mode and returns lossless hand-over text and dirty state.
   * Even if the core RPC fails, returns the full local view text so nothing is lost (Finding 4).
   */
  async leave(closeIfAlone = true, fallbackSavedText?: string): Promise<LiveLeaveResult> {
    const localBeforeLeave = this.collab.viewString();
    if (!this.disposed) {
      await this.flushNow();
      this.disposed = true;
    }
    const localAfterFlush = this.collab.viewString();
    if (this.cursorTimer !== null) {
      clearTimeout(this.cursorTimer);
      this.cursorTimer = null;
    }
    this.stopWatch?.();
    this.stopWatch = null;
    this.remoteChangeListeners.clear();

    const callRaw = this.client.call as (op: string, input: unknown) => Promise<unknown>;
    try {
      const res = (await callRaw("files.live_leave", {
        target: this.target,
        entry_id: this.entryId,
        close_if_alone: closeIfAlone,
      })) as RawLiveLeaveAnswer;
      // If local unsent/refused edits existed (e.g. refused >512 KiB or role lost), prefer the
      // local view text so zero letters are dropped on hand-over!
      const finalText = this.collab.hasLocalPending ? localAfterFlush : res.text;
      return {
        text: finalText,
        savedText: res.saved_text,
        dirty: res.dirty || finalText !== res.saved_text,
        closed: res.closed,
        message: res.message ?? null,
      };
    } catch {
      const saved = fallbackSavedText ?? this.collab.shadowString;
      const finalText = localAfterFlush || localBeforeLeave;
      return {
        text: finalText,
        savedText: saved,
        dirty: finalText !== saved,
        closed: false,
        message: null,
      };
    }
  }
}
