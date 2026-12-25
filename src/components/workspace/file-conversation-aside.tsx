/**
 * Docked conversation panel inside `FileWorkspace`'s `aside` slot (story 1.5; C1-REQ-16,
 * C1-REQ-17, CV/AD-3, CV/AD-5, CV/AD-8).
 *
 * Shows which conversation is docked beside the file, lets the person switch among recent local
 * conversations or open a new one in T3 Code, detaches to T3's window, states plainly when a
 * pinned conversation lives on a linked machine (or says neither local nor linked when this
 * machine's environment is unknown), and mounts `LazyCompanionChat` inside an error boundary
 * so a chunk load failure never drops handed-over comments.
 */
import {
  ChevronDown,
  ExternalLink,
  Loader2,
  MessageSquarePlus,
  Pin,
  RefreshCw,
} from "lucide-react";
import { Component, type ReactNode, type RefObject, Suspense, useId, useState } from "react";
import {
  type CompanionChatHandle,
  type CompanionChatProps,
  type DraftHandover,
  LazyCompanionChat,
} from "@/components/companion-chat/lazy";
import { Button } from "@/components/ui/button";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { PinnedLocality } from "./file-conversation-storage";

export interface FileConversationHeaderProps {
  /** Currently docked local thread id, or `null` when choosing. */
  activeThreadId: string | null;
  /** Title shown for the active thread. */
  activeTitle: string;
  /** Whether the active thread is the device's local pinned conversation. */
  isActivePinned: boolean;
  /** Whether the conversation picker is open. */
  pickerOpen: boolean;
  onTogglePicker(): void;
  /** Detach the active conversation to T3 Code's own window. */
  onDetach(): void;
}

export function FileConversationHeader({
  activeThreadId,
  activeTitle,
  isActivePinned,
  pickerOpen,
  onTogglePicker,
  onDetach,
}: FileConversationHeaderProps) {
  return (
    <div className="flex min-w-0 items-center gap-1" data-testid="file-conversation-header">
      <button
        type="button"
        aria-expanded={pickerOpen}
        aria-label="Change conversation"
        data-testid="file-conversation-switcher"
        onClick={onTogglePicker}
        className="flex min-w-0 flex-1 items-center gap-1 rounded px-1.5 py-0.5 text-left font-medium text-foreground text-xs hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
      >
        {isActivePinned && <Pin className="size-3 shrink-0 text-muted-foreground" aria-hidden />}
        <span className="truncate">{activeTitle}</span>
        <ChevronDown className="size-3 shrink-0 text-muted-foreground" aria-hidden />
      </button>
      {activeThreadId !== null && (
        <button
          type="button"
          onClick={onDetach}
          aria-label="Detach to T3 Code"
          title="Open this conversation in T3 Code's window"
          data-testid="file-conversation-detach"
          className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-muted-foreground text-xs hover:bg-accent hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring"
        >
          <ExternalLink className="size-3" aria-hidden />
          <span>Detach</span>
        </button>
      )}
    </div>
  );
}

