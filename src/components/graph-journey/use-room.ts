/**
 * The map while a view of keeper's stands over it (D-123). What leads somewhere on the map asks the room first, as it asks an open
 * file: one door for both, the room's before the file's. The map knows no more of the view than that.
 */
import { useEffect, useLayoutEffect, useMemo, useRef } from "react";
import type { RoomOnRiver } from "@/lib/room/ground";
import type { OpenFileState } from "./open-file/use-open-file";
import type { Walk } from "./places/use-walk";
import { asks } from "./places/visits";
import type { SearchQuestion } from "./search-question";

const stay = () => {};

/** The open file, behind the room: every way off the map's stone goes through both doors, and a key is the room's. */
export function behindRoom(
  file: OpenFileState,
  room: RoomOnRiver | null,
  leavingForMap?: { current: boolean },
): OpenFileState {
  if (room === null) return file;
  const { door } = room;
  const finish = () => {
    if (leavingForMap !== undefined) leavingForMap.current = false;
  };
  return {
    ...file,
    leave: (go, stays) => {
      if (leavingForMap !== undefined) leavingForMap.current = true;
      door.leave(
        () =>
          file.leave(
            () => {
              try {
                go();
              } finally {
                finish();
              }
            },
            () => {
              finish();
              stays?.();
            },
          ),
        () => {
          finish();
          stays?.();
        },
      );
    },
    first:
      (go, unless) =>
      (...to) => {
        if (leavingForMap !== undefined) leavingForMap.current = true;
        door.leave(() => {
          const run = () => {
            try {
              go(...to);
            } finally {
              finish();
            }
          };
          if (unless?.(...to)) run();
          else file.leave(run, finish);
        }, finish);
      },
    owns: door.owns,
  };
}

/**
 * Back and Forward while a room stands over the river (D-123): Back asks `room.within` first and
 * then steps to the real previous visit (falling back to leaving the room when history is empty).
 * Forward and `goStraight` run through `useWalk`'s room leave guard before mutating history.
 */
export function walkBehind(walk: Walk, room: RoomOnRiver | null): Walk {
  if (room === null) return walk;
  return {
    ...walk,
    back: walk.back ?? "river",
    goBack: () => {
      if (room.door.within?.()) return;
      if (walk.back !== null) walk.goBack();
      else room.door.back();
    },
  };
}

export const useBehindRoom = (
  file: OpenFileState,
  room: RoomOnRiver | null,
  leavingForMap?: { current: boolean },
): OpenFileState =>
  useMemo(() => behindRoom(file, room, leavingForMap), [file, room, leavingForMap]);

/**
 * What of the map takes the stone from the room: the search while it unfolds over the stones, and for good the answer that somebody
 * asks for meanwhile: another question, or the same one once more (`presses`). What was asked before the room opened, and is only read
 * again, leads nobody out of it.
 */
export function useRoomGivesWay(
  room: RoomOnRiver | null,
  unfolded: boolean,
  question: SearchQuestion | null,
  presses: number,
): void {
  const door = room?.door;
  const asked = question && asks(question);
  useLayoutEffect(() => {
    if (door === undefined || !unfolded) return;
    door.makeWay(true);
    return () => door.makeWay(false);
  }, [door, unfolded]);
  const stood = useRef({ asked, presses });
  if (door === undefined) stood.current = { asked, presses };
  useEffect(() => {
    if (door === undefined || asked === null) return;
    if (asked === stood.current.asked && presses === stood.current.presses) return;
    stood.current = { asked, presses };
    // Not while React runs its effects: the view is unmounted at once, and what is typed in it kept.
    queueMicrotask(() => door.leave(stay));
  }, [door, asked, presses]);
}
