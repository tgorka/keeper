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
 *   window (`companionOpen({ threadId })`) — NEVER with an Approve/Decline
 *   button here.
 * - No draft (initial, restored across restart, or edited) is ever sent
 *   automatically: only the person's explicit Send / Retry action dispatches
 *   `companion.send`.
 * - Each send carries one `commandId` (reused on retry after a dropped
 *   connection) so T3 applies the send at most once.
 */
import {
  AlertCircle,
  CheckCircle2,
  ChevronRight,
  ExternalLink,
  Loader2,
  Send,
  Square,
  Wrench,
  XCircle,
} from "lucide-react";
import { type KeyboardEvent, useCallback, useEffect, useRef, useState } from "react";
import { AgentAnswer } from "@/components/agents/agent-answer";
import { Button } from "@/components/ui/button";
import { coreClient, isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { companionOpen } from "@/lib/ipc/client";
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
  clearChatDraft,
  clearPendingSend,
  mintCommandId,
  type PendingSend,
  readChatDraft,
  readPendingSend,
  writeChatDraft,
  writePendingSend,
} from "./draft-storage";
import { Protocol2ToAgUiAdapter } from "./protocol-to-agui";

export const DEFAULT_CHAT_AUDIENCE =
  "Private on this device — only you and T3 Code read this conversation.";

const RETRY_BACKOFF_MS = [1_000, 2_000, 5_000, 10_000];

export interface CompanionChatProps {
  /** The T3 conversation id to follow and talk in. */
  threadId: string;
  /** Optional title override; defaults to the thread's title from T3. */
  title?: string;
  /**
   * Optional prefilled draft (e.g. from a command or file comment). Never sent
   * automatically — only stored in the composer for the person to send.
   */
  initialDraft?: string;
  /**
   * Who can read this conversation, displayed above the first message (CV/AD-8).
   */
  audience?: string;
  /**
   * Opens this conversation in T3's own window. Defaults to `companionOpen({ threadId })`.
   */
  onOpenInCompanion?: (threadId: string) => void | Promise<void>;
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

export function CompanionChat({
  threadId,
  title,
  initialDraft,
  audience = DEFAULT_CHAT_AUDIENCE,
  onOpenInCompanion,
  className,
}: CompanionChatProps) {
  const [chat, setChat] = useState<ChatViewState>(INITIAL_CHAT_STATE);
  const [loaded, setLoaded] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState<string>(() => {
    const saved = readChatDraft(threadId);
    if (saved.length > 0) return saved;
    return initialDraft ?? "";
  });
  const [sending, setSending] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [sendError, setSendError] = useState<string | null>(null);

  const pendingSendRef = useRef<PendingSend | null>(readPendingSend(threadId));
  const listRef = useRef<HTMLDivElement | null>(null);

  // Restore saved draft when switching to another thread (never auto-sends).
  useEffect(() => {
    const saved = readChatDraft(threadId);
    const nextDraft = saved.length > 0 ? saved : (initialDraft ?? "");
    setDraft(nextDraft);
    if (saved.length === 0 && initialDraft && initialDraft.length > 0) {
      writeChatDraft(threadId, initialDraft);
    }
    pendingSendRef.current = readPendingSend(threadId);
    setSendError(null);
    setSending(false);
    setStopping(false);
  }, [threadId, initialDraft]);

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
          const delay = RETRY_BACKOFF_MS[Math.min(failures, RETRY_BACKOFF_MS.length - 1)] ?? 5_000;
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
    void companionOpen({ threadId }).catch(logFailure("companion.open"));
  }, [onOpenInCompanion, threadId]);

  const handleDraftChange = useCallback(
    (value: string) => {
      setDraft(value);
      writeChatDraft(threadId, value);
      // Editing text invalidates any failed send's idempotency id so a new
      // message gets a fresh commandId; leaving it unchanged preserves it for retry.
      if (pendingSendRef.current && pendingSendRef.current.text !== value.trim()) {
        pendingSendRef.current = null;
        clearPendingSend(threadId);
      }
      if (sendError !== null) setSendError(null);
    },
    [sendError, threadId],
  );

  const dispatchSend = useCallback(async () => {
    const trimmed = draft.trim();
    if (trimmed.length === 0 || sending) return;

    // C2-REQ-10: reuse the exact same commandId & messageId if retrying this text.
    let pending = pendingSendRef.current;
    if (!pending || pending.text !== trimmed) {
      const id = mintCommandId();
      pending = { text: trimmed, commandId: id, messageId: id };
      pendingSendRef.current = pending;
      writePendingSend(threadId, pending);
    }

    setSending(true);
    setSendError(null);
    try {
      await coreClient().call("companion.send", {
        threadId,
        text: trimmed,
        commandId: pending.commandId,
        messageId: pending.messageId,
      });
      pendingSendRef.current = null;
      clearPendingSend(threadId);
      clearChatDraft(threadId);
      setDraft("");
    } catch (err: unknown) {
      logFailure("companion.send")(err);
      setSendError(errorMessage(err, "Message could not be sent."));
    } finally {
      setSending(false);
    }
  }, [draft, sending, threadId]);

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
          <h2 className="truncate font-semibold text-sm">{heading}</h2>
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
            return (
              <div
                key={entry.id}
                data-testid="companion-chat-user-message"
                className="ml-6 self-end rounded-xl bg-primary px-3 py-2 text-primary-foreground text-sm"
              >
                <p className="whitespace-pre-wrap break-words">{entry.text}</p>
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

      {/* Composer footer */}
      <footer className="flex shrink-0 flex-col gap-2 border-border border-t px-3 py-2.5">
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

        <div className="flex items-end gap-2">
          <textarea
            aria-label="Message"
            data-testid="companion-chat-input"
            value={draft}
            onChange={(event) => handleDraftChange(event.target.value)}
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
      </footer>
    </section>
  );
}
