/**
 * What the open inspector covers of the map (epic-journey-places, JP/AD-4). Its height is its
 * content's: one line of facts on a wide map, two under 960 px, more with the folder's drives or a
 * file's properties, up to 54 % of the map. So it is read from the panel itself, before the frame
 * that shows it, and the flags and the stones stand over where it really begins.
 */
import { type RefObject, useLayoutEffect, useState } from "react";

const PANEL = ".journey-water-inspector";

/**
 * The height in pixels of the inspector over `plane`'s map, 0 when none is open or it stands under
 * the map (`over` is false: a phone). `plane` is any element inside the map.
 */
export function useInspectorHeight(plane: RefObject<HTMLElement | null>, over: boolean): number {
  const [panel, setPanel] = useState<HTMLElement | null>(null);
  const [height, setHeight] = useState(0);
  // The panel is the map's sibling and comes, goes and is another one (a file's, a folder's) without
  // a word to the map: whoever opens it renders the map again, so each render looks.
  useLayoutEffect(() => {
    const shell = over ? plane.current?.closest(".journey-map-shell") : null;
    setPanel(shell?.querySelector<HTMLElement>(PANEL) ?? null);
  });
  useLayoutEffect(() => {
    if (panel === null) {
      setHeight(0);
      return;
    }
    const read = () => setHeight(panel.offsetHeight);
    read();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(panel);
    return () => observer.disconnect();
  }, [panel]);
  return panel === null ? 0 : height;
}
