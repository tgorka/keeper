import { type RefObject, useEffect, useState } from "react";

/** The least width, in px, that shows a room and a thread side by side. */
export const ROOM_AND_THREAD_MIN_WIDTH = 640;

/** Whether `ref` is too narrow for a thread beside its room. Watched only while one is open. */
export function useTooNarrow(ref: RefObject<HTMLElement | null>, open: boolean): boolean {
  const [narrow, setNarrow] = useState(false);
  useEffect(() => {
    const element = ref.current;
    if (!open || element === null) {
      return;
    }
    const observer = new ResizeObserver(() => {
      setNarrow(element.getBoundingClientRect().width < ROOM_AND_THREAD_MIN_WIDTH);
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref, open]);
  return open && narrow;
}
