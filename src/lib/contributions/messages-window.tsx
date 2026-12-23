/**
 * keeper's messenger in a window of its own (D-52; Companion E05 S2): one room, with all that Chats
 * does in it, beside whatever else the person has open. The conversation and its details are Chats'
 * own panes; the head is this window's, because it holds no inbox, no accounts and no sidebar to say
 * where the room is.
 *
 * It starts nothing the app window starts. Rust opens it at a room and may send it to another
 * (`messages_window.rs`); what it may call is `window_gate`'s list.
 */
import { PanelRight } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { AppCrashBoundary } from "@/components/app-crash-boundary";
import { RoomAvatar } from "@/components/chat/RoomAvatar";
import { GO_TO_CHAT, GoToChat } from "@/components/command-palette/go-to-chat";
import { ConversationIncognitoChip, ConversationPane } from "@/components/layout/conversation-pane";
import { DetailPanel } from "@/components/layout/detail-panel";
import { AskFirst } from "@/components/messages/ask-first";
import {
  drawsTheChat,
  holdsTheWindow,
  leaveKeeping,
  leavesAtOnce,
  mayLeave,
} from "@/components/messages/unsent";
import { WebLinks } from "@/components/messages/web-links";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Toaster } from "@/components/ui/sonner";
import { IconHint, TooltipProvider } from "@/components/ui/tooltip";
import { useFollowedRoom } from "@/hooks/use-followed-room";
import { OnePaneWindow, useShellLayout } from "@/hooks/use-shell-layout";
import { accountHueVar } from "@/lib/account-hue";
import { DraftsAtOnce, draftsWritten } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import type { MessagesPageVm } from "@/lib/ipc/gen/MessagesPageVm";
import { messagesClose, messagesCloseHeard, messagesLeaving } from "@/lib/ipc/messenger/window";
import { openRoomsHere } from "@/lib/open-room";
import type { RoomRef } from "@/lib/people/contract";
import { attachmentId, attachmentsStore, type PendingAttachment } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { useDetailStore } from "@/lib/stores/detail-ui";
import { accountEnded, oneRoomStore, readRoomAgain, useOneRoom } from "@/lib/stores/one-room";
import { roomsStore, useRoomsStore } from "@/lib/stores/rooms";

/** What the head says of a room whose name is not read yet. */
export const UNNAMED_CHAT = "Chat";
/** What the head says of a room no bridge made. */
export const MATRIX = "Matrix";
export const GONE_TITLE = "This chat is not here any more.";
export const GONE_BODY = "You left it, or its account signed out of keeper.";
export const NO_CHAT = "No chat is open here.";

/**
 * How long the page waits for keeper's word that it may leave: less than keeper waits to hear of a close
 * (`ANSWERS_WITHIN` in `messages_window.rs`).
 */
export const LEAVING_MS = 1500;

/** The room this window's address names (`messages_window::page_url`), or `null`. */
export function roomOf(search: string): RoomRef | null {
  const asked = new URLSearchParams(search);
  const [accountId, roomId] = [asked.get("account"), asked.get("room")];
  return accountId && roomId ? { accountId, roomId } : null;
}

/**
 * Go to `room`: the message field takes the focus once it can be written in. Text that stands here is
 * kept; where files were not sent the person is asked first.
 */
export async function goTo(room: RoomRef): Promise<void> {
  const last = roomsStore.getState().selected;
  const go = () => {
    roomsStore.getState().selectRoom(room);
    composerStore.getState().focusRoomWhenReady(room);
  };
  // Before anything else: what the person was asked about an earlier wish is no question any more,
  // also when it is this very chat they ask for.
  const free = leavesAtOnce();
  if (last === null || (last.accountId === room.accountId && last.roomId === room.roomId)) {
    go();
  } else if (free || (await mayLeave("chat"))) {
    leaveKeeping(last, "chat", go);
  }
}

const late = () => new Promise<"late">((ok) => setTimeout(() => ok("late"), LEAVING_MS));

/**
 * What the page does with what keeper tells it (`messages_window.rs`). `takeDown` ends the page, which
 * closes the window after it.
 */
