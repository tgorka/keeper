/**
 * The messages window's commands (D-52; Companion E05 S2): opening it at a room, and the one row a
 * window without an inbox draws its head from. Types beside the commands that answer them.
 */
import { type InboxRoomVm, invoke } from "@/lib/ipc/client";

/**
 * Open the messages window at a room, or bring it forward and go there; answers whether it is open.
 * For keeper's main window alone. Rejects with the `IpcError` envelope (`code: "unsupported"`) and
 * its sentence while the window is not built, and where there cannot be one.
 */
export async function messagesOpen(accountId: string, roomId: string): Promise<boolean> {
  return await invoke<boolean>("messages_open", { accountId, roomId });
}

/**
 * One room's row as the inbox would show it, or `null` when the account is not in the room. It is no
 * subscription: read it again when the room's timeline moves.
 */
export async function conversationRoom(
  accountId: string,
  roomId: string,
): Promise<InboxRoomVm | null> {
  return await invoke<InboxRoomVm | null>("conversation_room", { accountId, roomId });
}
