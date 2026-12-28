/** What a view on the map does once what stood over it has gone, the search or the list of places. */
import { useEffect, useRef } from "react";

/** Whoever folds that goes on where they were: `focusIn`, unless they have the focus on something they can use. `hidden` while it stands. */
export function useComesBack(hidden: boolean, focusIn: () => void): void {
  const was = useRef(hidden);
  useEffect(() => {
    if (was.current === hidden) return;
    was.current = hidden;
    if (hidden) return;
    // Once the map has given it, and the browser has taken it from what is out of reach.
    const frame = requestAnimationFrame(() => {
      const { activeElement: at, body, documentElement } = document;
      if (at === null || at === body || at === documentElement || at.closest("[inert]") !== null)
        focusIn();
    });
    return () => cancelAnimationFrame(frame);
  }, [hidden, focusIn]);
}
