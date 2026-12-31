/**
 * Dockable room conversation component (CV/AD-10, CV/AD-8, epic-rooms story 6.3).
 *
 * Designed with zero knowledge of its surroundings so story 6.7 can dock it
 * directly beside a file (`FileWorkspace.aside`) as well as open it inside the
 * map's viewer frame (`rooms-open.tsx`).
 *
 * Key invariants held here:
 * - Non-E2EE disclosure and current readers are shown prominently before the
 *   composer (C6-REQ-09).
 * - Addressees are resolved in Rust (`rooms.preview_addressees`, CV/AD-10) and
 *   shown before sending (C6-REQ-08).
 * - Every author and member name comes from the domain's directory, never from
 *   message content.
 * - Text of others is rendered as data via `RoomMessageBody` (no HTML, links as
 *   plain text matching agent views).
 * - Until story 6.4's bridge runs, rooms with agents show an explicit notice
 *   that agents do not reply automatically yet.
 * - Waiting writes show as waiting; server refusals appear in plain English
 *   with the person's text kept for editing and retry.
 */
import {
  Archive,
  ArchiveRestore,
  ArrowDown,
  Bot,
  Check,
  Copy,
  FileText,
  Lock,
  LogOut,
  Pencil,
  Reply,
  Send,
  ShieldAlert,
  UserMinus,
  UserPlus,
  Users,
  X,
} from "lucide-react";
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { type CoreInput, type CoreOutput, coreClient, isCoreError } from "@/lib/core";
import { writesWhenAsked } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { KEPT } from "@/lib/field-marks";
import { formatRoomTimestamp } from "@/lib/format-time";
import { openKeeperLink } from "@/lib/links/open-link";
import { cn } from "@/lib/utils";
import {
  clearSentFromDraft,
  isRoomDraftKept,
  placeHandoverInRoomDraft,
  readRoomDraft,
  roomDraftHere,
  roomDraftKey,
  unkeptRoomDrafts,
  writeRoomDraft,
} from "./room-draft-storage";
import { ambiguousDisplayNames, extractMentionIds } from "./room-mentions";
import { RoomMessageBody } from "./room-message-body";

export { extractMentionIds };

const BOTTOM_THRESHOLD_PX = 48;

export type RoomTarget = CoreInput<"rooms.read">["target"];
export type RoomViewModel = CoreOutput<"rooms.read">;
export type RoomMemberModel = RoomViewModel["members"][number];
export type RoomMessageModel = RoomViewModel["messages"][number];
export type RoomPreviewModel = CoreOutput<"rooms.preview_addressees">;

export interface RoomAskPrivatelyPayload {
  /** Optional quoted passage the person chose by a press (never carried automatically). */
  quote?: string;
  /** Optional author of the quoted message. */
  authorName?: string;
  /** Optional file link the person may read and chose to carry along. */
  fileLink?: string | null;
}

export interface RoomDraftHandover {
  id: string;
  text: string;
}

export interface RoomViewHandle {
  /** Place handed-over text (e.g. passage comments) below the room's unsent draft once; never auto-sends. */
  handOverDraft: (text: string, handoverId?: string) => boolean;
  /** Move keyboard focus to the room message composer. */
  focusComposer: () => void;
}

export interface RoomViewProps {
  target: RoomTarget;
  roomId: string;
  /** Optional handler when clicking the room's attached file link. */
  onOpenFile?: (link: string, entryId: string) => void;
  /** Optional callback when the person leaves or is removed while connected. */
  onGone?: (reason: "left" | "removed") => void;
  /** Optional handler for "Ask privately" (C6-REQ-17): starts/opens the person's own private chat. */
  onAskPrivately?: (payload?: RoomAskPrivatelyPayload) => void;
  /** Optional callback reporting the currently loaded room view (e.g. to show live readers in a switcher). */
  onRoomLoaded?: (view: RoomViewModel | null) => void;
  /** Prop-based draft hand-over (e.g. passage comments when room loads asynchronously). */
  draftHandover?: RoomDraftHandover | null;
  /** Called once `draftHandover` is held by this room's composer draft. */
  onDraftHandoverApplied?: (id: string, roomId: string) => void;
  /** Optional layout classes when docked beside a file or inside a frame. */
  className?: string;
}

function errorSentence(raw: unknown, fallback: string): string {
  if (isCoreError(raw) && raw.message.trim() !== "") return raw.message;
  if (raw instanceof Error && raw.message.trim() !== "") return raw.message;
  return fallback;
}

function isWindowActiveForRead(): boolean {
  if (typeof document === "undefined") return false;
  if (document.visibilityState !== "visible") return false;
  if (typeof document.hasFocus === "function" && !document.hasFocus()) return false;
  return true;
}

