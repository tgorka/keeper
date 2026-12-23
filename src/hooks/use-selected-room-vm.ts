/**
 * Selected-room view-model lookup (Story 4.6).
 *
 * The conversation header needs the selected room's full {@link InboxRoomVm} (for
 * its avatar + Network badge + display name), but the selection is only a
 * `{ accountId, roomId }` pair in {@link roomsStore}. This hook subscribes the four
 * window stores (Inbox / Pins / Favorites / Archive) — which stream full
 * windows today — plus the selection, and returns the matching row from whichever
 * window it currently lives in, or `null` when the selection is unset or the room is
 * not in any window (a future true-windowing or filter-hidden case). The header then
 * degrades gracefully to the account-initial chip alone.
 *
 * The messages window holds no inbox (D-52): there the four are empty, and the row is
 * the one it asked for ({@link oneRoomStore}).
 */
import { useMemo } from "react";
import type { InboxRoomVm } from "@/lib/ipc/client";
import { useArchiveRoomsStore } from "@/lib/stores/archive-rooms";
import { useFavoritesRoomsStore } from "@/lib/stores/favorites-rooms";
import { useOneRoom } from "@/lib/stores/one-room";
import { usePinsRoomsStore } from "@/lib/stores/pins-rooms";
import { useRoomsStore } from "@/lib/stores/rooms";

/**
 * Resolve the selected conversation's {@link InboxRoomVm} across the window
 * stores, or `null` when none is selected or the room is not currently in any
 * streamed window. Never re-derives or re-sorts — a pure lookup by the
 * `{ accountId, roomId }` selection.
 */
export function useSelectedRoomVm(): InboxRoomVm | null {
  const selected = useRoomsStore((s) => s.selected);
  const inboxRooms = useRoomsStore((s) => s.rooms);
  const pinsRooms = usePinsRoomsStore((s) => s.rooms);
  const favoritesRooms = useFavoritesRoomsStore((s) => s.rooms);
  const archiveRooms = useArchiveRoomsStore((s) => s.rooms);
  const one = useOneRoom((s) => s.one);

  // Window precedence (inbox → pins → favorites → archive, first match wins) is an
  // intentional, harmless tie-break for the rare transient where a room appears in
  // two windows at once — the same VM either way, so the order only decides which
  // identical row we return.
  return useMemo(() => {
    if (selected === null) {
      return null;
    }
    const match = (room: InboxRoomVm): boolean =>
      room.accountId === selected.accountId && room.roomId === selected.roomId;
    return (
      inboxRooms.find(match) ??
      pinsRooms.find(match) ??
      favoritesRooms.find(match) ??
      archiveRooms.find(match) ??
      (one !== null && match(one.room) ? one.room : null)
    );
  }, [selected, inboxRooms, pinsRooms, favoritesRooms, archiveRooms, one]);
}
