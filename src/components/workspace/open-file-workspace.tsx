/**
 * Full in-app file workspace host: pairs `FileWorkspace` (slot layout) with the open file's
 * docked local T3 conversation (story 1.5; C1-REQ-16..19, CV/AD-3, CV/AD-5, CV/AD-8, CV/AD-9).
 *
 * Loaded lazily when a file opens from the river map so none of the workspace controls,
 * conversation chooser, or `@ag-ui/core` chat view enter the river map's initial chunk.
 */
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import type { CompanionChatHandle, DraftHandover } from "@/components/companion-chat/lazy";
import { coreClient, isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { companionOpen, type PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { ensurePinnedCompanion } from "@/lib/stores/pinned-companion";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import type { PutCommentsInChat } from "@/lib/viewers/comment-types";
import { FileConversationAside, FileConversationHeader } from "./file-conversation-aside";
import {
  classifyPinnedLocality,
  readFileConversation,
  resolveInitialConversation,
  type WithOptionalEnvironmentId,
  writeFileConversation,
} from "./file-conversation-storage";
import { FileWorkspace } from "./file-workspace";

export interface OpenFileWorkspaceProps {
  /** Accessible name for the workspace region (the open file's title). */
  label: string;
  /** Stable `keeper://` link identifying the open file on this device. */
  fileLink: string;
  /** Optional custom aside slot (e.g. story 6.7 docking a room in place of companion chat). */
  asideSlot?: ReactNode;
  /** Accessible name when a custom `asideSlot` is provided. */
  asideLabel?: string;
  /** Short label when a custom `asideSlot` is provided. */
  asideShortLabel?: string;
  /** Optional opener override for opening T3 Code's window. */
  openCompanion?: (target: {
    threadId?: string;
    environmentId?: string;
    prompt?: string;
  }) => Promise<boolean>;
  /** Optional reader for the device's pinned conversation (defaults to `ensurePinnedCompanion`). */
  readPinnedCompanion?: () => PinnedConversationVm | null | Promise<PinnedConversationVm | null>;
  /** Render prop receiving comment hand-over hooks to wire into `LeafViewer`. */
  children: (hooks: {
    commentThreadId?: string;
    onPutCommentsInChat?: PutCommentsInChat;
  }) => ReactNode;
}

type CompanionLoadState =
  | { kind: "checking" }
  | { kind: "unavailable"; reason: CompanionStatusVm["reason"] | null; sentence: string }
  | {
      kind: "ready";
      status: WithOptionalEnvironmentId<CompanionStatusVm>;
      threadsPage: WithOptionalEnvironmentId<ThreadsPageVm> | null;
      threads: ThreadRowVm[];
      pinned: PinnedConversationVm | null;
    };

let handoverSeq = 0;

function quietNoCompanionMessage(
  reason: CompanionStatusVm["reason"] | null,
  sentence: string,
): { text: string; showSettings: boolean } {
  if (reason === "unavailable") {
    return {
      text: sentence || "T3 Code companion is not available in this build of keeper.",
      showSettings: false,
    };
  }
  if (reason === "off" || reason === "no_cli" || reason === "not_connected" || reason === null) {
    return {
      text: "No companion connected on this device — install T3 Code and turn it on in Settings › Companion to talk beside files.",
      showSettings: true,
    };
  }
  return {
    text: `${sentence || "Companion is not connected on this device."} Open Settings › Companion to connect.`,
    showSettings: true,
  };
}

function openCompanionSettings(): void {
  settingsUiStore.getState().revealSection("companion");
  primaryViewStore.getState().setView("settings");
}

export function OpenFileWorkspace({
  label,
  fileLink,
  asideSlot,
  asideLabel,
  asideShortLabel,
  openCompanion = companionOpen,
  readPinnedCompanion = ensurePinnedCompanion,
  children,
}: OpenFileWorkspaceProps) {
  const [companionState, setCompanionState] = useState<CompanionLoadState>({ kind: "checking" });
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [draftHandover, setDraftHandover] = useState<DraftHandover | null>(null);
  const [revealAsideSeq, setRevealAsideSeq] = useState(0);
  const [chatRetryKey, setChatRetryKey] = useState(0);

  const chatRef = useRef<CompanionChatHandle | null>(null);
  const activeThreadRef = useRef<string | null>(null);
  activeThreadRef.current = activeThreadId;
  const pickerOpenRef = useRef(false);
  pickerOpenRef.current = pickerOpen;
  const companionKindRef = useRef<CompanionLoadState["kind"]>("checking");
  companionKindRef.current = companionState.kind;
  const chatChunkFailedRef = useRef(false);
  const pendingHandoversRef = useRef(new Map<string, (placed: boolean) => void>());

  const rejectPendingHandovers = useCallback(() => {
    for (const resolve of pendingHandoversRef.current.values()) {
      resolve(false);
    }
    pendingHandoversRef.current.clear();
  }, []);

  // Any pending hand-over that has not landed before unmounting stays false.
  useEffect(() => {
    return () => {
      rejectPendingHandovers();
    };
  }, [rejectPendingHandovers]);

  // Probe local companion status, recent threads, and pinned conversation when a file opens.
  useEffect(() => {
    if (asideSlot !== undefined) return;
    let live = true;
    rejectPendingHandovers();
    setCompanionState({ kind: "checking" });
    setActiveThreadId(null);
    setPickerOpen(false);
    setDraftHandover(null);
    chatChunkFailedRef.current = false;

    void (async () => {
      try {
        const status = (await coreClient().call(
          "companion.status",
          {},
        )) as WithOptionalEnvironmentId<CompanionStatusVm>;
        if (!live) return;
        if (!status.enabled || !status.connected) {
          setCompanionState({
            kind: "unavailable",
            reason: status.reason,
            sentence: status.sentence,
          });
          return;
        }
        const [threadsRes, pinnedRes] = await Promise.allSettled([
          coreClient().call("companion.threads", { shelf: "active", limit: 30 }),
          readPinnedCompanion(),
        ]);
        if (!live) return;
        const threadsPage =
          threadsRes.status === "fulfilled"
            ? (threadsRes.value as WithOptionalEnvironmentId<ThreadsPageVm>)
            : null;
        const threads = threadsPage?.rows ?? [];
        const pinned = pinnedRes.status === "fulfilled" ? pinnedRes.value : null;
        const resolved = resolveInitialConversation({
          lastThreadId: readFileConversation(fileLink),
          pinned,
          threadsPage,
          status,
          localThreads: threads,
        });
        setCompanionState({ kind: "ready", status, threadsPage, threads, pinned });
        setActiveThreadId(resolved.kind === "thread" ? resolved.threadId : null);
      } catch (raw: unknown) {
        if (!live) return;
        if (isCoreError(raw) && raw.code === "NOT_FOUND") {
          setCompanionState({ kind: "unavailable", reason: null, sentence: "" });
          return;
        }
        setCompanionState({
          kind: "unavailable",
          reason: isCoreError(raw) ? (raw.reason as CompanionStatusVm["reason"]) : null,
          sentence: isCoreError(raw) ? raw.message : "",
        });
      }
    })();

    return () => {
      live = false;
    };
  }, [fileLink, asideSlot, readPinnedCompanion, rejectPendingHandovers]);

  const handleSelectThread = useCallback(
    (threadId: string) => {
      rejectPendingHandovers();
      chatChunkFailedRef.current = false;
      writeFileConversation(fileLink, threadId);
      setActiveThreadId(threadId);
      setPickerOpen(false);
    },
    [fileLink, rejectPendingHandovers],
  );

  const handleRefreshThreads = useCallback(() => {
    setRefreshing(true);
    void coreClient()
      .call("companion.threads", { shelf: "active", limit: 30 })
      .then((page) => {
        const typedPage = page as WithOptionalEnvironmentId<ThreadsPageVm>;
        setCompanionState((prev) =>
          prev.kind === "ready"
            ? { ...prev, threadsPage: typedPage, threads: typedPage.rows }
            : prev,
        );
      })
      .catch(logFailure("workspace.companion.threads"))
      .finally(() => setRefreshing(false));
  }, []);

  const handleOpenInCompanion = useCallback(
    (target: { threadId?: string; environmentId?: string; prompt?: string }) => {
      void openCompanion(target).catch(logFailure("workspace.companion.open"));
    },
    [openCompanion],
  );

  const handleDraftHandoverApplied = useCallback((id: string) => {
    chatChunkFailedRef.current = false;
    const resolve = pendingHandoversRef.current.get(id);
    if (resolve) {
      pendingHandoversRef.current.delete(id);
      chatRef.current?.focusComposer();
      resolve(true);
    }
  }, []);

  const handleChatLoadError = useCallback(() => {
    chatChunkFailedRef.current = true;
    rejectPendingHandovers();
  }, [rejectPendingHandovers]);

  // Story 1.4 comments -> docked chat draft hand-over (once, below existing text, never sent).
  // Answers `true` ONLY once the docked chat's draft actually holds the handed-over text.
  const onPutCommentsInChat = useCallback<PutCommentsInChat>(
    async (draftText) => {
      if (companionKindRef.current !== "ready") {
        return await openCompanion({ prompt: draftText });
      }
      const threadId = activeThreadRef.current;
      if (threadId === null) {
        setRevealAsideSeq((n) => n + 1);
        setPickerOpen(true);
        throw new Error(
          "Choose a conversation in the chat panel beside this file first, then put your comments in.",
        );
      }
      handoverSeq += 1;
      const handoverId = `comments-${Date.now()}-${handoverSeq}`;
      writeFileConversation(fileLink, threadId);
      setRevealAsideSeq((n) => n + 1);

      if (chatRef.current !== null && !pickerOpenRef.current) {
        const placed = chatRef.current.handOverDraft(draftText, handoverId);
        if (placed) {
          chatRef.current.focusComposer();
        }
        return placed;
      }

      // Lazy chat chunk is still loading, picker was open, or a previous load failed:
      // wait until CompanionChat confirms the draft holds these comments (or fails to load).
      return await new Promise<boolean>((resolve) => {
        pendingHandoversRef.current.set(handoverId, resolve);
        if (chatChunkFailedRef.current) {
          chatChunkFailedRef.current = false;
          setChatRetryKey((n) => n + 1);
        }
        setPickerOpen(false);
        setDraftHandover({ id: handoverId, text: draftText });
      });
    },
    [fileLink, openCompanion],
  );

  if (asideSlot !== undefined) {
    return (
      <FileWorkspace
        label={label}
        aside={asideSlot}
        asideLabel={asideLabel}
        asideShortLabel={asideShortLabel}
      >
        {children({})}
      </FileWorkspace>
    );
  }

  let asideNode: ReactNode = null;
  let asideHeaderNode: ReactNode = null;
  let asideQuietNode: ReactNode = null;

  if (companionState.kind === "ready") {
    const { status, threadsPage, threads, pinned } = companionState;
    const pinnedLocality =
      pinned !== null
        ? classifyPinnedLocality(pinned, { threadsPage, status, localThreads: threads })
        : null;
    const matchedRow =
      activeThreadId === null ? null : (threads.find((row) => row.id === activeThreadId) ?? null);
    const isActivePinned =
      activeThreadId !== null && pinnedLocality === "local" && pinned?.threadId === activeThreadId;
    const activeTitle =
      activeThreadId === null
        ? "Choose a conversation"
        : matchedRow?.title.trim() ||
          (isActivePinned ? pinned?.label : undefined) ||
          "Conversation";

    asideHeaderNode = (
      <FileConversationHeader
        activeThreadId={activeThreadId}
        activeTitle={activeTitle}
        isActivePinned={isActivePinned}
        pickerOpen={pickerOpen}
        onTogglePicker={() => setPickerOpen((open) => !open)}
        onDetach={() => {
          if (activeThreadId !== null) {
            handleOpenInCompanion({ threadId: activeThreadId });
          }
        }}
      />
    );

    asideNode = (
      <FileConversationAside
        activeThreadId={activeThreadId}
        activeTitle={matchedRow?.title.trim() || (isActivePinned ? pinned?.label : undefined)}
        activeProjectId={matchedRow?.project.id ?? null}
        activeSavedLink={matchedRow?.saved ?? null}
        pinned={pinned}
        pinnedLocality={pinnedLocality}
        recentThreads={threads}
        pickerOpen={pickerOpen}
        onClosePicker={() => setPickerOpen(false)}
        onSelectThread={handleSelectThread}
        onOpenInCompanion={handleOpenInCompanion}
        onRefreshThreads={handleRefreshThreads}
        refreshing={refreshing}
        draftHandover={draftHandover}
        onDraftHandoverApplied={handleDraftHandoverApplied}
        onChatLoadError={handleChatLoadError}
        chatRetryKey={chatRetryKey}
        chatRef={chatRef}
      />
    );
  } else if (companionState.kind === "unavailable") {
    const quiet = quietNoCompanionMessage(companionState.reason, companionState.sentence);
    asideQuietNode = (
      <>
        <span>{quiet.text}</span>
        {quiet.showSettings && (
          <button
            type="button"
            onClick={openCompanionSettings}
            className="shrink-0 font-medium text-foreground underline underline-offset-2 hover:text-primary"
          >
            Settings › Companion
          </button>
        )}
      </>
    );
  }

  return (
    <FileWorkspace
      label={label}
      aside={asideNode}
      asideLabel="Conversation"
      asideShortLabel="Chat"
      asideHeader={asideHeaderNode}
      asideQuiet={asideQuietNode}
      revealAsideSeq={revealAsideSeq}
    >
      {children({
        commentThreadId: activeThreadId ?? undefined,
        onPutCommentsInChat: companionState.kind === "ready" ? onPutCommentsInChat : undefined,
      })}
    </FileWorkspace>
  );
}
export default OpenFileWorkspace;
