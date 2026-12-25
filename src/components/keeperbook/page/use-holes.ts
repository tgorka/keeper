import { useContext, useLayoutEffect, useState } from "react";
import type { WetInkRect } from "@/lib/keeperbook/wet-ink";
import { WetInkContext } from "../canvas/wet-ink-context";

const NONE: readonly WetInkRect[] = [];

/** Where the bars and menus stand, for a native ink layer that lies over all of them. */
export function useHoles(hidden: boolean, looks: readonly unknown[]): readonly WetInkRect[] {
  const native = useContext(WetInkContext);
  const [holes, setHoles] = useState(NONE);
  useLayoutEffect(() => {
    if (native === null) return;
    const measure = () => {
      const next: WetInkRect[] = [];
      // Bars that are out of the way let the pen write where they were; a fault's buttons stay.
      const bars = hidden ? "[data-keeperbook-stays]" : "[data-keeperbook-chrome]";
      for (const bar of document.querySelectorAll(bars)) {
        const { x, y, width, height } = bar.getBoundingClientRect();
        if (width > 0 && height > 0) next.push({ x, y, width, height });
      }
      setHoles((before) => (JSON.stringify(before) === JSON.stringify(next) ? before : next));
    };
    measure();
    // A menu finds its place one frame after it opens.
    const frame = requestAnimationFrame(measure);
    return () => cancelAnimationFrame(frame);
  }, [native, hidden, ...looks]);
  return holes;
}
