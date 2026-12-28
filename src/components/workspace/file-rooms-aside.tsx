/**
 * Docked rooms panel for an open file of a domain's drive (epic-rooms story 6.7;
 * C6-REQ-16, C6-REQ-17, CV/AD-8, CV/AD-10).
 *
 * Loaded lazily ONLY when the person opens the "File rooms" side beside an open
 * file, so none of the rooms UI or RPC calls run before that press.
 */
import { ArrowLeft, Link2, Loader2, MessageSquarePlus, ShieldAlert, Users } from "lucide-react";
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import { CreateRoomForm } from "@/components/rooms/create-room-form";
import {
  type RoomAskPrivatelyPayload,
  type RoomDraftHandover,
  type RoomTarget,
  RoomView,
  type RoomViewHandle,
  type RoomViewModel,
} from "@/components/rooms/room-view";
import { Button } from "@/components/ui/button";
import { GivenUp } from "@/hooks/use-kept-field";
import { type CoreOutput, coreClient, isCoreError } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { formatRoomTimestamp } from "@/lib/format-time";
import { clearFileRoom, fileRoomKey, readFileRoom, writeFileRoom } from "./file-room-storage";

type RoomSummary = CoreOutput<"rooms.list">["rooms"][number];
type RoomActor = CoreOutput<"rooms.list">["actors"][number];

export type { RoomAskPrivatelyPayload, RoomDraftHandover } from "@/components/rooms/room-view";

export interface ActiveRoomSummaryInfo {
  roomId: string;
  title: string;
  readersShort: string;
  readersSummary: string;
  hasAgent: boolean;
}

export interface FileRoomsAsideHandle {
  /** Place passage comments into the active room's unsent draft once; never auto-sends. */
  handOverDraft: (text: string, handoverId?: string) => boolean;
  /** Focus the active room's message composer. */
  focusComposer: () => void;
  /** Whether a room is currently open and ready to receive a draft handover. */
  hasActiveRoom: () => boolean;
}

export interface FileRoomsAsideProps {
  target: RoomTarget;
  entryId: string;
  /** Display name of the file (only when the person may read it; null when file access ended). */
  fileName: string | null;
  /** `keeper://` link of the open file (only when readable). */
  fileLink: string | null;
  /** Optional explicit initial room id. */
  initialRoomId?: string | null;
  /** Called if the server does not support `rooms.*` (older server): dock reverts to today's. */
  onUnsupported?: () => void;
  /** Called when the active room's readers/title change so the aside switch shows who reads it. */
  onActiveRoomInfo?: (info: ActiveRoomSummaryInfo | null) => void;
  /** Called when the person presses "Ask privately" (with nothing, or an explicit passage/link). */
  onAskPrivately?: (payload?: RoomAskPrivatelyPayload) => void;
  /** Optional handler when clicking a file link inside a room. */
  onOpenFile?: (link: string, entryId: string) => void;
  /** Latest draft hand-over from passage comments (story 1.4 -> 6.7). */
  draftHandover?: RoomDraftHandover | null;
  /** Called once the active room's draft holds `draftHandover`. */
  onDraftHandoverApplied?: (id: string, roomId: string) => void;
}

function isOlderServerError(raw: unknown): boolean {
  if (!isCoreError(raw)) return false;
  if (raw.code !== "NOT_FOUND") return false;
  const reason = raw.reason.toLowerCase();
  return reason === "unknown_operation" || reason === "unsupported" || reason === "not_implemented";
}

function shortReadersFromView(view: RoomViewModel): string {
  const names = view.members.map((m) =>
    m.role === "agent" ? `${m.displayName} (agent)` : m.displayName,
  );
  if (names.length === 0) return `Shared in ${view.domain}`;
  if (names.length <= 3) return `Shared: ${names.join(", ")}`;
  return `Shared: ${names.slice(0, 3).join(", ")} +${names.length - 3}`;
}

