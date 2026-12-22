/**
 * The one way anything outside Chats opens a room (D-52): the map's places, a person's rooms, a
 * session's. It goes to Chats until the messages window is built (Companion E05 S2), which then
 * changes this file and none of its callers.
 */
import { goToView } from "@/lib/go-to-view";
import type { RoomRef } from "@/lib/people/contract";
import { roomsStore } from "@/lib/stores/rooms";

/** Show `room`, on the account given. Where Chats is hidden, the person is told and nothing opens. */
export function openRoom({ accountId, roomId }: RoomRef): void {
  // The view first: a chat selected behind another view would be invisible.
  if (goToView("inbox")) roomsStore.getState().selectRoom({ accountId, roomId });
}