export function hearing(takeDown: () => void): (said: MessagesPageVm) => void {
  let rooms = 0;
  /** A closing under way: something is waited for, or keeper was asked whether the page may leave. */
  let closing: "waits" | "asks" | null = null;

  /** keeper leaves the window to the page. Unsaid, it ends the window itself, two seconds after the close. */
  const heard = () => {
    messagesCloseHeard().catch(logFailure("messages.closeHeard"));
  };

  /**
   * Close the window, once nothing is lost with it or the person said so. It goes on keeper's yes alone,
   * for the `rooms` it had been sent to when the person closed it. A no is said of a window that was sent to
   * a chat since: it stays with that chat, as it does when the question failed. No answer in time is
   * neither: the page is free for the next close, and keeper may end the window by then, for the text is
   * written.
   */
  async function close(): Promise<void> {
    const at = rooms;
    closing = "waits";
    if (holdsTheWindow()) heard();
    if (!(await mayLeave("window"))) return;
    closing = "asks";
    const leaves = messagesLeaving(at).catch(logFailure("messages.leaving"));
    const answer = await Promise.race([leaves, late()]);
    if (answer === "late") return;
    if (answer !== true) {
      heard();
      return;
    }
    const room = roomsStore.getState().selected;
    if (room === null) takeDown();
    else leaveKeeping(room, "window", takeDown);
    // The last change is on its way to Rust.
    await draftsWritten();
    await messagesClose();
  }

  return (said) => {
    switch (said.kind) {
      case "room":
        rooms += 1;
        void goTo({ accountId: said.accountId, roomId: said.roomId });
        return;
      case "roomEnded":
        readRoomAgain();
        return;
      case "accountEnded":
        accountEnded(said.accountId);
        return;
      case "dropped":
        // Only where there is a tray to see them in.
        if (roomsStore.getState().selected !== null && oneRoomStore.getState().here !== false) {
          attachmentsStore.getState().addMany(said.paths.map(attachedPath));
        }
        return;
      case "closeAsked":
        if (closing === null) {
          void close()
            .catch(logFailure("messages.close"))
            .finally(() => {
              closing = null;
            });
        } else if (closing === "waits") {
          heard();
        }
    }
  };
}

function attachedPath(path: string): PendingAttachment {
  return {
    id: attachmentId(),
    kind: "path",
    path,
    filename: path.split(/[/\\]/).pop() || path,
  };
}

/** The room, where it is and as whom: a window beside others has to say all three. */
function Head({
  room,
  one,
  here,
  detailOpen,
  onToggleDetail,
  toggleRef,
  finding,
  onFinding,
}: {
  room: RoomRef | null;
  one: ConversationRoomVm | null;
  here: boolean;
  detailOpen: boolean;
  onToggleDetail: () => void;
  toggleRef: React.Ref<HTMLButtonElement>;
  finding: boolean;
  onFinding: (open: boolean) => void;
}) {
  return (
    <header className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1 border-border border-b bg-card p-2">
      <div className="flex min-w-0 flex-1 basis-48 items-center gap-2">
        {one !== null && <RoomAvatar room={one.room} size="lg" />}
        <div className="min-w-0 flex-1">
          <h1 className="flex min-w-0">
            <GoToChat
              name={one?.room.displayName ?? UNNAMED_CHAT}
              open={finding}
              onOpenChange={onFinding}
              onGo={(to) => void goTo(to)}
            />
          </h1>
          {one !== null && (
            <p className="flex min-w-0 items-center gap-1.5 text-meta text-muted-foreground">
              <span
                aria-hidden="true"
                className="size-2 shrink-0 rounded-full"
                style={{ backgroundColor: accountHueVar(one.room.hueIndex) }}
              />
              <span className="shrink-0">{one.room.network ?? MATRIX}</span>
              <span aria-hidden="true">·</span>
              <span className="truncate" title={one.accountUserId}>
                <span className="sr-only">on the account </span>
                {one.accountUserId}
              </span>
            </p>
          )}
        </div>
      </div>
      {here && room !== null && (
        <div className="ml-auto flex max-w-full items-center gap-1">
          <ConversationIncognitoChip
            // By the room: a switch leaves no popover open on the last chat.
            key={`${room.accountId} ${room.roomId}`}
            accountId={room.accountId}
            roomId={room.roomId}
            networkId={one?.room.networkId ?? null}
          />
          <IconHint label="Toggle detail panel">
            <Button
              ref={toggleRef}
              type="button"
              variant="ghost"
              size="icon"
              aria-label="Toggle detail panel"
              aria-pressed={detailOpen}
              onClick={onToggleDetail}
              className="shrink-0"
            >
              <PanelRight aria-hidden="true" />
            </Button>
          </IconHint>
        </div>
      )}
    </header>
  );
}

