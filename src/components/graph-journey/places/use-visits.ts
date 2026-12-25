/**
 * This window's visits as state, over `visits.ts` (epic-journey-places, JP/AD-5). In memory: a
 * window opened anew has been nowhere.
 *
 * Every action takes `from`, the visit captured from what is on screen when the person acts. The map
 * reads a frame before it shows it, so a second press may still find the old stone there. Two quick
 * steps are two: the second goes on from where the first was going. Back before a new stone came
 * takes that going back. A stone pressed before a step landed is left from the stone they saw.
 */
import { useMemo, useRef, useState } from "react";
import {
  drop,
  leave,
  NO_VISITS,
  sameStone,
  sameVisit,
  stepTo,
  type Visit,
  type Visits,
  type Way,
} from "./visits";

export interface UseVisits {
  back: Visit | null;
  forward: Visit | null;
  /** The person goes somewhere new from `from`: what was ahead is gone. */
  leave(from: Visit): void;
  /**
   * Step back from `from`, or straight to `chosen` of the visits that way: the visit to restore, or
   * `null` when there is none, or the chosen one is not there any more.
   */
  goBack(from: Visit, chosen?: Visit): Visit | null;
  goForward(from: Visit, chosen?: Visit): Visit | null;
  /**
   * `gone`, which a step just answered, turned out not to be there: the next visit the same way, or
   * `null` when none is left and the person stays where they are.
   */
  passOver(gone: Visit): Visit | null;
  /** Forget the visits to what the person deleted; they now stand `here`. */
  drop(gone: (visit: Visit) => boolean, here: Visit): void;
  /** Everything behind and ahead, to go on with when the map is mounted again. */
  all(): Visits;
  /** The drives are other ones: nothing that was visited is known here. */
  clear(): void;
}

/** Where the map is going, until it lands. */
interface Walk {
  /** What the person sees meanwhile. */
  screen: Visit;
  /** The visits as they were before it: what stands when it never lands. */
  before: Visits;
  /** The last step of it, or `null` when it goes somewhere new. */
  step: { from: Visit; over: Visits; way: Way; to: Visit } | null;
}

/** `walk`, unless `from`, what is on screen now, says it has landed. */
function onItsWay(walk: Walk | null, from: Visit): Walk | null {
  if (walk === null) return null;
  const { screen, step: taken } = walk;
  const waiting =
    taken === null
      ? sameVisit(screen, from)
      : sameStone(screen, from) && !sameStone(screen, taken.to);
  return waiting ? walk : null;
}

export function useVisits(from: Visits = NO_VISITS): UseVisits {
  const [visits, show] = useState<Visits>(from);
  // What the actions read and write: two in one tick never see the visits of an old render.
  const now = useRef<{ visits: Visits; walk: Walk | null }>({ visits, walk: null });

  const actions = useMemo(() => {
    const set = (next: Visits, walk: Walk | null) => {
      now.current = { visits: next, walk };
      show(next);
    };
    const go = (way: Way, screen: Visit, chosen?: Visit): Visit | null => {
      const { visits, walk } = now.current;
      const going = onItsWay(walk, screen);
      const unseen = going !== null && going.step === null && way === "back";
      if (unseen && chosen === undefined) {
        // The new stone has not come: Back is the one they are still looking at.
        set(going.before, null);
        return going.screen;
      }
      const from = going?.step?.to ?? screen;
      const over = unseen ? going.before : visits;
      const at = chosen === undefined ? over[way].length : over[way].indexOf(chosen);
      if (at < 0) return null;
      const { visits: next, to } = stepTo(over, from, way, at);
      if (to === null) set(next, going);
      else set(next, { screen, before: going?.before ?? over, step: { from, over, way, to } });
      return to;
    };
    return {
      leave: (from: Visit) => {
        const before = onItsWay(now.current.walk, from)?.before ?? now.current.visits;
        set(leave(before, from), { screen: from, before, step: null });
      },
      goBack: (from: Visit, chosen?: Visit) => go("back", from, chosen),
      goForward: (from: Visit, chosen?: Visit) => go("forward", from, chosen),
      passOver: (gone: Visit): Visit | null => {
        const { walk } = now.current;
        // A later step overtook it: that one says where the map goes.
        if (walk === null || walk.step === null || !sameVisit(walk.step.to, gone)) return null;
        const { from, way } = walk.step;
        const isGone = (visit: Visit) => sameStone(visit, gone);
        const before = drop(walk.before, isGone);
        const over = drop(walk.step.over, isGone);
        // Farther than the gone one: what lies nearer was passed by on purpose.
        const line = walk.step.over[way];
        const at = line.indexOf(walk.step.to);
        const farther = { back: at < 0 ? line : line.slice(0, at), forward: [] };
        const { visits: next, to } = stepTo(over, from, way, drop(farther, isGone).back.length - 1);
        if (to !== null) {
          set(next, { ...walk, before, step: { from, over, way, to } });
          return to;
        }
        if (from === walk.screen) {
          set(next, null);
          return null;
        }
        // Nothing further, but the quick step before this one had not landed either: go there.
        const first = { from: walk.screen, over: before, way, to: from };
        set(next, { ...walk, before, step: first });
        return from;
      },
      drop: (gone: (visit: Visit) => boolean, here: Visit) =>
        set(drop(now.current.visits, gone, here), null),
      all: () => now.current.visits,
      clear: () => set(NO_VISITS, null),
    };
  }, []);

  return useMemo(
    () => ({
      back: visits.back[visits.back.length - 1] ?? null,
      forward: visits.forward[visits.forward.length - 1] ?? null,
      ...actions,
    }),
    [visits, actions],
  );
}
