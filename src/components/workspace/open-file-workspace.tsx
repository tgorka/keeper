/**
 * Full in-app file workspace host: pairs `FileWorkspace` (slot layout) with the open file's
 * docked local T3 conversation (story 1.5; C1-REQ-16..19, CV/AD-3, CV/AD-5, CV/AD-8, CV/AD-9)
 * and, for files on a domain's drive, the file's shared domain rooms (story 6.7; C6-REQ-16,
 * C6-REQ-17, CV/AD-10).
 *
 * Loaded lazily when a file opens from the river map so none of the workspace controls,
 * conversation chooser, `@ag-ui/core` chat view, or rooms UI enter the river map's initial chunk.
 * Furthermore, `FileRoomsAside` is loaded lazily ONLY when the person opens the "File rooms"
 * side, so nothing of rooms loads before that press.
 */
import { Loader2, Lock, ShieldAlert, Users } from "lucide-react";
import { lazy, type ReactNode, Suspense, useCallback, useEffect, useRef, useState } from "react";
import {
  type CompanionChatHandle,
  type DraftHandover,
  NOT_KEPT_CHAT_AUDIENCE,
  resolveConversationAudience,
  UNKNOWN_CHAT_AUDIENCE,
} from "@/components/companion-chat/lazy";
import { coreClient } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { openCompanion as openInCompanion } from "@/lib/stores/companion-inside";
import { ensurePinnedCompanion } from "@/lib/stores/pinned-companion";
import { cn } from "@/lib/utils";
import type { PutCommentsInChat } from "@/lib/viewers/comment-types";
import {
  type CompanionLoadState,
  loadCompanion,
  openCompanionSettings,
  quietNoCompanionMessage,
} from "./companion-load";
import { FileConversationAside, FileConversationHeader } from "./file-conversation-aside";
import {
  carryFileConversation,
  classifyPinnedLocality,
  findFileConversation,
  type WithOptionalEnvironmentId,
  writeFileConversation,
} from "./file-conversation-storage";
import type {
  ActiveRoomSummaryInfo,
  FileRoomsAsideHandle,
  RoomAskPrivatelyPayload,
  RoomDraftHandover,
} from "./file-rooms-aside";
import { FileWorkspace } from "./file-workspace";

const LazyFileRoomsAside = lazy(() =>
  import("./file-rooms-aside").then((mod) => ({ default: mod.FileRoomsAside })),
);

export type AsideSide = "private" | "rooms";

export interface OpenFileWorkspaceProps {
  /** Accessible name for the workspace region (the open file's title). */
  label: string;
  /** The `keeper://` link of the open file, as a prompt names it. */
  fileLink: string;
  /** What it was opened as, which stays while it is open whatever becomes known of it; its link by default. */
  openAs?: string;
  /**
   * What its conversation is kept by on this device; its link by default. Of a file the map has no node for that link
   * says where it lies, which is kept in no `localStorage`: then an id stands here. Once there is a better one the
   * conversation goes on under that.
   */
  keptAs?: string;
  /** Looks up what else it may have been kept by, for a file that was closed before there was the better one. */
  keptBefore?: () => Promise<readonly string[]>;
  /** Domain of this file when it belongs to a domain's drive (enables file rooms, story 6.7). */
  domain?: DomainVm | null;
  /** File entry ULID when already known; otherwise reported by `LeafViewer` via `onFileResolved`. */
  entryId?: string | null;
  /** Optional explicit file display name (defaults to `label` or `LeafViewer`'s resolved name). */
  fileName?: string;
  /** Optional starting side (`"private"` by default so nothing of rooms loads before opening it). */
  initialSide?: AsideSide;
  /** Optional initial room id when opening straight into a specific room beside a file. */
  initialRoomId?: string | null;
  /**
   * The file stands on the map's stone, whose own conversation is beside it: no second one here, and none
   * is looked for. What was open here stays and stands there again in the full room.
   */
  alone?: boolean;
  /** Optional custom aside slot (replaces both private chat and file rooms). */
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
  /** Optional handler when a file link inside a docked room is clicked. */
  onOpenFile?: (link: string, entryId: string) => void;
  /** Optional handler when the open file closes (e.g. access revoked without an open room). */
  onCloseFile?: () => void;
  /** Render prop receiving comment hand-over and file-resolution hooks to wire into `LeafViewer`. */
  children: (hooks: {
    commentThreadId?: string;
    onPutCommentsInChat?: PutCommentsInChat;
    commentDestinationLabel?: string;
    onFileResolved?: (info: { entryId: string | null; fileName?: string }) => void;
    onFileAccessLost?: (sentence?: string) => void;
  }) => ReactNode;
}