function OneRoom() {
  const room = useRoomsStore((s) => s.selected);
  const one = useOneRoom((s) => s.one);
  // Gone only on Rust's word: until it answered, the conversation says itself what it is doing.
  const gone = useOneRoom((s) => s.here === false);
  useFollowedRoom(room);
  const here = room !== null && !gone;

  // While this is drawn, the person can be asked about what is unsent.
  useEffect(drawsTheChat, []);

  // Whatever opens a room from inside this window opens it here.
  useEffect(() => openRoomsHere((to) => void goTo(to)), []);

  // The address is the room shown, in this very window: a page that loads again comes back to it.
  useEffect(() => {
    if (room === null) return;
    const at = new URLSearchParams(window.location.search);
    at.set("account", room.accountId);
    at.set("room", room.roomId);
    window.history.replaceState(null, "", `?${at}`);
  }, [room]);

  const name = one?.room.displayName ?? null;
  useEffect(() => {
    document.title = name === null ? "keeper" : `keeper · ${name}`;
  }, [name]);

  const { detailFloating } = useShellLayout();
  const detailOpen = useDetailStore((s) => s.open);
  const toggleDetail = useDetailStore((s) => s.toggleDetail);
  const closeDetail = useDetailStore((s) => s.closeDetail);
  const toggleRef = useRef<HTMLButtonElement>(null);
  // Details that lie over the chat were asked for of the last one: they would cover the next.
  const floating = useRef(detailFloating);
  floating.current = detailFloating;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the room is what this waits for, not read here
  useEffect(() => {
    if (floating.current) closeDetail();
  }, [room, closeDetail]);
  const [finding, setFinding] = useState(false);
  const onSheet = useCallback(
    (open: boolean) => {
      if (open) return;
      closeDetail();
      toggleRef.current?.focus();
    },
    [closeDetail],
  );

  return (
    <div className="flex h-dvh flex-col overflow-clip bg-background text-foreground">
      <Head
        room={room}
        one={one}
        here={here}
        detailOpen={detailOpen}
        onToggleDetail={toggleDetail}
        toggleRef={toggleRef}
        finding={finding}
        onFinding={setFinding}
      />
      {here ? (
        <div className="flex min-h-0 min-w-0 flex-1">
          <ConversationPane
            showHeader={false}
            acceptsWindowDrops={false}
            detailOpen={detailOpen}
            onToggleDetail={toggleDetail}
          />
          {detailOpen && !detailFloating && <DetailPanel />}
        </div>
      ) : (
        <main className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
          <div role="status" className="max-w-sm text-sm">
            <p className="font-medium">{room === null ? NO_CHAT : GONE_TITLE}</p>
            {room !== null && <p className="text-muted-foreground">{GONE_BODY}</p>}
          </div>
          <Button type="button" variant="secondary" onClick={() => setFinding(true)}>
            {GO_TO_CHAT}
          </Button>
        </main>
      )}
      {here && detailFloating && (
        <Sheet open={detailOpen} onOpenChange={onSheet}>
          <SheetContent side="right" className="w-[320px] p-0 sm:max-w-[320px]">
            <SheetHeader className="sr-only">
              <SheetTitle>Details</SheetTitle>
            </SheetHeader>
            <DetailPanel floating />
          </SheetContent>
        </Sheet>
      )}
    </div>
  );
}

export function MessagesWindow() {
  return (
    <>
      <AppCrashBoundary>
        <OnePaneWindow value={true}>
          <DraftsAtOnce value={true}>
            <TooltipProvider>
              <OneRoom />
              <WebLinks />
              <Toaster />
            </TooltipProvider>
          </DraftsAtOnce>
        </OnePaneWindow>
      </AppCrashBoundary>
      {/* Outside the boundary: a window whose page crashed still has to ask, or it could not close. */}
      <AskFirst />
    </>
  );
}
