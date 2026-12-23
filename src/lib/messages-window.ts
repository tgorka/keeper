/**
 * What the messages window and Rust say to each other beside its commands (D-52): events, by the names
 * `messages_window.rs` gives them. The commands are in `@/lib/ipc/messenger/window`.
 */
import { emit, listen } from "@tauri-apps/api/event";
import type { RoomRef } from "@/lib/people/contract";

/** Rust tells the window to go to a room (`messages_window.rs`, as the ones below). */
export const MESSAGES_ROOM_EVENT = "keeper://messages-room";
/** The page tells Rust that it hears {@link MESSAGES_ROOM_EVENT}. */
export const MESSAGES_READY_EVENT = "keeper://messages-ready";
/** The page tells Rust that it is closing, and hears nothing more. */
export const MESSAGES_LEAVING_EVENT = "keeper://messages-leaving";
/** Rust tells the window that nothing more is heard of the room it follows. */
export const MESSAGES_ROOM_ENDED_EVENT = "keeper://messages-room-ended";

/**
 * Go wherever Rust says, from now until the answered function is called. A room asked for while the
 * page was still loading arrives as soon as this listens.
 */
export async function listenMessagesRoom(onRoom: (room: RoomRef) => void): Promise<() => void> {
  const stop = await listen<RoomRef>(MESSAGES_ROOM_EVENT, ({ payload }) => onRoom(payload));
  await emit(MESSAGES_READY_EVENT);
  return stop;
}

/** Tell Rust that this window is closing: a chat asked for from now on is opened in another one. */
export async function sayLeaving(): Promise<void> {
  await emit(MESSAGES_LEAVING_EVENT);
}

/**
 * Hear that what was followed of a room has ended (`subscribeRoomDrafts`): its view closed, the
 * person left the room, or the account signed out. Which it was `conversationRoom` says.
 */
export async function listenRoomEnded(onEnd: () => void): Promise<() => void> {
  return await listen(MESSAGES_ROOM_ENDED_EVENT, onEnd);
}
