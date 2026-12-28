/**
 * The one room of a window that holds no inbox (D-53; Companion E05 S2). The main window's rooms come
 * over its inbox subscription, of which Rust keeps one; the messages window asks for its room's row
 * instead, and asks again whenever the room moves. A mirror of what Rust answered last, as every store
 * here is.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import type { ConversationRoomVm } from "@/lib/ipc/gen/ConversationRoomVm";
import { conversationRoom } from "@/lib/ipc/messenger/window";
import { nameAccount, readEndsAgain } from "@/lib/kept-accounts";
import type { RoomRef } from "@/lib/people/contract";
import { accountStatusStore } from "@/lib/stores/account-status";
import { attachmentsStore } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { draftsStore } from "@/lib/stores/drafts";
import { outboxStore } from "@/lib/stores/outbox";
import { timelineStore } from "@/lib/stores/timeline";

export interface OneRoomState {
  /** The room's row as it was last read, `null` until then and once the room is gone. */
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

/** What is followed now, and how it hears that its account ended. */
interface Following extends Followed {
  accountId: string;
  ended: () => void;
}

/** The room followed now: this window shows one. */
let following: Following | null = null;

/** Read the row of the room this window shows again. */
export function readRoomAgain(): void {
  following?.again();
}

/**
 * `accountId` signed out: its room is gone from this window at once, whatever was asked about it and is
 * not answered yet, and so is what waits here for its threads, in whichever room.
 */
export function accountEnded(accountId: string): void {
  // The main window noted whether what was typed for it goes as well.
  readEndsAgain();
  outboxStore.getState().clearAccount(accountId);
  if (following?.accountId === accountId) following.ended();
}

/**
 * Show `room` in {@link oneRoomStore} from now on. One read at a time: what is asked for while one is
 * under way is one more after it, so the last answer is never older than the last question.
 */
export function followRoom({ accountId, roomId }: RoomRef): Followed {
  let stopped = false;
  let reading = false;
  let asked = false;
  /** Bumped when the account ends: an answer to an earlier question is of an account that was. */
  let lives = 0;
  oneRoomStore.setState({ one: null, here: null });
  const read = async () => {
    const asking = lives;
    try {
      const one = await conversationRoom(accountId, roomId);
      if (one !== null) nameAccount(accountId, one.accountUserId);
      // Gone, and with it whose it was: its account may have signed out.
      if (!stopped && asking === lives) oneRoomStore.setState({ one, here: one !== null });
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
  const followed: Following = {
    accountId,
    again,
    ended: () => {
      lives += 1;
      oneRoomStore.setState({ one: null, here: false });
      again();
    },
    stop: () => {
      stopped = true;
      if (following === followed) following = null;
    },
  };
  following = followed;
  again();
  return followed;
}

/**
 * Forget what this window holds of an account whose room is gone: what was written there and not sent,
 * on this device or another, the files in the tray, the message being answered and the messages read.
 * The main window does it at a sign-out (`use-sign-out.ts`), and tells no other window.
 */
export function forgetAccount(accountId: string): void {
  draftsStore.getState().clearAccount(accountId);
  accountStatusStore.getState().removeAccount(accountId);
  attachmentsStore.getState().clear();
  composerStore.getState().clear();
  composerStore.getState().clearSelection();
  composerStore.setState({ restoreBody: null, restoreTarget: null });
  timelineStore.getState().clear();
}