export const FileRoomsAside = forwardRef<FileRoomsAsideHandle, FileRoomsAsideProps>(
  function FileRoomsAside(
    {
      target,
      entryId,
      fileName,
      fileLink,
      initialRoomId = null,
      onUnsupported,
      onActiveRoomInfo,
      onAskPrivately,
      onOpenFile,
      draftHandover = null,
      onDraftHandoverApplied,
    },
    ref,
  ) {
    const fKey = fileRoomKey(target, entryId);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState<string | null>(null);
    const [rooms, setRooms] = useState<RoomSummary[]>([]);
    const [actors, setActors] = useState<RoomActor[]>([]);
    const [selfActorId, setSelfActorId] = useState("");
    const [domainMemberIds, setDomainMemberIds] = useState<Set<string> | null>(null);

    const isGivenUp = useRef(false);
    const [mode, setMode] = useState<"room" | "list" | "create">("list");
    const [activeRoomId, setActiveRoomId] = useState<string | null>(initialRoomId);
    const [goneReason, setGoneReason] = useState<"left" | "removed" | null>(null);

    const roomRef = useRef<RoomViewHandle | null>(null);
    const initializedForKeyRef = useRef<string | null>(null);
    const activeRoomIdRef = useRef<string | null>(activeRoomId);
    activeRoomIdRef.current = activeRoomId;
    const modeRef = useRef(mode);
    modeRef.current = mode;
    const goneReasonRef = useRef(goneReason);
    goneReasonRef.current = goneReason;
    const onUnsupportedRef = useRef(onUnsupported);
    onUnsupportedRef.current = onUnsupported;
    const onActiveRoomInfoRef = useRef(onActiveRoomInfo);
    onActiveRoomInfoRef.current = onActiveRoomInfo;

    useImperativeHandle(
      ref,
      () => ({
        handOverDraft: (text, handoverId) => {
          if (
            modeRef.current !== "room" ||
            activeRoomIdRef.current === null ||
            goneReasonRef.current !== null
          ) {
            return false;
          }
          return roomRef.current?.handOverDraft(text, handoverId) ?? false;
        },
        focusComposer: () => {
          roomRef.current?.focusComposer();
        },
        hasActiveRoom: () =>
          modeRef.current === "room" &&
          activeRoomIdRef.current !== null &&
          goneReasonRef.current === null,
      }),
      [],
    );

    const loadRooms = useCallback(
      async (isInitial: boolean) => {
        if (isInitial) {
          setLoading(true);
          setError(null);
        }
        try {
          const [listRes, domainsRes] = await Promise.allSettled([
            coreClient().call("rooms.list", {
              target,
              entry_id: entryId,
              include_archived: true,
            }),
            coreClient().call("accounts.domains", { target }),
          ]);

          if (listRes.status === "rejected") {
            const raw = listRes.reason;
            if (isOlderServerError(raw)) {
              onUnsupportedRef.current?.();
              return;
            }
            const msg = isCoreError(raw)
              ? raw.message
              : raw instanceof Error
                ? raw.message
                : "keeper could not load rooms for this file.";
            setError(msg);
            setLoading(false);
            return;
          }

          const sorted = [...listRes.value.rooms].sort(
            (a, b) => b.lastActivityMs - a.lastActivityMs || b.id.localeCompare(a.id),
          );
          setRooms(sorted);
          setActors(listRes.value.actors);
          setSelfActorId(listRes.value.selfActorId);
          setError(null);

          if (domainsRes.status === "fulfilled") {
            const matched = domainsRes.value.domains.find((d) => d.name === target.domain);
            if (matched?.members && matched.members.length > 0) {
              setDomainMemberIds(new Set(matched.members.map((m) => m.actorId)));
            } else {
              setDomainMemberIds(null);
            }
          }

          if (initializedForKeyRef.current !== fKey) {
            initializedForKeyRef.current = fKey;
            setGoneReason(null);
            const remembered = readFileRoom(fKey);
            const pick =
              (initialRoomId && sorted.some((r) => r.id === initialRoomId)
                ? initialRoomId
                : null) ??
              (remembered && sorted.some((r) => r.id === remembered) ? remembered : null) ??
              (sorted.length === 1 ? (sorted[0]?.id ?? null) : null);

            if (pick !== null) {
              writeFileRoom(fKey, pick);
              setActiveRoomId(pick);
              setMode("room");
            } else {
              if (remembered && !sorted.some((r) => r.id === remembered)) {
                clearFileRoom(fKey);
              }
              setActiveRoomId(null);
              setMode("list");
            }
          }
          setLoading(false);
        } catch (raw: unknown) {
          logFailure("workspace.fileRooms.load")(raw);
          setError("keeper could not load rooms for this file.");
          setLoading(false);
        }
      },
      [target, entryId, fKey, initialRoomId],
    );

    // Load rooms for this file and follow domain room changes while mounted.
    // biome-ignore lint/correctness/useExhaustiveDependencies: fKey encodes server+domain+entryId.
    useEffect(() => {
      let active = true;
      initializedForKeyRef.current = null;
      void loadRooms(true);

      const watch = coreClient().watch(
        "rooms.follow",
        { target },
        {
          onEvent() {
            if (active) void loadRooms(false);
          },
          onEnd(err) {
            if (err) logFailure("workspace.fileRooms.follow")(err);
          },
        },
      );

      return () => {
        active = false;
        watch.stop();
        onActiveRoomInfoRef.current?.(null);
      };
    }, [fKey, loadRooms]);

    // Who holds a role in the domain reads its drives. Without that list keeper proposes the
    // directory's people, and says that it does not know who of them may read the file.
    const readersKnown = domainMemberIds !== null && domainMemberIds.size > 0;
    const proposedReaders = useMemo(
      () =>
        actors.filter(
          (a) =>
            a.kind === "person" &&
            a.actorId !== selfActorId &&
            (domainMemberIds === null ||
              domainMemberIds.size === 0 ||
              domainMemberIds.has(a.actorId)),
        ),
      [actors, selfActorId, domainMemberIds],
    );

    const handleSelectRoom = useCallback(
      (roomId: string) => {
        writeFileRoom(fKey, roomId);
        setGoneReason(null);
        setActiveRoomId(roomId);
        setMode("room");
      },
      [fKey],
    );

    const handleRoomLoaded = useCallback((view: RoomViewModel | null) => {
      if (view === null) {
        onActiveRoomInfoRef.current?.(null);
        return;
      }
      onActiveRoomInfoRef.current?.({
        roomId: view.id,
        title: view.title,
        readersShort: shortReadersFromView(view),
        readersSummary: view.readersSummary,
        hasAgent: view.members.some((m) => m.role === "agent"),
      });
    }, []);

    const handleRoomGone = useCallback(
      (reason: "left" | "removed") => {
        clearFileRoom(fKey);
        setGoneReason(reason);
        onActiveRoomInfoRef.current?.(null);
        void loadRooms(false);
      },
      [fKey, loadRooms],
    );

    if (loading) {
      return (
        <div
          className="flex h-full items-center justify-center gap-2 text-muted-foreground text-xs"
          role="status"
          aria-busy="true"
        >
          <Loader2 className="size-4 animate-spin" aria-hidden />
          <span>Loading rooms for this file…</span>
        </div>
      );
    }

    if (error !== null) {
      return (
        <div className="flex h-full flex-col gap-2 p-4 text-xs" role="alert">
          <p className="text-destructive">{error}</p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="self-start"
            onClick={() => void loadRooms(true)}
          >
            Try again
          </Button>
        </div>
      );
    }

    if (mode === "create") {
      return (
        <div className="flex h-full min-h-0 flex-col bg-background">
          <div className="flex shrink-0 items-center justify-between gap-2 border-border border-b px-3 py-1.5 text-xs">
            <button
              type="button"
              onClick={() => {
                isGivenUp.current = true;
                if (activeRoomId && rooms.some((r) => r.id === activeRoomId)) {
                  setMode("room");
                } else {
                  setMode("list");
                }
              }}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <ArrowLeft className="size-3.5" aria-hidden />
              <span>Back</span>
            </button>
            <span className="font-medium text-foreground">New room for this file</span>
          </div>
          <GivenUp value={isGivenUp}>
            <CreateRoomForm
              domains={[target]}
              initialTarget={target}
              entryId={entryId}
              fileName={fileName}
              initialTitle={fileName ?? undefined}
              proposedReaders={proposedReaders}
              readersKnown={readersKnown}
              onCancel={() => {
                if (activeRoomId && rooms.some((r) => r.id === activeRoomId)) {
                  setMode("room");
                } else {
                  setMode("list");
                }
              }}
              onCreated={(_createdTarget, roomId) => {
                writeFileRoom(fKey, roomId);
                setGoneReason(null);
                setActiveRoomId(roomId);
                setMode("room");
                void loadRooms(false);
              }}
              className="min-h-0 flex-1"
            />
          </GivenUp>
        </div>
      );
    }

    if (mode === "room" && activeRoomId !== null) {
      return (
        <div className="flex h-full min-h-0 flex-col bg-background">
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-1.5 border-border border-b bg-muted/20 px-2.5 py-1 text-xs">
            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => {
                  setGoneReason(null);
                  onActiveRoomInfoRef.current?.(null);
                  setMode("list");
                }}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                data-testid="file-rooms-back-to-list"
              >
                <Users className="size-3" aria-hidden />
                <span>{rooms.length > 1 ? `All rooms (${rooms.length})` : "File rooms"}</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setGoneReason(null);
                  onActiveRoomInfoRef.current?.(null);
                  setMode("create");
                }}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                data-testid="file-rooms-new-btn"
              >
                <MessageSquarePlus className="size-3" aria-hidden />
                <span>New room</span>
              </button>
            </div>
            {fileLink && onAskPrivately && goneReason === null && (
              <button
                type="button"
                onClick={() => onAskPrivately({ fileLink })}
                className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                data-testid="room-ask-privately-file-link"
                title="Open private chat with only this file's link in an unsent draft"
              >
                <Link2 className="size-3" aria-hidden />
                <span>Take file link privately</span>
              </button>
            )}
          </div>

          <RoomView
            ref={roomRef}
            target={target}
            roomId={activeRoomId}
            onOpenFile={onOpenFile}
            onGone={handleRoomGone}
            onAskPrivately={onAskPrivately}
            onRoomLoaded={handleRoomLoaded}
            draftHandover={draftHandover}
            onDraftHandoverApplied={onDraftHandoverApplied}
            className="min-h-0 flex-1"
          />
        </div>
      );
    }

    // List or honest empty state when the person is not a member of any room for this file.
    if (rooms.length === 0) {
      return (
        <div
          className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto p-4 text-xs"
          data-testid="file-rooms-empty"
        >
          <div className="flex items-start gap-2 rounded-md border border-border bg-muted/40 p-3">
            <ShieldAlert className="mt-0.5 size-4 shrink-0 text-bridge-degraded" aria-hidden />
            <div className="space-y-1">
              <p className="font-medium text-foreground">
                You are not in any room for {fileName ? `“${fileName}”` : "this file"}.
              </p>
              <p className="text-muted-foreground">
                Keeper cannot know whether other rooms exist for this file that you are not a member
                of. Ask someone who shares this file to invite you, or start a new room below.
              </p>
              <p className="text-meta text-muted-foreground">
                Rooms are shared inside {target.domain} and are not end-to-end encrypted.
              </p>
            </div>
          </div>
          <div>
            <Button type="button" size="sm" className="gap-1.5" onClick={() => setMode("create")}>
              <MessageSquarePlus className="size-3.5" aria-hidden />
              <span>Start a room for this file</span>
            </Button>
          </div>
        </div>
      );
    }

    const nowMs = Date.now();
    return (
      <div
        className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto p-3 text-xs"
        data-testid="file-rooms-list"
      >
        <div className="flex items-center justify-between gap-2">
          <div>
            <p className="font-medium text-foreground">
              Rooms for {fileName ? `“${fileName}”` : "this file"}
            </p>
            <p className="text-meta text-muted-foreground">
              Shared in {target.domain} (not end-to-end encrypted) · ordered by last activity
            </p>
          </div>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="h-7 gap-1 text-xs"
            onClick={() => setMode("create")}
          >
            <MessageSquarePlus className="size-3.5" aria-hidden />
            <span>New room</span>
          </Button>
        </div>

        <ul className="flex flex-col gap-1.5">
          {rooms.map((room) => (
            <li key={room.id} data-testid="file-rooms-list-item" data-room-id={room.id}>
              <button
                type="button"
                onClick={() => handleSelectRoom(room.id)}
                className="flex w-full items-center justify-between gap-2 rounded-md border border-border bg-background px-2.5 py-2 text-left hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
              >
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5">
                    <span className="truncate font-medium text-foreground">{room.title}</span>
                    {room.unread && !room.archived && (
                      <span className="shrink-0 rounded-full bg-primary/15 px-1.5 py-0.5 font-medium text-meta text-primary">
                        Unread
                      </span>
                    )}
                    {room.archived && (
                      <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-meta text-muted-foreground">
                        Archived
                      </span>
                    )}
                  </span>
                  <span className="mt-0.5 block truncate text-meta text-muted-foreground">
                    {room.memberCount} {room.memberCount === 1 ? "member" : "members"}
                    {room.agentCount > 0
                      ? ` · ${room.agentCount} ${room.agentCount === 1 ? "agent" : "agents"}`
                      : ""}
                    {room.presentCount > 0 ? ` · ${room.presentCount} here` : ""}
                  </span>
                </span>
                <span className="shrink-0 text-meta text-muted-foreground">
                  {formatRoomTimestamp(room.lastActivityMs, nowMs)}
                </span>
              </button>
            </li>
          ))}
        </ul>
      </div>
    );
  },
);

export default FileRoomsAside;