let handoverSeq = 0;

function formatAskPrivatelyDraft(payload: RoomAskPrivatelyPayload): string {
  const parts: string[] = [];
  if (payload.fileLink && payload.fileLink.trim() !== "") {
    parts.push(`File: ${payload.fileLink.trim()}`);
  }
  if (payload.quote && payload.quote.trim() !== "") {
    const quoted = payload.quote
      .trim()
      .split("\n")
      .map((line) => `> ${line}`)
      .join("\n");
    const prefix = payload.authorName ? `Quoted passage (${payload.authorName}):\n` : "";
    parts.push(`${prefix}${quoted}`);
  }
  return parts.join("\n\n");
}

function shortPrivateAudienceForSwitch(
  companionState: CompanionLoadState,
  activeRow: ThreadRowVm | null,
): string {
  if (companionState.kind === "checking") return "Checking your local agent…";
  if (companionState.kind === "unavailable") return "Your local agent · not connected";
  const audience = resolveConversationAudience({
    settings: companionState.settings,
    projectId: activeRow?.project.id ?? null,
    savedLink: activeRow?.saved ?? null,
  });
  if (audience === NOT_KEPT_CHAT_AUDIENCE) {
    return "Only you & your own agent";
  }
  if (audience === UNKNOWN_CHAT_AUDIENCE) {
    return "Your own agent · checking keeping";
  }
  return audience;
}

