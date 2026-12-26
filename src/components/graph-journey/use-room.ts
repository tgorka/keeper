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
export function behindRoom(file: OpenFileState, room: RoomOnRiver | null): OpenFileState {
  if (room === null) return file;
  const { door } = room;
  return {
    ...file,
    leave: (go, stays) => door.leave(() => file.leave(go, stays), stays),
    first:
      (go, unless) =>
      (...to) =>
        door.leave(() => (unless?.(...to) ? go(...to) : file.leave(() => go(...to)))),
    owns: door.owns,
  };
}

/** Back leads off the room, to the map as it stands, and Forward off it and on. */
export function walkBehind(walk: Walk, room: RoomOnRiver | null): Walk {
  if (room === null) return walk;
  const { leave } = room.door;
  return {
    ...walk,
    back: "river",
    goBack: room.door.back,
    goForward: () => leave(walk.goForward),
    goStraight: (way, chosen) => leave(() => walk.goStraight(way, chosen)),
  };
}

export const useBehindRoom = (file: OpenFileState, room: RoomOnRiver | null): OpenFileState =>
  useMemo(() => behindRoom(file, room), [file, room]);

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