export interface FileConversationAsideProps {
  /** Active local thread id, or `null` when the person has not picked one yet. */
  activeThreadId: string | null;
  /** Display title for the active thread, when known. */
  activeTitle: string | undefined;
  /** Project id of the active thread, when known. */
  activeProjectId?: string | null;
  /** Saved `keeper://` link of the active thread, when known. */
  activeSavedLink?: string | null;
  /** Device's pinned conversation (local, linked, or unknown), if any. */
  pinned: PinnedConversationVm | null;
  /** Where `pinned` lives relative to this device, or `null` when there is no pinned conversation. */
  pinnedLocality: PinnedLocality | null;
  /** Recent local conversations from `companion.threads`. */
  recentThreads: readonly ThreadRowVm[];
  /** Whether the conversation picker overlay is open over an active chat. */
  pickerOpen: boolean;
  onClosePicker(): void;
  /** Select a local conversation to dock beside this file. */
  onSelectThread(threadId: string): void;
  /** Open a specific conversation (local or linked) in T3 Code's own window. */
  onOpenInCompanion(target: { threadId?: string; environmentId?: string; prompt?: string }): void;
  /** Refresh the list of recent local conversations from T3 Code. */
  onRefreshThreads(): void;
  refreshing?: boolean;
  /** Latest draft hand-over from passage comments (story 1.4). */
  draftHandover: DraftHandover | null;
  /** Called once `CompanionChat` confirms the draft holds `draftHandover`. */
  onDraftHandoverApplied?: (id: string, threadId: string) => void;
  /** Called if the lazy `CompanionChat` chunk fails to load. */
  onChatLoadError?: (error: Error) => void;
  /** Bumped to retry loading a failed chat chunk. */
  chatRetryKey?: number;
  /** Imperative ref to the mounted `CompanionChat`. */
  chatRef: RefObject<CompanionChatHandle | null>;
  /** What else the host tells the chat: what it is about, and how it stands there. */
  chat?: Pick<CompanionChatProps, "subject" | "onSubjectRemoved" | "dictate" | "docked">;
}

interface ChatChunkBoundaryProps {
  resetKey: string;
  onError?: (error: Error) => void;
  onOpenInCompanion(): void;
  children: ReactNode;
}

interface ChatChunkBoundaryState {
  failed: Error | null;
  prevResetKey: string;
}

class ChatChunkBoundary extends Component<ChatChunkBoundaryProps, ChatChunkBoundaryState> {
  state: ChatChunkBoundaryState = {
    failed: null,
    prevResetKey: this.props.resetKey,
  };

  static getDerivedStateFromProps(
    props: ChatChunkBoundaryProps,
    state: ChatChunkBoundaryState,
  ): Partial<ChatChunkBoundaryState> | null {
    if (props.resetKey !== state.prevResetKey) {
      return { failed: null, prevResetKey: props.resetKey };
    }
    return null;
  }

  static getDerivedStateFromError(error: unknown): Partial<ChatChunkBoundaryState> {
    return {
      failed: error instanceof Error ? error : new Error("Could not load conversation view."),
    };
  }

  componentDidCatch(error: unknown): void {
    const err = error instanceof Error ? error : new Error("Could not load conversation view.");
    this.props.onError?.(err);
  }

