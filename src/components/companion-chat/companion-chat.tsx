/**
 * keeper's own chat view for one T3 Code conversation (story 2.4, CV/AD-3,
 * CV/AD-4, CV/AD-8; C2-REQ-09..C2-REQ-12).
 *
 * Designed as an independent component (`src/components/companion-chat/`) that
 * story 1.5 docks into the `aside` of `FileWorkspace` as its own lazy chunk.
 *
 * Security & interaction invariants:
 * - Model and tool text is pure data: assistant bodies render through
 *   {@link AgentAnswer} (zero HTML markup, links shown safely as text like
 *   keeper's other agent views); user messages and tool lines render as plain
 *   React text nodes.
 * - A pending approval or question is shown ONLY with a link into T3's own
 *   window (`openCompanion({ threadId })`) — NEVER with an Approve/Decline
 *   button here.
 * - No draft (initial, restored across restart, or edited) is ever sent
 *   automatically: only the person's explicit Send / Retry action dispatches
 *   `companion.send`.
 * - Each send carries one `commandId` (reused on retry after a dropped
 *   connection) so T3 applies the send at most once.
 */
import {
  AlertCircle,
  ArrowDown,
  CheckCircle2,
  ChevronRight,
  ExternalLink,
  Loader2,
  Send,
  Square,
  Wrench,
  X,
  XCircle,
} from "lucide-react";
import {
  forwardRef,
  type KeyboardEvent,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
} from "react";
import { AgentAnswer } from "@/components/agents/agent-answer";
import { Button } from "@/components/ui/button";
import {
  DictationMic,
  insertDictatedText,
  type SelectionRange,
} from "@/components/voice/dictation-mic";
import { coreClient, isCoreError } from "@/lib/core";
import { writesWhenAsked } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { KEPT } from "@/lib/field-marks";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import { useCompanion } from "@/lib/stores/companion";
import { openCompanion } from "@/lib/stores/companion-inside";
import { cn } from "@/lib/utils";
import {
  type ChatEntry,
  type ChatPendingApproval,
  type ChatRunPhase,
  type ChatToolStatus,
  type ChatViewState,
  INITIAL_CHAT_STATE,
  reduceAgUiEvents,
} from "./agui-reducer";
import {
  NOT_KEPT_CHAT_AUDIENCE,
  resolveConversationAudience,
  UNKNOWN_CHAT_AUDIENCE,
} from "./audience";
import {
  chatDraftHere,
  clearChatDraft,
  clearPendingSend,
  clearSentFromDraft,
  hasAppliedHandover,
  isChatDraftKept,
  markAppliedHandover,
  mergeDraftText,
  mintCommandId,
  type PendingSend,
  readChatDraft,
  readPendingSend,
  unkeptChatDrafts,
  writeChatDraft,
  writePendingSend,
} from "./draft-storage";
import { Protocol2ToAgUiAdapter } from "./protocol-to-agui";
import { type ChatSubject, readSubject, withSubject } from "./subject";

export { NOT_KEPT_CHAT_AUDIENCE, resolveConversationAudience, UNKNOWN_CHAT_AUDIENCE };

const RETRY_BACKOFF_MS = [1_000, 2_000, 5_000, 10_000];
const BOTTOM_THRESHOLD_PX = 24;

/** One text hand-over from a sibling view (e.g. story 1.4 comments via story 1.5). */
export interface DraftHandover {
  /** Stable id for this hand-over so it is appended once and never twice. */
  id: string;
  /** Draft text to place below any existing saved draft. */
  text: string;
}

/** Imperative handle for a mounted chat (e.g. story 1.5 handing text to a docked chat). */
export interface CompanionChatHandle {
  /**
   * Place handed-over text below the current draft (never auto-sends; deduplicated by `handoverId`
   * when supplied). Returns `true` only once the draft holds the handed-over text.
   */
  handOverDraft: (text: string, handoverId?: string) => boolean;
  /** Move keyboard focus to the message composer. */
  focusComposer: () => void;
}

