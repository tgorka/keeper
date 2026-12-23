/**
 * The one way anything outside Chats opens a room (D-53): the map's places, a chat's row, a person's
 * rooms, a session's. It opens in the messages window, beside what the person is doing; where there is
 * no such window it opens in Chats, and in the messages window itself it opens in place.
 */
import { logFailure } from "@/lib/failure";
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { messagesOpen } from "@/lib/ipc/messenger/window";
import type { RoomRef } from "@/lib/people/contract";
import { platformStore } from "@/lib/stores/platform";
import { roomsStore } from "@/lib/stores/rooms";

/** How this page opens a room itself: the messages window's, and no other page's. */
let here: ((room: RoomRef) => void) | null = null;

/** From now on {@link openRoom} calls `open`; the answered function ends it. */
export function openRoomsHere(open: (room: RoomRef) => void): () => void {
  here = open;
  return () => {
    if (here === open) here = null;
  };
}

/** Whether a chat can have a window of its own here: a phone has the one. */
export function hasMessagesWindow(): boolean {
  return platformStore.getState().disclosure === null;
}

function inChats(room: RoomRef): void {
  // The view first: a chat selected behind another view would be invisible.
  if (goToView("inbox")) roomsStore.getState().selectRoom(room);
}

/** Show `room`, on the account given. Where Chats is hidden, the person is told and nothing opens. */
export function openRoom({ accountId, roomId }: RoomRef): void {
  const room = { accountId, roomId };
  if (here !== null) {
    here(room);
    return;
  }
  if (!hasMessagesWindow()) {
    inChats(room);
    return;
  }
  if (!viewIsThere("inbox")) return;
  messagesOpen(accountId, roomId).then(
    (open) => {
      if (!open) inChats(room);
    },
    (raw: unknown) => {
      // The person asked for the chat, not for a window: they get it where it always was.
      logFailure("messages.open")(raw);
      inChats(room);
    },
  );
}