  render() {
    if (this.state.failed !== null) {
      return (
        <div
          role="alert"
          data-testid="companion-chat-chunk-error"
          className="flex h-full flex-col items-center justify-center gap-2 px-4 text-center text-xs"
        >
          <p className="font-medium text-foreground">Could not open the conversation view.</p>
          <p className="text-muted-foreground">
            Open this conversation in T3 Code’s window or try again.
          </p>
          <div className="flex flex-wrap justify-center gap-2">
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-7 text-xs"
              onClick={() => this.setState({ failed: null })}
            >
              Try again
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-7 gap-1.5 text-xs"
              onClick={this.props.onOpenInCompanion}
            >
              <ExternalLink className="size-3.5" aria-hidden />
              Open in T3 Code
            </Button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

function LinkedPinnedNotice({ pinned, onOpen }: { pinned: PinnedConversationVm; onOpen(): void }) {
  return (
    <div
      className="rounded-md border border-border bg-muted/40 p-2.5 text-xs"
      data-testid="linked-pinned-notice"
    >
      <p className="font-medium text-foreground">
        “{pinned.label}” is pinned on a linked machine
        {pinned.environmentId ? ` (${pinned.environmentId})` : ""}.
      </p>
      <p className="mt-1 text-muted-foreground">
        Keeper’s docked chat speaks to T3 Code on this device only. Open your pinned conversation in
        T3 Code’s window instead.
      </p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        className="mt-2 h-7 gap-1.5 text-xs"
        onClick={onOpen}
      >
        <ExternalLink className="size-3.5" aria-hidden />
        Open “{pinned.label}” in T3 Code
      </Button>
    </div>
  );
}

function UnknownPinnedNotice({ pinned, onOpen }: { pinned: PinnedConversationVm; onOpen(): void }) {
  return (
    <div
      className="rounded-md border border-border bg-muted/40 p-2.5 text-xs"
      data-testid="unknown-pinned-notice"
    >
      <p className="font-medium text-foreground">“{pinned.label}” is pinned.</p>
      <p className="mt-1 text-muted-foreground">
        Keeper cannot tell yet which machine it belongs to. Open it in T3 Code’s window, or choose a
        conversation below.
      </p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        className="mt-2 h-7 gap-1.5 text-xs"
        onClick={onOpen}
      >
        <ExternalLink className="size-3.5" aria-hidden />
        Open “{pinned.label}” in T3 Code
      </Button>
    </div>
  );
}

function ConversationChooser({
  activeThreadId,
  pinned,
  pinnedLocality,
  recentThreads,
  onSelectThread,
  onOpenInCompanion,
  onRefreshThreads,
  refreshing = false,
}: {
  activeThreadId: string | null;
  pinned: PinnedConversationVm | null;
  pinnedLocality: PinnedLocality | null;
  recentThreads: readonly ThreadRowVm[];
  onSelectThread(threadId: string): void;
  onOpenInCompanion(target: { threadId?: string; environmentId?: string; prompt?: string }): void;
  onRefreshThreads(): void;
  refreshing?: boolean;
}) {
  const listId = useId();

  return (
    <div
      className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-3 py-3 text-xs"
      data-testid="file-conversation-chooser"
    >
      {pinned !== null && pinnedLocality === "linked" && (
        <LinkedPinnedNotice
          pinned={pinned}
          onOpen={() =>
            onOpenInCompanion({
              threadId: pinned.threadId,
              environmentId: pinned.environmentId ?? undefined,
            })
          }
        />
      )}

      {pinned !== null && pinnedLocality === "unknown" && (
        <UnknownPinnedNotice
          pinned={pinned}
          onOpen={() =>
            onOpenInCompanion({
              threadId: pinned.threadId,
              environmentId: pinned.environmentId ?? undefined,
            })
          }
        />
      )}

      {pinned !== null && pinnedLocality === "local" && (
        <div className="flex flex-col gap-1">
          <div className="font-medium text-meta text-muted-foreground uppercase tracking-wide">
            Pinned on this device
          </div>
          <button
            type="button"
            aria-current={activeThreadId === pinned.threadId ? "true" : undefined}
            onClick={() => onSelectThread(pinned.threadId)}
            className="flex items-center justify-between gap-2 rounded-md border border-border bg-background px-2.5 py-2 text-left hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          >
            <span className="flex min-w-0 items-center gap-1.5">
              <Pin className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
              <span className="truncate font-medium text-foreground">{pinned.label}</span>
            </span>
            {activeThreadId === pinned.threadId && (
              <span className="shrink-0 text-muted-foreground">Current</span>
            )}
          </button>
        </div>
      )}

      <div className="flex flex-col gap-1.5">
        <div className="flex items-center justify-between gap-2">
          <span
            id={listId}
            className="font-medium text-meta text-muted-foreground uppercase tracking-wide"
          >
            Recent conversations
          </span>
          <button
            type="button"
            onClick={onRefreshThreads}
            disabled={refreshing}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <RefreshCw className={`size-3 ${refreshing ? "animate-spin" : ""}`} aria-hidden />
            Refresh
          </button>
        </div>

        {recentThreads.length === 0 ? (
          <p className="rounded-md border border-border/70 border-dashed px-2.5 py-3 text-center text-muted-foreground">
            No recent conversations on this device yet.
          </p>
        ) : (
          <ul aria-labelledby={listId} className="flex flex-col gap-1">
            {recentThreads.map((row) => {
              const selected = activeThreadId === row.id;
              return (
                <li key={row.id}>
                  <button
                    type="button"
                    aria-current={selected ? "true" : undefined}
                    onClick={() => onSelectThread(row.id)}
                    className="flex w-full items-center justify-between gap-2 rounded-md border border-border/70 bg-background px-2.5 py-2 text-left hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
                  >
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium text-foreground">
                        {row.title.trim() || row.id}
                      </span>
                      <span className="block truncate text-meta text-muted-foreground">
                        {row.project.title || row.project.folder}
                        {row.state === "working" ? " · Working" : ""}
                        {row.state === "needs_you" ? " · Needs you" : ""}
                      </span>
                    </span>
                    {selected && <span className="shrink-0 text-muted-foreground">Current</span>}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>

      <div className="mt-auto border-border border-t pt-2.5">
        <Button
          type="button"
          size="sm"
          variant="outline"
          className="h-8 w-full justify-center gap-1.5 text-xs"
          onClick={() => onOpenInCompanion({ prompt: "" })}
        >
          <MessageSquarePlus className="size-3.5" aria-hidden />
          New conversation in T3 Code
        </Button>
      </div>
    </div>
  );
}

export function FileConversationAside({
  activeThreadId,
  activeTitle,
  activeProjectId,
  activeSavedLink,
  pinned,
  pinnedLocality,
  recentThreads,
  pickerOpen,
  onClosePicker,
  onSelectThread,
  onOpenInCompanion,
  onRefreshThreads,
  refreshing,
  draftHandover,
  onDraftHandoverApplied,
  onChatLoadError,
  chatRetryKey = 0,
  chatRef,
  chat,
}: FileConversationAsideProps) {
  const [openError, setOpenError] = useState<string | null>(null);

  const handleOpenInCompanion = (target: {
    threadId?: string;
    environmentId?: string;
    prompt?: string;
  }) => {
    setOpenError(null);
    try {
      onOpenInCompanion(target);
    } catch (error: unknown) {
      setOpenError(error instanceof Error ? error.message : "Could not open T3 Code.");
    }
  };

  if (activeThreadId === null || pickerOpen) {
    return (
      <div className="flex h-full min-h-0 flex-col bg-background text-foreground">
        {openError && (
          <p role="alert" className="border-border border-b px-3 py-1.5 text-destructive text-xs">
            {openError}
          </p>
        )}
        <ConversationChooser
          activeThreadId={activeThreadId}
          pinned={pinned}
          pinnedLocality={pinnedLocality}
          recentThreads={recentThreads}
          onSelectThread={(threadId) => {
            onSelectThread(threadId);
            onClosePicker();
          }}
          onOpenInCompanion={handleOpenInCompanion}
          onRefreshThreads={onRefreshThreads}
          refreshing={refreshing}
        />
      </div>
    );
  }

  return (
    <ChatChunkBoundary
      resetKey={`${activeThreadId}:${chatRetryKey}`}
      onError={onChatLoadError}
      onOpenInCompanion={() => handleOpenInCompanion({ threadId: activeThreadId })}
    >
      <Suspense
        fallback={
          <div
            className="flex h-full items-center justify-center gap-2 text-muted-foreground text-xs"
            role="status"
            aria-busy="true"
          >
            <Loader2 className="size-4 animate-spin" aria-hidden />
            <span>Opening conversation…</span>
          </div>
        }
      >
        <LazyCompanionChat
          {...chat}
          ref={chatRef}
          threadId={activeThreadId}
          title={activeTitle}
          projectId={activeProjectId}
          savedLink={activeSavedLink}
          draftHandover={draftHandover}
          onDraftHandoverApplied={onDraftHandoverApplied}
          onOpenInCompanion={(id) => handleOpenInCompanion({ threadId: id })}
        />
      </Suspense>
    </ChatChunkBoundary>
  );
}