export function OpenFileWorkspace({
  label,
  fileLink,
  openAs = fileLink,
  keptAs = fileLink,
  keptBefore,
  domain = null,
  entryId: propEntryId = null,
  fileName: propFileName,
  initialSide = "private",
  initialRoomId = null,
  alone = false,
  asideSlot,
  asideLabel,
  asideShortLabel,
  openCompanion = openInCompanion,
  readPinnedCompanion = ensurePinnedCompanion,
  onOpenFile,
  onCloseFile,
  children,
}: OpenFileWorkspaceProps) {
  const [companionState, setCompanionState] = useState<CompanionLoadState>({ kind: "checking" });
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [draftHandover, setDraftHandover] = useState<DraftHandover | null>(null);
  const [roomDraftHandover, setRoomDraftHandover] = useState<RoomDraftHandover | null>(null);
  const [revealAsideSeq, setRevealAsideSeq] = useState(0);
  const [chatRetryKey, setChatRetryKey] = useState(0);

  const [resolvedEntryId, setResolvedEntryId] = useState<string | null>(propEntryId);
  const [resolvedFileName, setResolvedFileName] = useState<string>(propFileName ?? label);
  const [side, setSide] = useState<AsideSide>(initialSide);
  const [roomsOpened, setRoomsOpened] = useState<boolean>(initialSide === "rooms");
  const [roomsUnsupported, setRoomsUnsupported] = useState<boolean>(false);
  const [activeRoomInfo, setActiveRoomInfo] = useState<ActiveRoomSummaryInfo | null>(null);
  const [fileAccessLost, setFileAccessLost] = useState<{ lost: boolean; sentence: string } | null>(
    null,
  );

  const chatRef = useRef<CompanionChatHandle | null>(null);
  const roomAsideRef = useRef<FileRoomsAsideHandle | null>(null);
  const activeThreadRef = useRef<string | null>(null);
  activeThreadRef.current = activeThreadId;
  const pickerOpenRef = useRef(false);
  pickerOpenRef.current = pickerOpen;
  const sideRef = useRef<AsideSide>(side);
  sideRef.current = side;
  const roomsOpenedRef = useRef<boolean>(roomsOpened);
  roomsOpenedRef.current = roomsOpened;
  const companionKindRef = useRef<CompanionLoadState["kind"]>("checking");
  companionKindRef.current = companionState.kind;
  const chatChunkFailedRef = useRef(false);
  const pendingHandoversRef = useRef(new Map<string, (placed: boolean) => void>());
  const pendingRoomHandoversRef = useRef(new Map<string, (placed: boolean) => void>());

  useEffect(() => {
    setResolvedEntryId(propEntryId);
  }, [propEntryId]);

  useEffect(() => {
    setResolvedFileName(propFileName ?? label);
  }, [propFileName, label]);

  const effectiveEntryId = propEntryId ?? resolvedEntryId;
  const hasDomainFile = domain !== null && effectiveEntryId !== null && !roomsUnsupported;

  const rejectPendingHandovers = useCallback(() => {
    for (const resolve of pendingHandoversRef.current.values()) {
      resolve(false);
    }
    pendingHandoversRef.current.clear();
    for (const resolve of pendingRoomHandoversRef.current.values()) {
      resolve(false);
    }
    pendingRoomHandoversRef.current.clear();
  }, []);

  // Any pending hand-over that has not landed before unmounting stays false.
  useEffect(() => {
    return () => {
      rejectPendingHandovers();
    };
  }, [rejectPendingHandovers]);

  const kept = useRef({ openAs, keptAs });
  useEffect(() => {
    if (kept.current.openAs === openAs) carryFileConversation(kept.current.keptAs, keptAs);
    kept.current = { openAs, keptAs };
  }, [openAs, keptAs]);

  // Reset per-file state when switching to a different file.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset per-file state whenever the file changes.
  useEffect(() => {
    setFileAccessLost(null);
    setRoomsUnsupported(false);
    setActiveRoomInfo(null);
    setRoomDraftHandover(null);
    setSide(initialSide);
    setRoomsOpened(initialSide === "rooms");
  }, [openAs, initialSide]);

  // Probe local companion status, settings, recent threads, and pinned conversation when a file opens,
  // on the map's stone only once it is seen in the full room.
  const [seen, setSeen] = useState(!alone);
  if (!alone && !seen) setSeen(true);
  // biome-ignore lint/correctness/useExhaustiveDependencies: read again for another file, not for another name of it.
  useEffect(() => {
    if (asideSlot !== undefined || !seen) return;
    let live = true;
    rejectPendingHandovers();
    setCompanionState({ kind: "checking" });
    setActiveThreadId(null);
    setPickerOpen(false);
    setDraftHandover(null);
    chatChunkFailedRef.current = false;

    const last = () =>
      findFileConversation(() => kept.current.keptAs, keptBefore).catch((raw: unknown) => {
        logFailure("workspace.conversationBefore")(raw);
        return null;
      });
    void loadCompanion(last, readPinnedCompanion).then((read) => {
      if (!live) return;
      setCompanionState(read.state);
      setActiveThreadId(read.threadId);
    });

    return () => {
      live = false;
    };
  }, [openAs, keptBefore, asideSlot, seen, readPinnedCompanion, rejectPendingHandovers]);

  const handleSelectThread = useCallback(
    (threadId: string) => {
      rejectPendingHandovers();
      chatChunkFailedRef.current = false;
      writeFileConversation(kept.current.keptAs, threadId);
      setActiveThreadId(threadId);
      setPickerOpen(false);
    },
    [rejectPendingHandovers],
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

  const handleRoomDraftHandoverApplied = useCallback((id: string) => {
    const resolve = pendingRoomHandoversRef.current.get(id);
    if (resolve) {
      pendingRoomHandoversRef.current.delete(id);
      roomAsideRef.current?.focusComposer();
      resolve(true);
    }
  }, []);

  const handleChatLoadError = useCallback(() => {
    chatChunkFailedRef.current = true;
    rejectPendingHandovers();
  }, [rejectPendingHandovers]);

  const switchSide = useCallback((next: AsideSide) => {
    setSide(next);
    if (next === "rooms") {
      setRoomsOpened(true);
    }
  }, []);

  const handleRoomsUnsupported = useCallback(() => {
    setRoomsUnsupported(true);
    setRoomsOpened(false);
    setActiveRoomInfo(null);
    setSide("private");
  }, []);

  const handleFileResolved = useCallback((info: { entryId: string | null; fileName?: string }) => {
    if (info.entryId) setResolvedEntryId(info.entryId);
    if (info.fileName && info.fileName.trim() !== "") setResolvedFileName(info.fileName);
  }, []);

  const handleFileAccessLost = useCallback(
    (sentence?: string) => {
      setFileAccessLost({
        lost: true,
        sentence: sentence || "Your access to this file ended, so the file was closed.",
      });
      if (!alone && (roomsOpenedRef.current || sideRef.current === "rooms")) {
        setSide("rooms");
      } else {
        onCloseFile?.();
      }
    },
    [onCloseFile, alone],
  );

  // Story 6.7 (C6-REQ-17): "Ask privately" from a room opens the person's own private chat
  // carrying NOTHING from the room unless the person explicitly pressed a passage or file link.
  // Makes ZERO rooms.* calls; the room never learns a private conversation exists.
  const handleAskPrivately = useCallback(
    (payload?: RoomAskPrivatelyPayload) => {
      setSide("private");
      setRevealAsideSeq((n) => n + 1);
      const text = payload ? formatAskPrivatelyDraft(payload) : "";
      if (text === "") {
        chatRef.current?.focusComposer();
        return;
      }
      if (companionKindRef.current !== "ready") {
        void openCompanion({ prompt: text }).catch(logFailure("workspace.askPrivately.open"));
        return;
      }
      handoverSeq += 1;
      const handoverId = `ask-privately-${Date.now()}-${handoverSeq}`;
      if (chatRef.current !== null && activeThreadRef.current !== null && !pickerOpenRef.current) {
        if (chatRef.current.handOverDraft(text, handoverId)) {
          chatRef.current.focusComposer();
        }
        return;
      }
      setPickerOpen(false);
      setDraftHandover({ id: handoverId, text });
    },
    [openCompanion],
  );

  // Story 1.4 / 1.5 / 6.7 comments -> active docked destination (room draft OR private chat draft),
  // once, below existing text, never sent automatically.
  const onPutCommentsInChat = useCallback<PutCommentsInChat>(
    async (draftText) => {
      if (sideRef.current === "rooms" && hasDomainFile) {
        setRevealAsideSeq((n) => n + 1);
        handoverSeq += 1;
        const handoverId = `room-comments-${Date.now()}-${handoverSeq}`;
        if (roomAsideRef.current !== null) {
          if (!roomAsideRef.current.hasActiveRoom()) {
            throw new Error(
              "Choose or create a room beside this file first, then put your comments in.",
            );
          }
          const placed = roomAsideRef.current.handOverDraft(draftText, handoverId);
          if (placed) {
            roomAsideRef.current.focusComposer();
          }
          return placed;
        }
        return await new Promise<boolean>((resolve) => {
          pendingRoomHandoversRef.current.set(handoverId, resolve);
          setRoomDraftHandover({ id: handoverId, text: draftText });
        });
      }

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
      writeFileConversation(kept.current.keptAs, threadId);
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
    [openCompanion, hasDomainFile],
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

  const fileClosedKeepRoom =
    Boolean(fileAccessLost?.lost) && domain !== null && effectiveEntryId !== null && roomsOpened;

  let privateAsideContent: ReactNode = null;
  let privateHeaderNode: ReactNode = null;
  let matchedRow: ThreadRowVm | null = null;

  if (companionState.kind === "ready") {
    const { status, threadsPage, threads, pinned } = companionState;
    const pinnedLocality =
      pinned !== null
        ? classifyPinnedLocality(pinned, { threadsPage, status, localThreads: threads })
        : null;
    matchedRow =
      activeThreadId === null ? null : (threads.find((row) => row.id === activeThreadId) ?? null);
    const isActivePinned =
      activeThreadId !== null && pinnedLocality === "local" && pinned?.threadId === activeThreadId;
    const activeTitle =
      activeThreadId === null
        ? "Choose a conversation"
        : matchedRow?.title.trim() ||
          (isActivePinned ? pinned?.label : undefined) ||
          "Conversation";

    privateHeaderNode = (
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

    privateAsideContent = (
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
    privateAsideContent = (
      <div className="flex h-full flex-col gap-2 p-4 text-muted-foreground text-xs" role="note">
        <p>{quiet.text}</p>
        {quiet.showSettings && (
          <button
            type="button"
            onClick={openCompanionSettings}
            className="self-start font-medium text-foreground underline underline-offset-2 hover:text-primary"
          >
            Settings › Companion
          </button>
        )}
      </div>
    );
  }

  let asideNode: ReactNode = null;
  let asideHeaderNode: ReactNode = null;
  let asideQuietNode: ReactNode = null;

  if (hasDomainFile && domain !== null && effectiveEntryId !== null) {
    const privateSwitchAudience = shortPrivateAudienceForSwitch(companionState, matchedRow);
    const roomsSwitchAudience = activeRoomInfo
      ? `${activeRoomInfo.readersShort} · not E2EE`
      : `Shared in ${domain.domain} · not E2EE`;

    asideHeaderNode = (
      <div className="flex min-w-0 flex-col gap-1">
        <div
          role="tablist"
          aria-label="Choose between private chat and file rooms"
          data-testid="workspace-aside-switch"
          className="grid grid-cols-2 gap-1 rounded-md bg-muted/60 p-0.5"
        >
          <button
            type="button"
            role="tab"
            aria-selected={side === "private"}
            data-testid="aside-tab-private"
            onClick={() => switchSide("private")}
            className={cn(
              "flex min-w-0 flex-col rounded px-2 py-1 text-left transition-colors focus-visible:outline-2 focus-visible:outline-ring",
              side === "private"
                ? "bg-background text-foreground shadow-xs"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            <span className="flex items-center gap-1 font-medium text-xs">
              <Lock className="size-3 shrink-0" aria-hidden />
              <span className="truncate">Private chat</span>
            </span>
            <span className="truncate text-meta text-muted-foreground">
              {privateSwitchAudience}
            </span>
          </button>

          <button
            type="button"
            role="tab"
            aria-selected={side === "rooms"}
            data-testid="aside-tab-rooms"
            onClick={() => switchSide("rooms")}
            className={cn(
              "flex min-w-0 flex-col rounded px-2 py-1 text-left transition-colors focus-visible:outline-2 focus-visible:outline-ring",
              side === "rooms"
                ? "bg-background text-foreground shadow-xs"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            <span className="flex items-center gap-1 font-medium text-xs">
              <Users className="size-3 shrink-0" aria-hidden />
              <span className="truncate">File rooms</span>
            </span>
            <span className="truncate text-meta text-muted-foreground">{roomsSwitchAudience}</span>
          </button>
        </div>

        {side === "private" && privateHeaderNode}
      </div>
    );

    // Keep both sides mounted once opened (with `hidden` on the inactive panel) so
    // switching between Private chat and File rooms never loses drafts or scroll position.
    // `LazyFileRoomsAside` is NOT rendered until `roomsOpened` is true so nothing of rooms
    // loads before the person opens that side.
    asideNode = (
      <div className="flex h-full min-h-0 flex-col">
        <div
          className={cn("min-h-0 flex-1", side !== "private" && "hidden")}
          aria-hidden={side !== "private" || undefined}
        >
          {privateAsideContent}
        </div>
        {roomsOpened && (
          <div
            className={cn("min-h-0 flex-1", side !== "rooms" && "hidden")}
            aria-hidden={side !== "rooms" || undefined}
          >
            <Suspense
              fallback={
                <div
                  className="flex h-full items-center justify-center gap-2 text-muted-foreground text-xs"
                  role="status"
                  aria-busy="true"
                >
                  <Loader2 className="size-4 animate-spin" aria-hidden />
                  <span>Loading file rooms…</span>
                </div>
              }
            >
              <LazyFileRoomsAside
                ref={roomAsideRef}
                target={domain}
                entryId={effectiveEntryId}
                fileName={fileClosedKeepRoom ? null : resolvedFileName}
                fileLink={fileClosedKeepRoom ? null : fileLink}
                initialRoomId={initialRoomId}
                onUnsupported={handleRoomsUnsupported}
                onActiveRoomInfo={setActiveRoomInfo}
                onAskPrivately={handleAskPrivately}
                onOpenFile={onOpenFile}
                draftHandover={roomDraftHandover}
                onDraftHandoverApplied={handleRoomDraftHandoverApplied}
              />
            </Suspense>
          </div>
        )}
      </div>
    );
  } else if (companionState.kind === "ready") {
    asideHeaderNode = privateHeaderNode;
    asideNode = privateAsideContent;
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

  const canHandOverComments =
    (side === "rooms" && hasDomainFile) || companionState.kind === "ready";

  const mainClosedNotice = fileClosedKeepRoom ? (
    <div
      role="status"
      data-testid="workspace-file-closed-notice"
      className="flex shrink-0 items-center justify-between gap-2 border-border border-b bg-muted/50 px-3 py-2 text-xs"
    >
      <span className="flex items-center gap-1.5 text-foreground">
        <ShieldAlert className="size-3.5 shrink-0 text-bridge-degraded" aria-hidden />
        <span>
          Your access to the file ended, so the file was closed. You are still in this room.
        </span>
      </span>
      {onCloseFile && (
        <button
          type="button"
          onClick={onCloseFile}
          className="shrink-0 rounded px-2 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          Close
        </button>
      )}
    </div>
  ) : undefined;

  return (
    <FileWorkspace
      label={fileClosedKeepRoom ? "Room" : label}
      aside={asideNode}
      asideLabel={side === "rooms" && hasDomainFile ? "File rooms" : "Conversation"}
      asideShortLabel={side === "rooms" && hasDomainFile ? "Rooms" : "Chat"}
      asideHeader={asideHeaderNode}
      asideQuiet={asideQuietNode}
      revealAsideSeq={revealAsideSeq}
      mainClosed={fileClosedKeepRoom}
      mainClosedNotice={mainClosedNotice}
      asideAway={alone}
    >
      {children({
        commentThreadId: activeThreadId ?? undefined,
        onPutCommentsInChat: canHandOverComments && !alone ? onPutCommentsInChat : undefined,
        commentDestinationLabel:
          side === "rooms" && hasDomainFile ? "Put in the room" : "Put in the chat",
        onFileResolved: handleFileResolved,
        onFileAccessLost: handleFileAccessLost,
      })}
    </FileWorkspace>
  );
}
export default OpenFileWorkspace;
