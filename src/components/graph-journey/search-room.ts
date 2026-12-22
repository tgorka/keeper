/**
 * What a phone's unfolded search bar takes of the map (epic-journey-search, EXPERIENCE.md › Narrow
 * windows): it stands at the map's foot and unfolds upward, over where the stone that answers would
 * be. How tall it is, its filters say, so it is read from the bar itself, before the frame that shows
 * it, and the answer stands over it ({@link aboveBar}).
 */
import { type RefObject, useLayoutEffect, useState } from "react";

/**
 * From the map's foot to the top of the bar in pixels, 0 while the answer need not clear it (`over`
 * is false). `plane` is any element inside the map.
 */
export function useBarRoom(plane: RefObject<HTMLElement | null>, over: boolean): number {
  const [room, setRoom] = useState(0);
  useLayoutEffect(() => {
    const map = over ? (plane.current?.closest<HTMLElement>(".journey-map") ?? null) : null;
    const bar = map?.querySelector<HTMLElement>(".journey-search") ?? null;
    if (map === null || bar === null) {
      setRoom(0);
      return;
    }
    const read = () =>
      setRoom(
        Math.max(
          0,
          Math.round(map.getBoundingClientRect().bottom - bar.getBoundingClientRect().top),
        ),
      );
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(bar);
    return () => observer.disconnect();
  }, [plane, over]);
  return over ? room : 0;
}