export const RoomView = forwardRef<RoomViewHandle, RoomViewProps>(function RoomView(
  {
    target,
    roomId,
    onOpenFile,
    onGone,
    onAskPrivately,
    onRoomLoaded,
    draftHandover,
    onDraftHandoverApplied,
    className,
  },
  ref,
) {
  const targetKey = roomDraftKey(target, roomId);

  const [view, setView] = useState<RoomViewModel | null>(null);
  const [olderMessages, setOlderMessages] = useState<RoomMessageModel[]>([]);
  const [olderCursor, setOlderCursor] = useState<{
    beforeMs: number | null;
    beforeId: string | null;
    pageKey: string | null;
    hasMore: boolean;
  } | null>(null);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [removedNotice, setRemovedNotice] = useState<string | null>(null);

  const [draft, setDraft] = useState<string>(() => readRoomDraft(targetKey));
  const [copiedDraft, setCopiedDraft] = useState(false);
  const [pinnedMentions, setPinnedMentions] = useState<string[]>([]);
  const [replyToId, setReplyToId] = useState<string | null>(null);
  const [supersedeCommitId, setSupersedeCommitId] = useState<string | null>(null);
  const [sendError, setSendError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);

  const [previewState, setPreviewState] = useState<{
    key: string;
    preview: RoomPreviewModel;
  } | null>(null);
  const [previewNonce, setPreviewNonce] = useState(0);

  const [atBottom, setAtBottom] = useState(true);
  const [showMembers, setShowMembers] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState("");
  const [actionError, setActionError] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState(false);

  const draftRef = useRef<string>(draft);
  const targetKeyRef = useRef<string>(targetKey);
  const viewRef = useRef<RoomViewModel | null>(view);
  const timelineRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const atBottomRef = useRef<boolean>(true);
  const prependAnchorRef = useRef<{ prevScrollHeight: number; prevScrollTop: number } | null>(null);
  const lastReadSentRef = useRef<number>(0);
  const onGoneRef = useRef(onGone);
  onGoneRef.current = onGone;
  const onRoomLoadedRef = useRef(onRoomLoaded);
  onRoomLoadedRef.current = onRoomLoaded;
  const onDraftHandoverAppliedRef = useRef(onDraftHandoverApplied);
  onDraftHandoverAppliedRef.current = onDraftHandoverApplied;
  viewRef.current = view;

  useEffect(() => {
    onRoomLoadedRef.current?.(view);
  }, [view]);

  const handOverDraft = useCallback((text: string, handoverId?: string): boolean => {
    const currentView = viewRef.current;
    if (currentView === null || currentView.archived) return false;
    const { nextDraft, placed } = placeHandoverInRoomDraft(
      targetKeyRef.current,
      draftRef.current,
      text,
      handoverId,
    );
    if (!placed) return false;
    draftRef.current = nextDraft;
    setDraft(nextDraft);
    setCopiedDraft(false);
    return true;
  }, []);

  useImperativeHandle(
    ref,
    () => ({
      handOverDraft,
      focusComposer: () => {
        composerRef.current?.focus();
      },
    }),
    [handOverDraft],
  );

  useEffect(() => {
    if (!draftHandover || view === null || view.archived) return;
    if (handOverDraft(draftHandover.text, draftHandover.id)) {
      onDraftHandoverAppliedRef.current?.(draftHandover.id, roomId);
    }
  }, [draftHandover, view, handOverDraft, roomId]);

  useEffect(
    () =>
      writesWhenAsked(
        () =>
          isRoomDraftKept(targetKeyRef.current, draftRef.current) &&
          unkeptRoomDrafts().length === 0,
        () => roomDraftHere(targetKeyRef.current, draftRef.current),
      ),
    [],
  );
  const updateDraft = useCallback(
    (next: string) => {
      draftRef.current = next;
      setDraft(next);
      writeRoomDraft(targetKey, next);
      setCopiedDraft(false);
    },
    [targetKey],
  );

  const maybeMarkRead = useCallback(
    (roomView: RoomViewModel | null) => {
      if (!roomView || !atBottomRef.current || !isWindowActiveForRead()) return;
      const newestConfirmed = [...roomView.messages]
        .reverse()
        .find((m) => m.delivery === "confirmed");
      if (newestConfirmed && newestConfirmed.createdAtMs > lastReadSentRef.current) {
        lastReadSentRef.current = newestConfirmed.createdAtMs;
        void coreClient()
          .call("rooms.mark_read", {
            target,
            room_id: roomId,
            read_until_ms: newestConfirmed.createdAtMs,
          })
          .catch(logFailure("rooms.markRead"));
      }
    },
    [target, roomId],
  );

  const loadRoom = useCallback(async () => {
    try {
      const next = await coreClient().call("rooms.read", {
        target,
        room_id: roomId,
      });
      setView(next);
      setLoadError(null);
      setRemovedNotice(null);
    } catch (raw: unknown) {
      if (isCoreError(raw) && raw.code === "NOT_FOUND") {
        setView(null);
        setRemovedNotice("This room is no longer available to you.");
        return;
      }
      setLoadError(errorSentence(raw, "keeper could not load this room."));
    }
  }, [target, roomId]);

  // Initial load, per-room draft restoration (never auto-sent), presence lifecycle, and live `rooms.follow` stream.
  // biome-ignore lint/correctness/useExhaustiveDependencies: targetKey captures target+roomId identity.
  useEffect(() => {
    let active = true;
    targetKeyRef.current = targetKey;
    const savedDraft = readRoomDraft(targetKey);
    draftRef.current = savedDraft;
    setDraft(savedDraft);
    setCopiedDraft(false);
    setPinnedMentions([]);
    setReplyToId(null);
    setSupersedeCommitId(null);
    setSendError(null);
    setPreviewState(null);
    setPreviewNonce(0);
    setOlderMessages([]);
    setOlderCursor(null);
    setRemovedNotice(null);
    setLoadError(null);
    atBottomRef.current = true;
    setAtBottom(true);
    prependAnchorRef.current = null;
    lastReadSentRef.current = 0;

    void loadRoom();
    void coreClient()
      .call("rooms.set_presence", { target, room_id: roomId, present: true })
      .catch(logFailure("rooms.presence.enter"));

    const watch = coreClient().watch(
      "rooms.follow",
      { target, room_id: roomId },
      {
        onEvent(event) {
          if (!active) return;
          if (event.removed) {
            setView(null);
            setOlderMessages([]);
            setRemovedNotice("You were removed from this room. No new messages will arrive.");
            onGoneRef.current?.("removed");
            return;
          }
          void loadRoom();
        },
        onEnd(error) {
          if (error) logFailure("rooms.follow")(error);
        },
      },
    );

    return () => {
      active = false;
      watch.stop();
      void coreClient()
        .call("rooms.set_presence", { target, room_id: roomId, present: false })
        .catch(logFailure("rooms.presence.leave"));
    };
  }, [targetKey, loadRoom]);

  // Mark messages read only when the window is visible, focused, and at the bottom.
  useEffect(() => {
    maybeMarkRead(view);
  }, [view, maybeMarkRead]);

  useEffect(() => {
    const onActive = () => {
      maybeMarkRead(viewRef.current);
    };
    window.addEventListener("focus", onActive);
    document.addEventListener("visibilitychange", onActive);
    return () => {
      window.removeEventListener("focus", onActive);
      document.removeEventListener("visibilitychange", onActive);
    };
  }, [maybeMarkRead]);

  // Merge older paginated messages with live messages, deduplicated by id.
  const allMessages = useMemo(() => {
    const live = view?.messages ?? [];
    if (olderMessages.length === 0) return live;
    const liveIds = new Set(live.map((m) => m.id));
    const uniqueOlder = olderMessages.filter((m) => !liveIds.has(m.id));
    return [...uniqueOlder, ...live];
  }, [olderMessages, view?.messages]);

  // Preserve viewport position when older messages are prepended above.
  const olderCount = olderMessages.length;
  // biome-ignore lint/correctness/useExhaustiveDependencies: olderCount triggers scroll restoration after prepended messages commit.
  useLayoutEffect(() => {
    const anchor = prependAnchorRef.current;
    const el = timelineRef.current;
    if (!anchor || !el) return;
    prependAnchorRef.current = null;
    const delta = el.scrollHeight - anchor.prevScrollHeight;
    if (delta > 0) {
      el.scrollTop = anchor.prevScrollTop + delta;
    }
  }, [olderCount]);

  // Follow newest message while at the bottom of the timeline; stay put when scrolled up.
  const liveMessages = view?.messages ?? [];
  const lastLiveMsg = liveMessages[liveMessages.length - 1];
  const tailKey = `${liveMessages.length}:${lastLiveMsg?.id ?? ""}:${lastLiveMsg?.delivery ?? ""}`;
  // biome-ignore lint/correctness/useExhaustiveDependencies: tailKey captures newest live message arrival.
  useLayoutEffect(() => {
    const el = timelineRef.current;
    if (!el || !atBottomRef.current || prependAnchorRef.current !== null) return;
    el.scrollTop = el.scrollHeight;
  }, [tailKey]);

  const handleTimelineScroll = useCallback(() => {
    const el = timelineRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const nearBottom = distanceFromBottom <= BOTTOM_THRESHOLD_PX;
    atBottomRef.current = nearBottom;
    setAtBottom(nearBottom);
    if (nearBottom) {
      maybeMarkRead(viewRef.current);
    }
  }, [maybeMarkRead]);

  const scrollToBottom = useCallback(() => {
    const el = timelineRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    atBottomRef.current = true;
    setAtBottom(true);
    maybeMarkRead(viewRef.current);
  }, [maybeMarkRead]);

  const mentionIds = useMemo(
    () => (view ? extractMentionIds(draft, pinnedMentions, view.members) : []),
    [draft, pinnedMentions, view],
  );

  const duplicateNames = useMemo(
    () => (view ? ambiguousDisplayNames(view.members) : new Set<string>()),
    [view],
  );

  const membersSignature = useMemo(
    () => (view ? view.members.map((m) => `${m.actorId}:${m.role}`).join(",") : ""),
    [view],
  );

  const needsRemotePreview = mentionIds.length > 0 || replyToId !== null || previewNonce > 0;
  const previewKey = `${targetKey}|${membersSignature}|${mentionIds.join(",")}|${replyToId ?? ""}|${previewNonce}`;

  // Ask Rust for CV/AD-10 addressee preview whenever mentions, reply target, or membership changes.
  // biome-ignore lint/correctness/useExhaustiveDependencies: previewKey encodes all preview inputs.
  useEffect(() => {
    if (!view || !needsRemotePreview) {
      return;
    }
    let current = true;
    void coreClient()
      .call("rooms.preview_addressees", {
        target,
        room_id: roomId,
        mentions: mentionIds,
        reply_to_id: replyToId,
        speech_to_agent: false,
      })
      .then((res) => {
        if (current) {
          setPreviewState({ key: previewKey, preview: res });
        }
      })
      .catch(logFailure("rooms.previewAddressees"));
    return () => {
      current = false;
    };
  }, [previewKey, needsRemotePreview, view !== null]);

  const effectivePreview: RoomPreviewModel | null = useMemo(() => {
    if (!view) return null;
    if (!needsRemotePreview) {
      return {
        toActors: view.defaultToActors,
        recipients: view.defaultRecipients,
        summary: view.defaultAddressingSummary,
      };
    }
    return previewState?.key === previewKey ? previewState.preview : null;
  }, [view, needsRemotePreview, previewState, previewKey]);

  const handleLoadOlder = async () => {
    if (!view || loadingOlder) return;
    setLoadingOlder(true);
    setActionError(null);
    const el = timelineRef.current;
    if (el) {
      prependAnchorRef.current = {
        prevScrollHeight: el.scrollHeight,
        prevScrollTop: el.scrollTop,
      };
    }
    const beforeMs = olderCursor ? olderCursor.beforeMs : view.oldestMs;
    const beforeId = olderCursor ? olderCursor.beforeId : view.oldestId;
    const pageKey = olderCursor ? olderCursor.pageKey : view.oldestPageKey;
    try {
      const page = await coreClient().call("rooms.page", {
        target,
        room_id: roomId,
        before_ms: beforeMs,
        before_id: beforeId,
        page_key: pageKey,
      });
      if (page.messages.length === 0) {
        prependAnchorRef.current = null;
      }
      setOlderMessages((prev) => {
        const seen = new Set(prev.map((m) => m.id));
        const fresh = page.messages.filter((m) => !seen.has(m.id));
        return [...fresh, ...prev];
      });
      setOlderCursor({
        beforeMs: page.nextBeforeMs ?? null,
        beforeId: page.nextBeforeId ?? null,
        pageKey: page.nextPageKey ?? null,
        hasMore: page.hasMore,
      });
    } catch (raw: unknown) {
      prependAnchorRef.current = null;
      setActionError(errorSentence(raw, "keeper could not load older messages."));
    } finally {
      setLoadingOlder(false);
    }
  };

  const handleSend = async () => {
    const sentRaw = draftRef.current;
    const sentTrimmed = sentRaw.trim();
    if (!view || sending || sentTrimmed === "" || effectivePreview === null) return;
    const sendRoomKey = targetKey;
    const expectedToActors = effectivePreview.toActors;
    setSending(true);
    setSendError(null);
    try {
      await coreClient().call("rooms.send", {
        target,
        room_id: roomId,
        body: sentRaw,
        mentions: mentionIds,
        reply_to_id: replyToId,
        speech_to_agent: false,
        supersede_commit_id: supersedeCommitId,
        expected_to_actors: expectedToActors,
      });
      const remaining = clearSentFromDraft(
        targetKeyRef.current === sendRoomKey ? draftRef.current : readRoomDraft(sendRoomKey),
        sentRaw,
        sentTrimmed,
      );
      writeRoomDraft(sendRoomKey, remaining);
      if (targetKeyRef.current === sendRoomKey) {
        draftRef.current = remaining;
        setDraft(remaining);
        setPinnedMentions([]);
        setReplyToId(null);
        setSupersedeCommitId(null);
        setPreviewNonce(0);
      }
      await loadRoom();
    } catch (raw: unknown) {
      // Keep the person's draft text intact on any refusal.
      setSendError(errorSentence(raw, "keeper could not send this message."));
      if (isCoreError(raw) && raw.reason === "rooms.addressees_changed") {
        setPreviewState(null);
        setPreviewNonce((n) => n + 1);
        await loadRoom();
      }
    } finally {
      setSending(false);
    }
  };

  const handleRename = async () => {
    if (!view || busyAction || renameDraft.trim() === "") return;
    setBusyAction(true);
    setActionError(null);
    try {
      await coreClient().call("rooms.rename", {
        target,
        room_id: roomId,
        title: renameDraft.trim(),
      });
      setRenaming(false);
      await loadRoom();
    } catch (raw: unknown) {
      setActionError(errorSentence(raw, "keeper could not rename this room."));
    } finally {
      setBusyAction(false);
    }
  };

  const handleArchive = async (archived: boolean) => {
    if (!view || busyAction) return;
    setBusyAction(true);
    setActionError(null);
    try {
      await coreClient().call("rooms.archive", {
        target,
        room_id: roomId,
        archived,
      });
      await loadRoom();
    } catch (raw: unknown) {
      setActionError(errorSentence(raw, "keeper could not update this room."));
    } finally {
      setBusyAction(false);
    }
  };

  const handleInvite = async (actorId: string) => {
    if (!view || busyAction) return;
    setBusyAction(true);
    setActionError(null);
    try {
      await coreClient().call("rooms.invite", {
        target,
        room_id: roomId,
        actors: [actorId],
      });
      await loadRoom();
    } catch (raw: unknown) {
      setActionError(errorSentence(raw, "keeper could not invite that member."));
    } finally {
      setBusyAction(false);
    }
  };

  const handleRemoveMember = async (actorId: string) => {
    if (!view || busyAction) return;
    setBusyAction(true);
    setActionError(null);
    try {
      await coreClient().call("rooms.remove_member", {
        target,
        room_id: roomId,
        actor_id: actorId,
      });
      await loadRoom();
    } catch (raw: unknown) {
      setActionError(errorSentence(raw, "keeper could not remove that member."));
    } finally {
      setBusyAction(false);
    }
  };

  const handleLeave = async () => {
    if (!view || busyAction) return;
    setBusyAction(true);
    setActionError(null);
    try {
      await coreClient().call("rooms.leave", {
        target,
        room_id: roomId,
      });
      setView(null);
      setRemovedNotice("You left this room.");
      onGoneRef.current?.("left");
    } catch (raw: unknown) {
      setActionError(errorSentence(raw, "keeper could not leave this room."));
    } finally {
      setBusyAction(false);
    }
  };

  const toggleMention = (actorId: string) => {
    setPinnedMentions((prev) =>
      prev.includes(actorId) ? prev.filter((id) => id !== actorId) : [...prev, actorId],
    );
  };

  const handleCopySavedDraft = async () => {
    if (draft.length === 0) return;
    try {
      await navigator.clipboard?.writeText(draft);
      setCopiedDraft(true);
    } catch (error) {
      logFailure("rooms.copyDraft")(error);
    }
  };

  if (removedNotice !== null) {
    return (
      <section
        aria-label="Room unavailable"
        className={cn(
          "flex h-full min-h-0 flex-col items-start justify-center gap-3 p-4 text-sm",
          className,
        )}
        data-testid="room-removed-state"
      >
        <p role="status" className="font-medium">
          {removedNotice}
        </p>
        {draft.trim().length > 0 && (
          <div className="w-full max-w-lg space-y-2 rounded-md border border-border bg-muted/40 p-3 text-xs">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium text-foreground">Your unsent draft was kept</span>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="h-6 px-2 text-xs"
                onClick={() => void handleCopySavedDraft()}
              >
                {copiedDraft ? (
                  <>
                    <Check className="size-3" aria-hidden />
                    <span>Copied</span>
                  </>
                ) : (
                  <>
                    <Copy className="size-3" aria-hidden />
                    <span>Copy draft</span>
                  </>
                )}
              </Button>
            </div>
            <textarea
              readOnly
              aria-label="Kept unsent draft"
              rows={3}
              value={draft}
              className="w-full resize-none rounded border border-input bg-background px-2 py-1.5 text-sm text-foreground"
            />
          </div>
        )}
      </section>
    );
  }

  if (loadError !== null && view === null) {
    return (
      <section
        aria-label="Room error"
        className={cn("flex h-full min-h-0 flex-col gap-2 p-4 text-sm", className)}
      >
        <p role="alert" className="text-destructive">
          {loadError}
        </p>
        <Button size="sm" variant="outline" className="self-start" onClick={() => void loadRoom()}>
          Try again
        </Button>
      </section>
    );
  }

  if (view === null) {
    return (
      <section
        aria-label="Loading room"
        className={cn(
          "flex h-full min-h-0 items-center p-4 text-muted-foreground text-sm",
          className,
        )}
      >
        <p role="status">Opening room…</p>
      </section>
    );
  }

  const presentCount = view.members.filter((m) => m.present).length;
  const hasMore = olderCursor ? olderCursor.hasMore : view.hasMore;
  const replyMessage =
    replyToId === null ? null : (allMessages.find((m) => m.id === replyToId) ?? null);
  const nowMs = Date.now();

  return (
    <section
      aria-label={view.title}
      className={cn("flex h-full min-h-0 min-w-0 flex-col bg-background text-sm", className)}
      data-testid="room-view"
      data-domain={view.domain}
      data-room-id={view.id}
    >
      {/* Header: title, domain badge, file link, presence count, management controls */}
      <header className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-border border-b px-3 py-2">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          {renaming ? (
            <div className="flex items-center gap-1.5">
              <input
                type="text"
                aria-label="Room title"
                value={renameDraft}
                onChange={(e) => setRenameDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") void handleRename();
                  if (e.key === "Escape") setRenaming(false);
                }}
                className="min-w-0 flex-1 rounded border border-input bg-background px-2 py-0.5 text-sm"
              />
              <Button size="sm" onClick={() => void handleRename()} disabled={busyAction}>
                Save
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setRenaming(false)}>
                Cancel
              </Button>
            </div>
          ) : (
            <div className="flex min-w-0 items-center gap-2">
              <h2 className="truncate font-semibold text-sm">{view.title}</h2>
              <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-meta text-muted-foreground">
                {view.domain}
              </span>
              {view.archived && (
                <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-meta text-muted-foreground">
                  Archived
                </span>
              )}
              {view.pendingRoomWrite && (
                <span className="shrink-0 rounded bg-held px-1.5 py-0.5 text-meta text-held-foreground">
                  Waiting to sync…
                </span>
              )}
            </div>
          )}

          {view.fileLink != null && (
            <div className="flex items-center gap-1.5 text-xs">
              <FileText className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
              {view.fileLink.link != null ? (
                <button
                  type="button"
                  className="truncate text-primary underline-offset-2 hover:underline"
                  onClick={() => {
                    const link = view.fileLink?.link;
                    if (!link) return;
                    if (onOpenFile) onOpenFile(link, view.fileLink?.entryId ?? "");
                    else void openKeeperLink(link);
                  }}
                >
                  {view.fileLink.path ?? view.fileLink.name ?? view.fileLink.entryId}
                </button>
              ) : view.fileLink.name != null || view.fileLink.path != null ? (
                <span className="truncate text-muted-foreground" data-testid="room-file-unreadable">
                  {view.fileLink.path ?? view.fileLink.name} — you do not have access to open this
                  file.
                </span>
              ) : (
                <span className="text-muted-foreground" data-testid="room-file-unreadable">
                  Linked to a file you do not have access to — its name and content are not shown.
                </span>
              )}
            </div>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {onAskPrivately && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              className="h-7 gap-1 px-2 text-xs"
              data-testid="room-ask-privately"
              onClick={() => onAskPrivately()}
              title="Open your own private chat — nothing from this room is carried over"
            >
              <Lock className="size-3" aria-hidden />
              <span>Ask privately</span>
            </Button>
          )}
          <Button
            type="button"
            size="sm"
            variant={showMembers ? "secondary" : "ghost"}
            aria-expanded={showMembers}
            onClick={() => setShowMembers((v) => !v)}
          >
            <Users className="size-3.5" aria-hidden />
            <span>
              {view.members.length}
              {view.presenceLive && presentCount > 0 ? ` (${presentCount} here)` : ""}
            </span>
          </Button>
          {view.canManage && !renaming && (
            <>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                aria-label="Rename room"
                onClick={() => {
                  setRenameDraft(view.title);
                  setRenaming(true);
                }}
              >
                <Pencil className="size-3.5" aria-hidden />
              </Button>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                aria-label={view.archived ? "Restore room" : "Archive room"}
                onClick={() => void handleArchive(!view.archived)}
                disabled={busyAction}
              >
                {view.archived ? (
                  <ArchiveRestore className="size-3.5" aria-hidden />
                ) : (
                  <Archive className="size-3.5" aria-hidden />
                )}
              </Button>
            </>
          )}
          {view.canLeave && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              aria-label="Leave room"
              onClick={() => void handleLeave()}
              disabled={busyAction}
            >
              <LogOut className="size-3.5" aria-hidden />
              <span>Leave</span>
            </Button>
          )}
        </div>
      </header>

      {/* Non-E2EE & readers banner (C6-REQ-09, CV/AD-8): always visible before writing */}
      <div
        className="shrink-0 space-y-1 border-border border-b bg-muted/40 px-3 py-2 text-xs"
        data-testid="room-privacy-banner"
      >
        <div className="flex items-start gap-1.5">
          <ShieldAlert className="mt-0.5 size-3.5 shrink-0 text-bridge-degraded" aria-hidden />
          <div className="min-w-0 space-y-0.5">
            <p className="font-medium text-foreground">{view.encryptionNotice}</p>
            <p className="text-muted-foreground">{view.readersSummary}</p>
          </div>
        </div>
        {view.agentSilenceNotice !== null && (
          <div className="space-y-0.5 text-muted-foreground">
            <p className="flex items-center gap-1.5" data-testid="room-agent-silence">
              <Bot className="size-3.5 shrink-0" aria-hidden />
              <span>{view.agentSilenceNotice}</span>
            </p>
            <p className="pl-5 text-meta" data-testid="room-agent-not-private">
              A room’s agent is shared with this room and is not your private chat agent.
            </p>
          </div>
        )}
      </div>

      {/* Action errors or room-level server refusals */}
      {actionError !== null && (
        <div
          role="alert"
          className="shrink-0 border-border border-b bg-destructive/10 px-3 py-1.5 text-destructive text-xs"
        >
          {actionError}
        </div>
      )}
      {view.refusals
        .filter((r) => r.table !== "room_messages")
        .map((r) => (
          <div
            key={r.commitId}
            role="alert"
            className="shrink-0 border-border border-b bg-destructive/10 px-3 py-1.5 text-destructive text-xs"
          >
            {r.sentence}
            {r.draftText ? ` (kept: “${r.draftText}”)` : ""}
          </div>
        ))}

      {/* Expandable Members & Invite Panel */}
      {showMembers && (
        <section
          aria-label="Room members"
          className="shrink-0 space-y-2 border-border border-b bg-muted/20 px-3 py-2 text-xs"
          data-testid="room-members-panel"
        >
          <div className="flex items-center justify-between">
            <h3 className="font-medium">Members</h3>
            <span className="text-muted-foreground">
              {view.presenceLive ? "Live presence" : "Offline"}
            </span>
          </div>
          <ul className="space-y-1">
            {view.members.map((member) => (
              <li
                key={member.actorId}
                className="flex items-center justify-between gap-2 rounded px-1.5 py-1 hover:bg-muted/50"
              >
                <div className="flex min-w-0 items-center gap-1.5">
                  <span
                    className={cn(
                      "inline-block size-2 shrink-0 rounded-full",
                      member.present ? "bg-bridge-healthy" : "bg-muted-foreground/30",
                    )}
                    title={member.present ? "Here now" : "Away"}
                    aria-hidden
                  />
                  <span className="truncate font-medium">{member.displayName}</span>
                  <span className="text-muted-foreground">
                    {member.role === "owner"
                      ? "Owner"
                      : member.role === "agent"
                        ? "Agent"
                        : "Person"}
                  </span>
                  {member.me && <span className="text-muted-foreground">(you)</span>}
                  {member.joining && <span className="text-bridge-degraded">Joining…</span>}
                  {member.present && <span className="text-bridge-healthy">Here now</span>}
                </div>
                {member.canRemove && (
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    className="h-6 px-1.5 text-xs text-destructive"
                    aria-label={`Remove ${member.displayName}`}
                    onClick={() => void handleRemoveMember(member.actorId)}
                    disabled={busyAction}
                  >
                    <UserMinus className="size-3" aria-hidden />
                    <span>Remove</span>
                  </Button>
                )}
              </li>
            ))}
          </ul>

          {view.canManage && !view.archived && view.inviteable.length > 0 && (
            <div className="space-y-1 border-border border-t pt-2">
              <p className="font-medium text-muted-foreground">Invite from {view.domain}</p>
              <div className="flex flex-wrap gap-1.5">
                {view.inviteable.map((actor) => (
                  <Button
                    key={actor.actorId}
                    type="button"
                    size="sm"
                    variant="outline"
                    className="h-6 px-2 text-xs"
                    onClick={() => void handleInvite(actor.actorId)}
                    disabled={busyAction}
                  >
                    <UserPlus className="size-3" aria-hidden />
                    <span>
                      {actor.displayName}
                      {actor.kind === "agent" ? " (agent)" : ""}
                    </span>
                  </Button>
                ))}
              </div>
            </div>
          )}
        </section>
      )}

      {/* Timeline */}
      <div className="relative flex min-h-0 flex-1 flex-col">
        <div
          ref={timelineRef}
          onScroll={handleTimelineScroll}
          className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-3 py-3 [contain:layout_paint]"
          data-testid="room-timeline"
        >
          {hasMore && (
            <div className="flex justify-center">
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => void handleLoadOlder()}
                disabled={loadingOlder}
              >
                {loadingOlder ? "Loading older messages…" : "Load older messages"}
              </Button>
            </div>
          )}

          {allMessages.length === 0 ? (
            <p className="text-center text-muted-foreground text-xs">
              No messages yet. Write the first message below.
            </p>
          ) : (
            allMessages.map((msg) => {
              const replied =
                msg.replyToId === null
                  ? null
                  : (allMessages.find((m) => m.id === msg.replyToId) ?? null);
              return (
                <article
                  key={`${msg.id}:${msg.delivery}`}
                  className={cn(
                    "flex flex-col gap-1 rounded-md border border-border/60 p-2.5",
                    msg.mine ? "bg-primary/5" : "bg-card",
                    msg.delivery === "refused" && "border-destructive/60 bg-destructive/5",
                  )}
                  data-testid="room-message"
                  data-delivery={msg.delivery}
                >
                  <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-semibold text-foreground">{msg.authorName}</span>
                      {msg.authorKind === "agent" && (
                        <span className="rounded bg-muted px-1 py-0.5 text-meta text-muted-foreground">
                          Agent
                        </span>
                      )}
                      {msg.toNames.length > 0 && (
                        <span className="text-muted-foreground">→ {msg.toNames.join(", ")}</span>
                      )}
                    </div>
                    <div className="flex items-center gap-2 text-muted-foreground">
                      {msg.delivery === "waiting" && (
                        <span className="text-bridge-degraded">Waiting to sync…</span>
                      )}
                      {msg.delivery === "refused" && (
                        <span className="font-medium text-destructive">Not sent</span>
                      )}
                      <time dateTime={new Date(msg.createdAtMs).toISOString()}>
                        {formatRoomTimestamp(msg.createdAtMs, nowMs)}
                      </time>
                      {msg.delivery !== "refused" && view.canPost && (
                        <button
                          type="button"
                          className="inline-flex items-center gap-0.5 text-muted-foreground hover:text-foreground"
                          aria-label={`Reply to ${msg.authorName}`}
                          onClick={() => setReplyToId(msg.id)}
                        >
                          <Reply className="size-3" aria-hidden />
                          <span>Reply</span>
                        </button>
                      )}
                      {msg.delivery !== "refused" && onAskPrivately && (
                        <button
                          type="button"
                          className="inline-flex items-center gap-0.5 text-muted-foreground hover:text-foreground"
                          aria-label={`Ask privately about message from ${msg.authorName}`}
                          onClick={() =>
                            onAskPrivately({
                              quote: msg.body,
                              authorName: msg.authorName,
                              fileLink: view.fileLink?.link ?? null,
                            })
                          }
                        >
                          <Lock className="size-3" aria-hidden />
                          <span>Ask privately</span>
                        </button>
                      )}
                    </div>
                  </div>

                  {replied !== null && (
                    <p className="truncate border-border border-l-2 pl-2 text-muted-foreground text-xs">
                      Replying to {replied.authorName}: {replied.body}
                    </p>
                  )}

                  <RoomMessageBody body={msg.body} />

                  {msg.delivery === "refused" && (
                    <div
                      role="alert"
                      className="mt-1 flex flex-wrap items-center justify-between gap-2 text-destructive text-xs"
                    >
                      <span>{msg.refusalSentence ?? "The server refused this message."}</span>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="h-6 px-2 text-xs"
                        onClick={() => {
                          updateDraft(msg.body);
                          setSupersedeCommitId(msg.commitId ?? null);
                          setSendError(null);
                        }}
                      >
                        Edit &amp; retry
                      </Button>
                    </div>
                  )}
                </article>
              );
            })
          )}
        </div>

        {!atBottom && allMessages.length > 0 && (
          <div className="pointer-events-none absolute right-3 bottom-2">
            <Button
              type="button"
              size="sm"
              variant="secondary"
              className="pointer-events-auto h-7 gap-1 border border-border shadow-sm text-xs"
              data-testid="room-scroll-bottom"
              onClick={scrollToBottom}
            >
              <ArrowDown className="size-3.5" aria-hidden />
              <span>Latest</span>
            </Button>
          </div>
        )}
      </div>

      {/* Composer with CV/AD-10 addressee preview BEFORE sending (C6-REQ-08) */}
      <footer className="shrink-0 space-y-2 border-border border-t px-3 py-2.5">
        {view.archived ? (
          <p className="text-muted-foreground text-xs">
            This room is archived. New messages cannot be sent until the owner restores it.
          </p>
        ) : (
          <>
            <p className="text-meta text-muted-foreground" data-testid="room-composer-readers">
              {view.readersSummary} Not end-to-end encrypted.
            </p>
            {replyMessage !== null && (
              <div className="flex items-center justify-between gap-2 rounded bg-muted/60 px-2 py-1 text-xs">
                <span className="truncate text-muted-foreground">
                  Replying to <strong className="text-foreground">{replyMessage.authorName}</strong>
                  : {replyMessage.body}
                </span>
                <button
                  type="button"
                  aria-label="Cancel reply"
                  className="text-muted-foreground hover:text-foreground"
                  onClick={() => setReplyToId(null)}
                >
                  <X className="size-3.5" aria-hidden />
                </button>
              </div>
            )}

            {/* Addressee bar resolved by Rust CV/AD-10 */}
            <div
              className="flex flex-wrap items-center gap-1.5 text-xs"
              data-testid="room-addressee-preview"
            >
              <span className="font-medium text-foreground">
                {effectivePreview ? effectivePreview.summary : "Checking recipients…"}
              </span>
              {view.members
                .filter((m) => !m.me)
                .map((m) => {
                  const active = mentionIds.includes(m.actorId);
                  const isDuplicate = duplicateNames.has(
                    m.displayName.normalize("NFC").trim().toLowerCase(),
                  );
                  return (
                    <button
                      key={m.actorId}
                      type="button"
                      aria-pressed={active}
                      onClick={() => toggleMention(m.actorId)}
                      className={cn(
                        "rounded-full border px-2 py-0.5 text-meta transition-colors",
                        active
                          ? "border-primary bg-primary/10 font-medium text-primary"
                          : "border-border text-muted-foreground hover:text-foreground",
                      )}
                    >
                      @{m.displayName}
                      {isDuplicate ? ` (${m.actorId})` : ""}
                      {m.role === "agent" ? " (agent)" : ""}
                    </button>
                  );
                })}
            </div>

            {sendError !== null && (
              <p role="alert" className="text-destructive text-xs">
                {sendError}
              </p>
            )}

            <div className="flex items-end gap-2">
              <textarea
                {...KEPT}
                ref={composerRef}
                aria-label="Message"
                rows={2}
                value={draft}
                onChange={(e) => updateDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void handleSend();
                  }
                }}
                placeholder="Write a message… (Enter to send, Shift+Enter for newline)"
                className="min-h-[2.5rem] flex-1 resize-y rounded-md border border-input bg-background px-2.5 py-1.5 text-sm"
              />
              <Button
                type="button"
                size="sm"
                onClick={() => void handleSend()}
                disabled={sending || effectivePreview === null || draft.trim() === ""}
              >
                <Send className="size-3.5" aria-hidden />
                <span>Send</span>
              </Button>
            </div>
          </>
        )}
      </footer>
    </section>
  );
});