export interface CompanionChatProps {
  /** The T3 conversation id to follow and talk in. */
  threadId: string;
  /** Optional title override; defaults to the thread's title from T3. */
  title?: string;
  /** Optional project id of this conversation when known by the host (used for audience notice). */
  projectId?: string | null;
  /** Optional `keeper://` saved link when known by the host (used for audience notice). */
  savedLink?: string | null;
  /**
   * Optional prefilled draft (e.g. from a command or file comments in story 1.4).
   * Placed below any saved draft once (never twice for the same hand-over) and
   * never sent automatically.
   */
  initialDraft?: string;
  /** Optional identity for `initialDraft` so distinct hand-overs with equal text can each apply once. */
  initialDraftKey?: string;
  /**
   * Prop-based hand-over for a mounted chat (story 1.5): whenever `id` is new,
   * `text` is placed below the current draft once and never auto-sent.
   */
  draftHandover?: DraftHandover | null;
  /** Called once a `draftHandover` is held by this chat's composer draft. */
  onDraftHandoverApplied?: (id: string, threadId: string) => void;
  /**
   * Optional explicit audience override; when omitted, `CompanionChat` computes the
   * truthful audience notice from keeper's keeping settings and drive readers (C1-REQ-17).
   */
  audience?: string;
  /**
   * Opens this conversation in T3's own window. Defaults to `openCompanion({ threadId })`.
   */
  onOpenInCompanion?: (threadId: string) => void | Promise<void>;
  /**
   * What the person has before them. It stands over the composer, goes along with each message as its
   * first line ({@link withSubject}), and can be taken off.
   */
  subject?: ChatSubject | null;
  /** The person took the subject off. */
  onSubjectRemoved?: () => void;
  /** Its host names the conversation above it already: the head says only how it stands. */
  docked?: boolean;
  /** Starts dictation when it changes to a new number: the microphone was pressed elsewhere. */
  dictate?: number;
  /** Additional classes for docking (e.g. inside `FileWorkspace`'s `aside`). */
  className?: string;
}

function runPhaseLabel(phase: ChatRunPhase, live: boolean, loaded: boolean): string {
  if (!loaded) return "Loading…";
  if (!live) return "Reconnecting…";
  switch (phase) {
    case "running":
      return "Working…";
    case "waiting":
      return "Waiting in T3 Code";
    case "completed":
      return "Done";
    case "interrupted":
      return "Stopped";
    case "failed":
      return "Failed";
    case "idle":
      return "Idle";
  }
}

function toolStatusLabel(status: ChatToolStatus): string {
  switch (status) {
    case "pending":
      return "pending";
    case "running":
      return "running";
    case "completed":
      return "done";
    case "failed":
      return "failed";
    case "cancelled":
      return "cancelled";
  }
}

function ToolStatusIcon({ status }: { status: ChatToolStatus }) {
  switch (status) {
    case "running":
    case "pending":
      return (
        <Loader2 className="size-3.5 shrink-0 animate-spin text-muted-foreground" aria-hidden />
      );
    case "completed":
      return <CheckCircle2 className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />;
    case "failed":
      return <XCircle className="size-3.5 shrink-0 text-destructive" aria-hidden />;
    case "cancelled":
      return <AlertCircle className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />;
  }
}

/** One tool call folded to a single line; clicking reveals plain-text detail (never HTML). */
function FoldedToolCall({ entry }: { entry: Extract<ChatEntry, { kind: "tool" }> }) {
  const [expanded, setExpanded] = useState(false);
  const summary = entry.title && entry.title.trim().length > 0 ? entry.title : entry.name;
  const detail = entry.result ?? (entry.args.length > 0 ? entry.args : null);
  return (
    <div
      className="rounded-md border border-border/70 bg-muted/40 text-xs"
      data-testid="companion-chat-tool"
      data-tool-id={entry.id}
      data-tool-status={entry.status}
    >
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded((open) => !open)}
        className="flex w-full items-center gap-1.5 px-2 py-1 text-left text-muted-foreground hover:text-foreground"
      >
        <ChevronRight
          className={cn("size-3 shrink-0 transition-transform", expanded && "rotate-90")}
          aria-hidden
        />
        <Wrench className="size-3 shrink-0" aria-hidden />
        <span className="min-w-0 flex-1 truncate font-mono text-meta">{summary}</span>
        <span className="shrink-0 text-meta">{toolStatusLabel(entry.status)}</span>
        <ToolStatusIcon status={entry.status} />
      </button>
      {expanded && (
        <div className="border-border/60 border-t px-2.5 py-1.5 font-mono text-meta text-muted-foreground">
          <div className="break-words">Tool: {entry.name}</div>
          {entry.title && <div className="break-words">Summary: {entry.title}</div>}
          {detail && detail !== entry.title && (
            <div className="mt-1 whitespace-pre-wrap break-words">{detail}</div>
          )}
        </div>
      )}
    </div>
  );
}

/**
 * Pending approval / question banner: NEVER renders an Approve or Decline button
 * inside keeper; only links the person into T3 Code's own window (C2-REQ-11).
 */
