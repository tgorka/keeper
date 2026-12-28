/**
 * The map while a view of keeper's stands over it (D-123). What leads somewhere on the map asks the room first, as it asks an open
 * file: one door for both, the room's before the file's. The map knows no more of the view than that.
 */
import { type RefObject, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import type { RoomOnRiver } from "@/lib/room/ground";
import type { OpenFileState } from "./open-file/use-open-file";
import type { Walk } from "./places/use-walk";
import { asks } from "./places/visits";
import type { SearchQuestion } from "./search-question";

/** Run `door.leave` while tracking an active room-to-map navigation with a per-call once-guard. */
export function leaveRoomForMap(
  door: RoomOnRiver["door"],
  counter: { current: number } | undefined,
  go: () => void,
  stays?: () => void,
): void {
  let settled = false;
  if (counter !== undefined) counter.current += 1;
  const finish = () => {
    if (settled) return;
    settled = true;
    if (counter !== undefined) counter.current = Math.max(0, counter.current - 1);
  };
  door.leave(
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
  );
}

/** The open file, behind the room: every way off the map's stone goes through both doors, and a key is the room's. */
export function behindRoom(
  file: OpenFileState,
  room: RoomOnRiver | null,
  leavingForMap?: { current: number },
): OpenFileState {
  if (room === null) return file;
  const { door } = room;
  const start = () => {
    let settled = false;
    if (leavingForMap !== undefined) leavingForMap.current += 1;
    return () => {
      if (settled) return;
      settled = true;
      if (leavingForMap !== undefined) {
        leavingForMap.current = Math.max(0, leavingForMap.current - 1);
      }
    };
  };
  return {
    ...file,
    leave: (go, stays) => {
      const finish = start();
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
        const finish = start();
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
 * With the list of places over either (`list`) the first Back is the list's, and nothing under it is asked.
 */
export function walkBehind(
  walk: Walk,
  room: RoomOnRiver | null,
  list: RefObject<() => void> | false = false,
): Walk {
  if (list) return { ...walk, back: room?.title ?? "river", goBack: () => list.current() };
  if (room === null) return walk;
  return {
    ...walk,
    back: walk.back ?? "river",
    goBack: () => {
      if (room.door.within?.()) return;
      if (walk.back !== null) walk.goBack();
      // "Back to river" is what it says, also from the search that is unfolded over the view.
      else room.door.leave();
    },
  };
}

export const useBehindRoom = (
  file: OpenFileState,
  room: RoomOnRiver | null,
  leavingForMap?: { current: number },
): OpenFileState =>
  useMemo(() => behindRoom(file, room, leavingForMap), [file, room, leavingForMap]);

/**
 * What of the map takes the stone from the room: the search while it unfolds over the stones, and for good the answer that somebody
 * asks for meanwhile: another question, or the same one once more (`presses`). What was asked before the room opened, and is only read
 * again, leads nobody out of it. Nor does a pause in what they write in the unfolded bar: the view may have a question of its own before it
 * goes, and that is for whoever pressed Enter or went to the answer, not for the middle of a word. When the view stays, `stays` is told.
 * What it says is whether there is such an answer.
 */
export function useRoomGivesWay(
  room: RoomOnRiver | null,
  unfolded: boolean,
  question: SearchQuestion | null,
  presses: number,
  onLeftForSearch?: () => void,
  stays?: () => void,
): boolean {
  const door = room?.door;
  const asked = question && asks(question);
  useLayoutEffect(() => {
    if (door === undefined || !unfolded) return;
    door.makeWay(true);
    return () => door.makeWay(false);
  }, [door, unfolded]);
  const stood = useRef({ asked, presses });
  const leftRef = useRef(onLeftForSearch);
  leftRef.current = onLeftForSearch;
  const staysRef = useRef(stays);
  staysRef.current = stays;
  if (door === undefined) stood.current = { asked, presses };
  const pressed = presses !== stood.current.presses;
  const anew = asked !== null && (pressed || asked !== stood.current.asked);
  useEffect(() => {
    if (door === undefined || !anew || (unfolded && !pressed)) return;
    stood.current = { asked, presses };
    // Not while React runs its effects: the view is unmounted at once, and what is typed in it kept.
    queueMicrotask(() => door.leave(() => leftRef.current?.(), staysRef.current));
  }, [door, anew, asked, presses, pressed, unfolded]);
  return anew;
}
