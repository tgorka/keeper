import { type RefObject, useLayoutEffect, useState } from "react";

/** The least width, in px, that shows a room and a thread side by side. */
export const ROOM_AND_THREAD_MIN_WIDTH = 640;

/**
 * Whether `ref` is too narrow for a thread beside its room. Watched only while one is open, and
 * measured before the first frame that shows it: a room nobody can see must not count as read.
 */
export function useTooNarrow(ref: RefObject<HTMLElement | null>, open: boolean): boolean {
  const [narrow, setNarrow] = useState(false);
  useLayoutEffect(() => {
    const element = ref.current;
    if (!open || element === null) {
      return;
    }
    const measure = () => {
      const { width } = element.getBoundingClientRect();
      setNarrow(width > 0 && width < ROOM_AND_THREAD_MIN_WIDTH);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref, open]);
  return open && narrow;
}