function PendingApprovalLink({
  pending,
  onOpen,
}: {
  pending: ChatPendingApproval;
  onOpen: () => void;
}) {
  const heading =
    pending.kind === "question" ? "Question waiting in T3 Code" : "Approval needed in T3 Code";
  return (
    <div
      role="status"
      data-testid="companion-chat-pending"
      className="flex flex-col gap-2 rounded-md border border-border bg-accent/40 p-2.5 text-xs"
    >
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0 flex-1">
          <div className="font-medium text-foreground">{heading}</div>
          {pending.label && (
            <div className="mt-0.5 truncate text-muted-foreground">{pending.label}</div>
          )}
          {pending.prompt && (
            <p className="mt-1 whitespace-pre-wrap break-words font-mono text-foreground text-meta">
              {pending.prompt}
            </p>
          )}
        </div>
      </div>
      <div>
        <Button
          type="button"
          size="sm"
          variant="outline"
          className="h-7 gap-1.5 text-xs"
          onClick={onOpen}
        >
          <ExternalLink className="size-3.5" aria-hidden />
          Open in T3 Code
        </Button>
      </div>
    </div>
  );
}

function errorMessage(error: unknown, fallback: string): string {
  if (isCoreError(error) && error.message.trim().length > 0) {
    return error.message;
  }
  if (error instanceof Error && error.message.trim().length > 0) {
    return error.message;
  }
  return fallback;
}

function applyHandoverToStorage(
  threadId: string,
  current: string,
  incoming: string | undefined,
  token: string | undefined,
): string {
  if (!incoming || incoming.trim().length === 0) {
    return current;
  }
  if (token && hasAppliedHandover(threadId, token)) {
    return current;
  }
  const merged = mergeDraftText(current, incoming);
  writeChatDraft(threadId, merged);
  if (token) {
    markAppliedHandover(threadId, token);
  }
  return merged;
}

/**
 * Live audience notice for a conversation (C1-REQ-17): reads `companion.settings`,
 * reacts immediately when keeping is turned on or off in Settings › Companion (via
 * `companionStore`), and never defaults to claiming privacy when unknown.
 */
function useConversationAudience(
  threadId: string,
  projectIdProp: string | null | undefined,
  savedLinkProp: string | null | undefined,
  audienceOverride: string | undefined,
): string {
  const storeSettings = useCompanion((state) => state.settings);
  const storeSettingsSeq = useCompanion((state) => state.settingsSeq);
  const keepSeq = useCompanion((state) => state.keepSeq);
  const statusHistory = useCompanion((state) => state.status?.history ?? null);
  const statusReason = useCompanion((state) => state.status?.reason ?? null);
  const told = useCompanion((state) => state.told);
  const storeRow = useCompanion(
    (state) =>
      // Another machine may hold one of the same id: the chat is of this device's.
      state.active?.rows.find((row) => row.id === threadId && row.machine.here) ??
      state.other?.page?.rows.find((row) => row.id === threadId) ??
      null,
  );

  const [settings, setSettings] = useState<CompanionSettingsVm | null>(storeSettings);
  const [fetchedRow, setFetchedRow] = useState<{
    threadId: string;
    projectId: string;
    saved: string | null;
  } | null>(null);
  const settingsSeqRef = useRef(storeSettingsSeq);
  const prevStatusTriggerRef = useRef(`${statusHistory}:${statusReason}:${told}`);
  const prevKeepSeqRef = useRef(keepSeq);

  // Reflect keeping updates from Settings › Companion at once.
  useEffect(() => {
    if (storeSettingsSeq !== settingsSeqRef.current) {
      settingsSeqRef.current = storeSettingsSeq;
      setSettings(storeSettings);
    }
  }, [storeSettings, storeSettingsSeq]);

  // Read fresh `companion.settings` on mount, thread switch, or window focus.
  useEffect(() => {
    if (audienceOverride !== undefined || threadId === "") return;
    let live = true;
    const refresh = () => {
      const seqAtStart = settingsSeqRef.current;
      void coreClient()
        .call("companion.settings", {})
        .then((next) => {
          if (live && settingsSeqRef.current === seqAtStart) {
            setSettings(next);
          }
        })
        .catch(() => {
          if (live && settingsSeqRef.current === seqAtStart) {
            setSettings(null);
          }
        });
    };
    refresh();
    window.addEventListener("focus", refresh);
    return () => {
      live = false;
      window.removeEventListener("focus", refresh);
    };
  }, [audienceOverride, threadId]);

  // Re-read when keeping changed directly (`companion.keep`) or background status shifted
  // without an accompanying `companionSettingsSaid` update.
  useEffect(() => {
    if (audienceOverride !== undefined) return;
    const nextStatusTrigger = `${statusHistory}:${statusReason}:${told}`;
    const keepChanged = keepSeq !== prevKeepSeqRef.current;
    const statusChanged = nextStatusTrigger !== prevStatusTriggerRef.current;
    prevKeepSeqRef.current = keepSeq;
    prevStatusTriggerRef.current = nextStatusTrigger;
    if (!keepChanged && !statusChanged) return;
    // If `storeSettingsSeq` just advanced for the same state transition, `storeSettings` is already fresh.
    if (!keepChanged && storeSettings !== null && settingsSeqRef.current === storeSettingsSeq) {
      return;
    }
    let live = true;
    const seqAtStart = settingsSeqRef.current;
    void coreClient()
      .call("companion.settings", {})
      .then((next) => {
        if (live && settingsSeqRef.current === seqAtStart) {
          setSettings(next);
        }
      })
      .catch(() => {
        if (live && settingsSeqRef.current === seqAtStart) {
          setSettings(null);
        }
      });
    return () => {
      live = false;
    };
  }, [
    audienceOverride,
    keepSeq,
    statusHistory,
    statusReason,
    told,
    storeSettings,
    storeSettingsSeq,
  ]);

  // Look up the thread's project & saved status when not supplied by props or `companionStore`.
  const hasKnownRow = projectIdProp !== undefined || storeRow !== null;
  useEffect(() => {
    if (audienceOverride !== undefined || hasKnownRow) return;
    let live = true;
    void (async () => {
      try {
        const activePage = await coreClient().call("companion.threads", {
          shelf: "active",
          limit: 200,
        });
        if (!live || !Array.isArray(activePage?.rows)) return;
        const foundActive = activePage.rows.find((row) => row.id === threadId);
        if (foundActive) {
          setFetchedRow({
            threadId,
            projectId: foundActive.project.id,
            saved: foundActive.saved,
          });
          return;
        }
        if ((activePage.counts?.settled ?? 0) > 0) {
          const settledPage = await coreClient().call("companion.threads", {
            shelf: "settled",
            limit: 200,
          });
          if (!live || !Array.isArray(settledPage?.rows)) return;
          const foundSettled = settledPage.rows.find((row) => row.id === threadId);
          if (foundSettled) {
            setFetchedRow({
              threadId,
              projectId: foundSettled.project.id,
              saved: foundSettled.saved,
            });
          }
        }
      } catch (raw: unknown) {
        // Leave projectId/saved unknown; resolver will never falsely claim privacy if ambiguous.
        if (live) logFailure("companion.chat.threads")(raw);
      }
    })();
    return () => {
      live = false;
    };
  }, [audienceOverride, hasKnownRow, threadId]);

  if (audienceOverride !== undefined) {
    return audienceOverride;
  }

  const matchedFetched = fetchedRow?.threadId === threadId ? fetchedRow : null;
  const resolvedProjectId =
    projectIdProp ?? storeRow?.project.id ?? matchedFetched?.projectId ?? null;
  const resolvedSavedLink = savedLinkProp ?? storeRow?.saved ?? matchedFetched?.saved ?? null;

  return resolveConversationAudience({
    settings,
    projectId: resolvedProjectId,
    savedLink: resolvedSavedLink,
  });
}

