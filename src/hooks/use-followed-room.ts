/**
 * Follows the room a window without an inbox shows (D-53; Companion E05 S2): its row
 * ({@link oneRoomStore}) and the person's drafts of it on other devices. Rust streams neither on its
 * own, so the row is read again when the room's timeline moves, when the window comes to the front and
 * when Rust says that nothing more is heard of the room (`readRoomAgain`). Its account's connection is followed too, of
 * which Rust streams any number: "Queued" and the offline notice in the chat are said from it.
 */
import { useEffect } from "react";
import { useStore } from "zustand";
import { logFailure } from "@/lib/failure";
import { subscribeConnectionStatus, unsubscribeConnectionStatus } from "@/lib/ipc/client";
import { subscribeRoomDrafts } from "@/lib/ipc/messenger/window";
import type { RoomRef } from "@/lib/people/contract";
import { accountStatusStore } from "@/lib/stores/account-status";
import { draftsStore } from "@/lib/stores/drafts";
import { incognitoStore } from "@/lib/stores/incognito";
import {
  followRoom,
  forgetAccount,
  oneRoomStore,
  readRoomAgain,
  useOneRoom,
} from "@/lib/stores/one-room";
import { timelineStore } from "@/lib/stores/timeline";

/** A burst of messages is one read of the row, this long after its first. */
export const MOVED_MS = 400;
/** How often a room that could not be shown is asked for: its account may only be starting again. */
export const NOT_HERE_MS = 5000;

export function useFollowedRoom(room: RoomRef | null): void {
  const accountId = room?.accountId ?? null;
  const roomId = room?.roomId ?? null;

  useEffect(() => {
    if (accountId === null || roomId === null) return;
    const followed = followRoom({ accountId, roomId });
    let moved: ReturnType<typeof setTimeout> | null = null;
    const unhear = timelineStore.subscribe((now, before) => {
      if (now.items === before.items || moved !== null) return;
      moved = setTimeout(() => {
        moved = null;
        followed.again();
      }, MOVED_MS);
    });
    const retry = setInterval(() => {
      if (oneRoomStore.getState().here !== true) followed.again();
    }, NOT_HERE_MS);
    const onFocus = () => {
      followed.again();
      // Incognito may have been switched in keeper's main window meanwhile.
      incognitoStore.getState().bumpPolicyVersion();
    };
    window.addEventListener("focus", onFocus);
    return () => {
      followed.stop();
      unhear();
      if (moved !== null) clearTimeout(moved);
      clearInterval(retry);
      window.removeEventListener("focus", onFocus);
    };
  }, [accountId, roomId]);

  // After the chat was taken down with its room, whose composer saves as it goes and marks what it saved.
  const gone = useOneRoom((s) => s.here === false);
  useEffect(() => {
    if (accountId !== null && gone) forgetAccount(accountId);
  }, [accountId, gone]);

  // An account that signed out has no connection to follow, and one that came back has another.
  useEffect(() => {
    if (accountId === null || gone) return;
    let left = false;
    let subscription: number | null = null;
    const unfollow = (id: number) =>
      unsubscribeConnectionStatus(accountId, id).catch(logFailure("messages.unfollowStatus"));
    subscribeConnectionStatus(accountId, ({ status }) => {
      if (!left) accountStatusStore.getState().setStatus(accountId, status);
    }).then((id) => {
      if (left) void unfollow(id);
      else subscription = id;
    }, logFailure("messages.followStatus"));
    return () => {
      left = true;
      if (subscription !== null) void unfollow(subscription);
      accountStatusStore.getState().removeAccount(accountId);
    };
  }, [accountId, gone]);

  // The room's drafts end with the view they are asked through, so a new view asks anew.
  const view = useStore(timelineStore, (s) => s.view);
  useEffect(() => {
    if (accountId === null || roomId === null || view === null) return;
    // On a room switch this runs once with the last room's view, which is out of the store by now.
    if (timelineStore.getState().view !== view) return;
    let left = false;
    subscribeRoomDrafts(accountId, roomId, view, (edit) => {
      if (left) return;
      draftsStore.getState().applyRemote(edit.accountId, edit.roomId, edit.body, edit.updatedTs);
    })
      .catch((raw: unknown) => {
        // A view that closed meanwhile is refused, and that is no failure.
        if (!left) logFailure("messages.roomDrafts")(raw);
      })
      // Heard from here on: what happened to the room before that nobody said.
      .then(() => {
        if (!left) readRoomAgain();
      });
    return () => {
      left = true;
    };
  }, [accountId, roomId, view]);
}
