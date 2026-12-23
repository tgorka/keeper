/**
 * The one room of a window that holds no inbox (D-52; Companion E05 S2). The main window's rooms come
 * over its inbox subscription, of which Rust keeps one; the messages window asks for its room's row
 * instead, and asks again whenever the room moves. A mirror of what Rust answered last, as every store
 * here is.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import { conversationRoom } from "@/lib/ipc/messenger/window";
import type { RoomRef } from "@/lib/people/contract";

export interface OneRoomState {
  /** The room's row as it was last read. It stays when the room is gone, so the window can name it. */
  one: ConversationRoomVm | null;
  /**
   * Whether the account is in the room: `null` until Rust answered, and then as it answered last. A
   * read that fails changes nothing.
   */
  here: boolean | null;
}

export const oneRoomStore = createStore<OneRoomState>()(() => ({ one: null, here: null }));

export function useOneRoom<T>(selector: (state: OneRoomState) => T): T {
  return useStore(oneRoomStore, selector);
}

/** A room that is followed: read its row again, or leave it. */
export interface Followed {
  again: () => void;
  stop: () => void;
}

/**
 * Show `room` in {@link oneRoomStore} from now on. One read at a time: what is asked for while one is
 * under way is one more after it, so the last answer is never older than the last question.
 */
export function followRoom({ accountId, roomId }: RoomRef): Followed {
  let stopped = false;
  let reading = false;
  let asked = false;
  oneRoomStore.setState({ one: null, here: null });
  const read = async () => {
    try {
      const one = await conversationRoom(accountId, roomId);
      if (!stopped) oneRoomStore.setState(one === null ? { here: false } : { one, here: true });
    } catch (raw: unknown) {
      if (!stopped) logFailure("messages.room")(raw);
    }
  };
  const again = () => {
    asked = true;
    if (reading || stopped) return;
    reading = true;
    void (async () => {
      while (asked && !stopped) {
        asked = false;
        await read();
      }
      reading = false;
    })();
  };
  again();
  return {
    again,
    stop: () => {
      stopped = true;
    },
  };
}