export const CompanionChat = forwardRef<CompanionChatHandle, CompanionChatProps>(
  function CompanionChat(
    {
      threadId,
      title,
      projectId,
      savedLink,
      initialDraft,
      initialDraftKey,
      draftHandover,
      onDraftHandoverApplied,
      audience: audienceOverride,
      onOpenInCompanion,
      subject = null,
      onSubjectRemoved,
      dictate,
      docked = false,
      className,
    },
    ref,
  ) {
    const audience = useConversationAudience(threadId, projectId, savedLink, audienceOverride);
    const [chat, setChat] = useState<ChatViewState>(INITIAL_CHAT_STATE);
    const [loaded, setLoaded] = useState(false);
    const [loadError, setLoadError] = useState<string | null>(null);
    const [draft, setDraft] = useState<string>(() => {
      const saved = readChatDraft(threadId);
      const initialToken =
        initialDraft && initialDraft.trim().length > 0
          ? initialDraftKey
            ? `id:${initialDraftKey}`
            : `text:${initialDraft}`
          : undefined;
      let next = applyHandoverToStorage(threadId, saved, initialDraft, initialToken);
      if (draftHandover && draftHandover.text.trim().length > 0) {
        next = applyHandoverToStorage(threadId, next, draftHandover.text, `id:${draftHandover.id}`);
      }
      return next;
    });
    const [sending, setSending] = useState(false);
    const [stopping, setStopping] = useState(false);
    const [sendError, setSendError] = useState<string | null>(null);
    const [atBottom, setAtBottom] = useState(true);

    const draftRef = useRef<string>(draft);
    const threadIdRef = useRef<string>(threadId);
    const pendingSendRef = useRef<PendingSend | null>(readPendingSend(threadId));
    const listRef = useRef<HTMLDivElement | null>(null);
    const inputRef = useRef<HTMLTextAreaElement | null>(null);
    const selectionRef = useRef<SelectionRange | null>(null);
    const atBottomRef = useRef<boolean>(true);
    const subjectRef = useRef(subject);
    subjectRef.current = subject;

    const setDraftSynced = useCallback((next: string) => {
      draftRef.current = next;
      setDraft(next);
    }, []);

    // Restore saved draft when switching to another thread (never auto-sends).
    useEffect(() => {
      threadIdRef.current = threadId;
      const saved = readChatDraft(threadId);
      setDraftSynced(saved);
      pendingSendRef.current = readPendingSend(threadId);
      setSendError(null);
      setSending(false);
      setStopping(false);
      atBottomRef.current = true;
      setAtBottom(true);
    }, [threadId, setDraftSynced]);

    // Apply `initialDraft` below any saved draft once per hand-over (never twice).
    useEffect(() => {
      if (!initialDraft || initialDraft.trim().length === 0) return;
      const token = initialDraftKey ? `id:${initialDraftKey}` : `text:${initialDraft}`;
      const merged = applyHandoverToStorage(threadId, draftRef.current, initialDraft, token);
      if (merged !== draftRef.current) {
        setDraftSynced(merged);
        pendingSendRef.current = null;
        clearPendingSend(threadId);
        setSendError(null);
      }
    }, [threadId, initialDraft, initialDraftKey, setDraftSynced]);

    const reportedHandoversRef = useRef<Set<string>>(new Set());

    // Apply prop-based hand-over for a mounted chat (story 1.5), once per id, and
    // confirm to the host only once the draft actually holds the handed-over text.
    useEffect(() => {
      if (!draftHandover || draftHandover.text.trim().length === 0) return;
      const token = `id:${draftHandover.id}`;
      const merged = applyHandoverToStorage(threadId, draftRef.current, draftHandover.text, token);
      if (merged !== draftRef.current) {
        setDraftSynced(merged);
        pendingSendRef.current = null;
        clearPendingSend(threadId);
        setSendError(null);
      }
      const held =
        draftRef.current.includes(draftHandover.text) || hasAppliedHandover(threadId, token);
      if (held && !reportedHandoversRef.current.has(draftHandover.id)) {
        reportedHandoversRef.current.add(draftHandover.id);
        inputRef.current?.focus();
        onDraftHandoverApplied?.(draftHandover.id, threadId);
      }
    }, [threadId, draftHandover, onDraftHandoverApplied, setDraftSynced]);

    // Expose imperative hand-over & focus for a mounted chat (story 1.5).
    useImperativeHandle(
      ref,
      () => ({
        handOverDraft(text: string, handoverId?: string): boolean {
          if (text.trim().length === 0) return false;
          const activeThread = threadIdRef.current;
          const token = handoverId ? `id:${handoverId}` : undefined;
          const merged = applyHandoverToStorage(activeThread, draftRef.current, text, token);
          if (merged !== draftRef.current) {
            setDraftSynced(merged);
            pendingSendRef.current = null;
            clearPendingSend(activeThread);
            setSendError(null);
          }
          const held =
            draftRef.current.includes(text) ||
            (token !== undefined && hasAppliedHandover(activeThread, token));
          if (held && handoverId) {
            reportedHandoversRef.current.add(handoverId);
          }
          return held;
        },
        focusComposer() {
          inputRef.current?.focus();
        },
      }),
      [setDraftSynced],
    );

    const lastEntry = chat.entries[chat.entries.length - 1];
    const timelineTailKey = `${chat.entries.length}:${
      lastEntry?.kind === "message"
        ? lastEntry.text.length
        : lastEntry?.kind === "tool"
          ? `${lastEntry.status}:${lastEntry.title ?? ""}`
          : (lastEntry?.message.length ?? 0)
    }:${chat.pending?.requestId ?? ""}:${chat.lastError ?? ""}`;

    // Follow newest text while the person is at the bottom of the timeline.
    useEffect(() => {
      if (!timelineTailKey || !atBottomRef.current) return;
      const el = listRef.current;
      if (!el) return;
      el.scrollTop = el.scrollHeight;
    }, [timelineTailKey]);

    const handleTimelineScroll = useCallback(() => {
      const el = listRef.current;
      if (!el) return;
      const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
      const nearBottom = distanceFromBottom <= BOTTOM_THRESHOLD_PX;
      atBottomRef.current = nearBottom;
      setAtBottom(nearBottom);
    }, []);

    const scrollToBottom = useCallback(() => {
      const el = listRef.current;
      if (!el) return;
      el.scrollTop = el.scrollHeight;
      atBottomRef.current = true;
      setAtBottom(true);
    }, []);

    // Stream transcript snapshots & live deltas via `companion.transcript` -> Protocol2ToAgUiAdapter -> reducer.
    useEffect(() => {
      let active = true;
      const adapter = new Protocol2ToAgUiAdapter();
      let afterSequence: number | undefined;
      let failures = 0;
      let retryTimer: ReturnType<typeof setTimeout> | null = null;

      setChat(INITIAL_CHAT_STATE);
      setLoaded(false);
      setLoadError(null);

      const wait = (ms: number) =>
        new Promise<void>((resolve) => {
          retryTimer = setTimeout(resolve, ms);
        });

      const follow = async () => {
        while (active) {
          try {
            const vm = await coreClient().call("companion.transcript", {
              threadId,
              ...(afterSequence === undefined ? {} : { afterSequence }),
            });
            if (!active) return;
            failures = 0;
            setLoadError(null);
            setLoaded(true);
            afterSequence = vm.sequence;
            const agUiEvents = adapter.adapt(vm);
            setChat((prev) => reduceAgUiEvents(prev, agUiEvents));
          } catch (err: unknown) {
            if (!active) return;
            const msg = errorMessage(err, "Could not load this conversation.");
            if (
              isCoreError(err) &&
              (err.code === "NOT_FOUND" || err.reason === "off" || err.reason === "revoked")
            ) {
              setLoadError(msg);
              setLoaded(true);
              return;
            }
            setLoadError(msg);
            setChat((prev) => (prev.live ? { ...prev, live: false } : prev));
            const delay =
              RETRY_BACKOFF_MS[Math.min(failures, RETRY_BACKOFF_MS.length - 1)] ?? 5_000;
            failures += 1;
            await wait(delay);
          }
        }
      };

      void follow();

      return () => {
        active = false;
        if (retryTimer !== null) clearTimeout(retryTimer);
      };
    }, [threadId]);

    const handleOpenInCompanion = useCallback(() => {
      if (onOpenInCompanion) {
        void Promise.resolve(onOpenInCompanion(threadId)).catch(logFailure("companion.open"));
        return;
      }
      void openCompanion({ threadId }).catch(logFailure("companion.open"));
    }, [onOpenInCompanion, threadId]);

    useEffect(
      () =>
        writesWhenAsked(
          () =>
            isChatDraftKept(threadIdRef.current, draftRef.current) &&
            unkeptChatDrafts().length === 0,
          () => chatDraftHere(threadIdRef.current, draftRef.current),
        ),
      [],
    );
    const handleDraftChange = useCallback(
      (value: string) => {
        setDraftSynced(value);
        writeChatDraft(threadId, value);
        // Editing text invalidates any failed send's idempotency id so a new
        // message gets a fresh commandId; leaving it unchanged preserves it for retry.
        const now = withSubject(value.trim(), subjectRef.current);
        if (pendingSendRef.current && pendingSendRef.current.text !== now) {
          pendingSendRef.current = null;
          clearPendingSend(threadId);
        }
        if (sendError !== null) setSendError(null);
      },
      [sendError, setDraftSynced, threadId],
    );

    const recordSelection = useCallback(() => {
      const el = inputRef.current;
      if (!el) return;
      selectionRef.current = {
        start: el.selectionStart ?? el.value.length,
        end: el.selectionEnd ?? el.value.length,
      };
    }, []);

    const handleDictated = useCallback(
      (text: string) => {
        const el = inputRef.current;
        const activeSelection =
          el && document.activeElement === el
            ? {
                start: el.selectionStart ?? el.value.length,
                end: el.selectionEnd ?? el.value.length,
              }
            : selectionRef.current;
        const { value, cursor } = insertDictatedText(draftRef.current, text, activeSelection);
        handleDraftChange(value);
        selectionRef.current = { start: cursor, end: cursor };
        requestAnimationFrame(() => {
          const target = inputRef.current;
          if (!target) return;
          target.focus();
          target.setSelectionRange(cursor, cursor);
        });
      },
      [handleDraftChange],
    );

    const dispatchSend = useCallback(async () => {
      const sentRaw = draftRef.current;
      const trimmed = sentRaw.trim();
      if (trimmed.length === 0 || sending) return;

      const sendThreadId = threadId;
      const text = withSubject(trimmed, subjectRef.current);

      // C2-REQ-10: reuse the exact same commandId & messageId if retrying this text.
      let pending = pendingSendRef.current;
      if (!pending || pending.text !== text) {
        const id = mintCommandId();
        pending = { text, commandId: id, messageId: id };
        pendingSendRef.current = pending;
        writePendingSend(sendThreadId, pending);
      }

      setSending(true);
      setSendError(null);
      try {
        await coreClient().call("companion.send", {
          threadId: sendThreadId,
          text,
          commandId: pending.commandId,
          messageId: pending.messageId,
        });
        if (pendingSendRef.current?.commandId === pending.commandId) {
          pendingSendRef.current = null;
        }
        clearPendingSend(sendThreadId);
        // Clear only what was sent; preserve anything typed while the send was in flight.
        const latest =
          sendThreadId === threadIdRef.current ? draftRef.current : readChatDraft(sendThreadId);
        const remaining = clearSentFromDraft(latest, sentRaw, trimmed);
        if (remaining.length === 0) {
          clearChatDraft(sendThreadId);
        } else {
          writeChatDraft(sendThreadId, remaining);
        }
        if (sendThreadId === threadIdRef.current) {
          setDraftSynced(remaining);
        }
      } catch (err: unknown) {
        logFailure("companion.send")(err);
        if (sendThreadId === threadIdRef.current) {
          setSendError(errorMessage(err, "Message could not be sent."));
        }
      } finally {
        if (sendThreadId === threadIdRef.current) {
          setSending(false);
        }
      }
    }, [sending, setDraftSynced, threadId]);

    const handleStop = useCallback(async () => {
      if (stopping) return;
      setStopping(true);
      try {
        await coreClient().call("companion.stop", {
          threadId,
          commandId: mintCommandId(),
        });
      } catch (err: unknown) {
        logFailure("companion.stop")(err);
        setSendError(errorMessage(err, "Could not stop the current turn."));
      } finally {
        setStopping(false);
      }
    }, [stopping, threadId]);

    const handleKeyDown = useCallback(
      (event: KeyboardEvent<HTMLTextAreaElement>) => {
        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
          event.preventDefault();
          void dispatchSend();
        }
      },
      [dispatchSend],
    );

    const heading = title ?? (chat.title.trim().length > 0 ? chat.title : "Conversation");
    const isRunning = chat.runPhase === "running" || chat.runPhase === "waiting";
    const statusText = runPhaseLabel(chat.runPhase, chat.live, loaded);

    return (
      <section
        aria-label={heading}
        data-testid="companion-chat"
        data-thread-id={threadId}
        data-run-phase={chat.runPhase}
        className={cn("flex h-full min-h-0 flex-col bg-background text-foreground", className)}
      >
        {/* Header: title, run state, and link to T3 Code */}
        <header className="flex shrink-0 items-center justify-between gap-2 border-border border-b px-3 py-2">
          <div className="min-w-0 flex-1">
            {!docked && <h2 className="truncate font-semibold text-sm">{heading}</h2>}
            <div
              className="flex items-center gap-1.5 text-muted-foreground text-xs"
              data-testid="companion-chat-status"
            >
              {isRunning && <Loader2 className="size-3 animate-spin" aria-hidden />}
              <span>{statusText}</span>
            </div>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="h-7 shrink-0 gap-1 px-2 text-xs"
            onClick={handleOpenInCompanion}
            title="Open in T3 Code"
          >
            <ExternalLink className="size-3.5" aria-hidden />
            <span>T3 Code</span>
          </Button>
        </header>

        {/* Scrollable timeline */}
        <div
          ref={listRef}
          onScroll={handleTimelineScroll}
          className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-y-auto px-3 py-3"
          data-testid="companion-chat-timeline"
        >
          {/* CV/AD-8: who can read this conversation stands above its first message */}
          <p
            className="rounded-md bg-muted/50 px-2.5 py-1.5 text-muted-foreground text-xs"
            data-testid="companion-chat-audience"
          >
            {audience}
          </p>

          {loadError && (
            <div
              role="alert"
              data-testid="companion-chat-load-error"
              className="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-2 text-destructive text-xs"
            >
              {loadError}
            </div>
          )}

          {loaded && chat.entries.length === 0 && !loadError && (
            <p className="py-4 text-center text-muted-foreground text-xs">
              No messages yet. Write below to continue this conversation.
            </p>
          )}

          {chat.entries.map((entry) => {
            if (entry.kind === "tool") {
              return <FoldedToolCall key={entry.id} entry={entry} />;
            }
            if (entry.kind === "error") {
              return (
                <div
                  key={entry.id}
                  role="alert"
                  className="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-destructive text-xs"
                >
                  {entry.message}
                </div>
              );
            }
            if (entry.role === "user") {
              const said = readSubject(entry.text);
              return (
                <div
                  key={entry.id}
                  data-testid="companion-chat-user-message"
                  className="ml-6 self-end rounded-xl bg-primary px-3 py-2 text-primary-foreground text-sm"
                >
                  {said.subject !== null && (
                    <p
                      className="truncate text-xs opacity-80"
                      data-testid="companion-chat-said-subject"
                      title={said.subject.link}
                    >
                      About: {said.subject.title}
                    </p>
                  )}
                  <p className="whitespace-pre-wrap break-words">{said.text}</p>
                </div>
              );
            }
            return (
              <div
                key={entry.id}
                data-testid="companion-chat-assistant-message"
                data-streaming={entry.streaming ? "true" : "false"}
                className="mr-4 rounded-xl bg-muted/60 px-3 py-2 text-foreground"
              >
                <AgentAnswer body={entry.text} />
                {entry.streaming && (
                  <span
                    aria-hidden="true"
                    className="mt-1 inline-block h-3 w-1.5 animate-pulse rounded-xs bg-foreground/60 align-middle"
                  />
                )}
              </div>
            );
          })}

          {chat.pending !== null && (
            <PendingApprovalLink pending={chat.pending} onOpen={handleOpenInCompanion} />
          )}

          {chat.runPhase === "failed" && chat.lastError && (
            <div
              role="alert"
              className="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-destructive text-xs"
            >
              {chat.lastError}
            </div>
          )}
        </div>

        {!atBottom && (
          <div className="flex shrink-0 justify-center border-border/60 border-t bg-background px-3 py-1">
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-7 gap-1 text-xs"
              onClick={scrollToBottom}
              data-testid="companion-chat-scroll-bottom"
            >
              <ArrowDown className="size-3.5" aria-hidden />
              Jump to latest
            </Button>
          </div>
        )}

        {/* Composer footer */}
        <footer className="flex shrink-0 flex-col gap-2 border-border border-t px-3 py-2.5">
          <p
            className="text-meta text-muted-foreground"
            data-testid="companion-chat-composer-audience"
          >
            {audience}
          </p>
          {sendError && (
            <div
              role="alert"
              data-testid="companion-chat-send-error"
              className="flex items-center justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5 text-destructive text-xs"
            >
              <span className="min-w-0 flex-1 break-words">{sendError}</span>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="h-6 shrink-0 px-2 text-xs"
                disabled={sending}
                onClick={() => void dispatchSend()}
              >
                Retry
              </Button>
            </div>
          )}

          {subject !== null && (
            <div className="flex min-w-0" data-testid="companion-chat-subject">
              <span className="inline-flex min-w-0 items-center gap-1 rounded-md border border-border bg-secondary py-0.5 pr-0.5 pl-2 text-secondary-foreground text-xs">
                <span className="truncate" title={subject.link}>
                  About: <span className="font-medium">{subject.title}</span>
                </span>
                {onSubjectRemoved !== undefined && (
                  <button
                    type="button"
                    aria-label={`Do not send what this is about: ${subject.title}`}
                    onClick={() => {
                      onSubjectRemoved();
                      inputRef.current?.focus();
                    }}
                    className="grid size-6 shrink-0 place-items-center rounded hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
                  >
                    <X className="size-3.5" aria-hidden />
                  </button>
                )}
              </span>
            </div>
          )}
          <div className="flex items-end gap-2">
            <textarea
              {...KEPT}
              ref={inputRef}
              aria-label="Message"
              data-testid="companion-chat-input"
              value={draft}
              onChange={(event) => {
                selectionRef.current = {
                  start: event.target.selectionStart ?? event.target.value.length,
                  end: event.target.selectionEnd ?? event.target.value.length,
                };
                handleDraftChange(event.target.value);
              }}
              onSelect={recordSelection}
              onKeyUp={recordSelection}
              onClick={recordSelection}
              onKeyDown={handleKeyDown}
              placeholder="Write a message…"
              rows={2}
              className="max-h-40 min-h-[2.5rem] flex-1 resize-y rounded-md border border-input bg-background px-2.5 py-1.5 text-sm placeholder:text-muted-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
            />
            <div className="flex shrink-0 flex-col gap-1">
              {isRunning && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="h-8 gap-1 px-2.5 text-xs"
                  disabled={stopping}
                  onClick={() => void handleStop()}
                  data-testid="companion-chat-stop"
                >
                  <Square className="size-3 fill-current" aria-hidden />
                  Stop
                </Button>
              )}
              <Button
                type="button"
                size="sm"
                className="h-8 gap-1 px-2.5 text-xs"
                disabled={sending || draft.trim().length === 0}
                onClick={() => void dispatchSend()}
                data-testid="companion-chat-send"
              >
                {sending ? (
                  <Loader2 className="size-3.5 animate-spin" aria-hidden />
                ) : (
                  <Send className="size-3.5" aria-hidden />
                )}
                Send
              </Button>
            </div>
          </div>
          <DictationMic onDictated={handleDictated} disabled={sending} start={dictate} />
        </footer>
      </section>
    );
  },
);
