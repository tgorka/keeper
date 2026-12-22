/** This window's visits as state, over `visits.ts` (epic-journey-places, JP/AD-5). Story 3. */
import type { Visit } from "./visits";

export interface UseVisits {
  back: Visit | null;
  forward: Visit | null;
  /** The person goes somewhere new from `from`: what was ahead is gone. */
  leave(from: Visit): void;
  /** Step back from `from`: the visit to restore, or `null` when there is none. */
  goBack(from: Visit): Visit | null;
  goForward(from: Visit): Visit | null;
}

export function useVisits(): UseVisits {
  return {
    back: null,
    forward: null,
    leave: () => {},
    goBack: () => null,
    goForward: () => null,
  };
}
