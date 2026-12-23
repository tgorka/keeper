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
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { RoomAvatar } from "@/components/chat/RoomAvatar";
import { GO_TO_CHAT, GoToChat } from "@/components/command-palette/go-to-chat";
import { ConversationIncognitoChip, ConversationPane } from "@/components/layout/conversation-pane";
import { DetailPanel } from "@/components/layout/detail-panel";
import { hasUnsentFiles, leaveKeeping } from "@/components/messages/unsent";
import { WebLinks } from "@/components/messages/web-links";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { Toaster } from "@/components/ui/sonner";
import { IconHint, TooltipProvider } from "@/components/ui/tooltip";
import { useFollowedRoom } from "@/hooks/use-followed-room";
import { OnePaneWindow, useShellLayout } from "@/hooks/use-shell-layout";
import { accountHueVar } from "@/lib/account-hue";
import { logFailure } from "@/lib/failure";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import { listenMessagesRoom, sayLeaving } from "@/lib/messages-window";
import { openRoomsHere } from "@/lib/open-room";
import type { RoomRef } from "@/lib/people/contract";
import { composerStore } from "@/lib/stores/composer";
import { useDetailStore } from "@/lib/stores/detail-ui";
import { useOneRoom } from "@/lib/stores/one-room";
import { roomsStore, useRoomsStore } from "@/lib/stores/rooms";

/** What the head says of a room whose name is not read yet. */
export const UNNAMED_CHAT = "Chat";
/** What the head says of a room no bridge made. */
export const MATRIX = "Matrix";
export const GONE_TITLE = "This chat is not here any more.";
export const GONE_BODY = "You left it, or its account signed out of keeper.";
export const NO_CHAT = "No chat is open here.";

/** The longest a closing window waits for the core to take the unsent text. */
export const PUT_AWAY_MS = 1500;

/** The room this window's address names (`messages_window::page_url`), or `null`. */
export function roomOf(search: string): RoomRef | null {
  const asked = new URLSearchParams(search);
  const [accountId, roomId] = [asked.get("account"), asked.get("room")];
  return accountId && roomId ? { accountId, roomId } : null;
}

/** Go to `room`: the message field takes the focus once it can be written in. */
export function goTo(room: RoomRef): void {
  const last = roomsStore.getState().selected;
  const go = () => {
    roomsStore.getState().selectRoom(room);
    composerStore.getState().focusRoomWhenReady(room);
  };
  const stays = last?.accountId === room.accountId && last.roomId === room.roomId;
  if (last === null || stays) go();
  else void leaveKeeping(last, go);
}

/**
 * Take the conversation down before the window goes, and with it save what stands in the message
 * field. A core that does not answer does not hold the window open.
 */
export async function putAway(takeDown: () => void): Promise<void> {
  // First of all: a chat asked for from here on needs another window.
  sayLeaving().catch(logFailure("messages.sayLeaving"));
  const room = roomsStore.getState().selected;
  if (room === null) {
    takeDown();
    return;
  }
  await Promise.race([
    leaveKeeping(room, takeDown),
    new Promise((resolve) => setTimeout(resolve, PUT_AWAY_MS)),
  ]);
}

/** Whether the person is being asked about the files that would go with the window. */
const closingStore = createStore<{ asking: boolean }>()(() => ({ asking: false }));

/**
 * Whether the window may close now. Files that stand in the tray are kept nowhere else, those still
 * going out one after another among them, so the person is asked first.
 */
export function mayClose(): boolean {
  if (!hasUnsentFiles()) return true;
  closingStore.setState({ asking: true });
  return false;
}

function UnsentFiles({ onClose }: { onClose: () => void }) {
  const asking = useStore(closingStore, (s) => s.asking);
  const stay = (open: boolean) => {
    if (!open) closingStore.setState({ asking: false });
  };
  return (
    <AlertDialog open={asking} onOpenChange={stay}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Close without sending the files?</AlertDialogTitle>
          <AlertDialogDescription>
            Files you attached here were not sent yet. keeper does not keep them when this window
            closes.
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Stay</AlertDialogCancel>
          <AlertDialogAction variant="destructive" onClick={onClose}>
            Close
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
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
              onGo={goTo}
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

  // Rust sends the window to a room, and so does whatever opens one from inside it.
  useEffect(() => {
    const stopHere = openRoomsHere(goTo);
    let stop: (() => void) | null = null;
    let left = false;
    listenMessagesRoom(goTo).then((unlisten) => {
      if (left) unlisten();
      else stop = unlisten;
    }, logFailure("messages.listenRoom"));
    return () => {
      left = true;
      stopHere();
      stop?.();
    };
  }, []);

  // The address is the room shown: a page that loads again comes back to it.
  useEffect(() => {
    if (room === null) return;
    const at = new URLSearchParams({ account: room.accountId, room: room.roomId });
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

/** `onClose` closes the window without asking anything more. */
export function MessagesWindow({ onClose }: { onClose: () => void }) {
  return (
    <OnePaneWindow value={true}>
      <TooltipProvider>
        <OneRoom />
        <WebLinks />
        <UnsentFiles onClose={onClose} />
        <Toaster />
      </TooltipProvider>
    </OnePaneWindow>
  );
}
