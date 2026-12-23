/**
 * The messages window's commands (D-52; Companion E05 S2): opening it at a room, the one row a
 * window without an inbox draws its head from, and that room's drafts from other devices. Types beside
 * the commands that answer them.
 */
import { type DraftMirrorBatch, invoke, subscribe } from "@/lib/ipc/client";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import type { MessagesPageVm } from "@/lib/ipc/gen/MessagesPageVm";

/**
 * Open the messages window at a room, or bring it forward and go there; answers whether it is open.
 * For keeper's main window alone. Rejects with the `IpcError` envelope when it could not be opened
 * (`code: "unsupported"` where there cannot be one).
 */
export async function messagesOpen(accountId: string, roomId: string): Promise<boolean> {
  return await invoke<boolean>("messages_open", { accountId, roomId });
}

/**
 * The messages window's page listens from here on: `onSay` hears all that keeper tells it, and at
 * once a room it was asked for while it loaded. For that page alone, as the two below.
 */
export async function messagesReady(onSay: (said: MessagesPageVm) => void): Promise<void> {
  await subscribe<MessagesPageVm>("messages_ready", onSay);
}

/** The page is closing: a room asked for from now on is opened in another window. */
export async function messagesLeaving(): Promise<void> {
  await invoke<void>("messages_leaving");
}

/** Close the window this page is in, without asking the page again. */
export async function messagesClose(): Promise<void> {
  await invoke<void>("messages_close");
}

/**
 * One room's row as the inbox would show it and the account it is on, or `null` when the account is
 * not in the room. It is no subscription: read it again when the room's timeline moves.
 */
export async function conversationRoom(
  accountId: string,
  roomId: string,
): Promise<ConversationRoomVm | null> {
  return await invoke<ConversationRoomVm | null>("conversation_room", { accountId, roomId });
}

/**
 * Follow the edits of one room's draft on the person's other devices, for a window that may not hear
 * every room's (`subscribeDraftMirror` is the main window's). `view` is the open view the room is
 * drawn in, and the stream ends with it: there is nothing to unsubscribe. Rejects with the `IpcError`
 * envelope (`code: "timelineUnavailable"`) when that view is closed or shows another room.
 */
export async function subscribeRoomDrafts(
  accountId: string,
  roomId: string,
  view: number,
  onEdit: (edit: DraftMirrorBatch) => void,
): Promise<void> {
  await subscribe<DraftMirrorBatch>("room_drafts_subscribe", onEdit, { accountId, roomId, view });
}
