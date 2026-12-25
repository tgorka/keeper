import { useEffect, useRef, useState } from "react";
import type { SaveLabel } from "./save-state";

/** What takes less long is not told (design §7): a lamp that changes at every stroke says nothing. */
export const CALM_MS = 400;

/**
 * The lamp's face: it keeps its last word until a save takes longer than {@link CALM_MS}. For the eye alone; whoever leaves
 * the page asks the session itself (`use-leaving.ts`).
 */
export function useCalmLabel(label: SaveLabel): SaveLabel {
  const shown = useRef(label);
  const [, redraw] = useState(0);
  const working = label.lamp === "working";
  const late = useRef(false);
  useEffect(() => {
    if (!working) return;
    const timer = setTimeout(() => {
      late.current = true;
      redraw((count) => count + 1);
    }, CALM_MS);
    return () => {
      clearTimeout(timer);
      late.current = false;
    };
  }, [working]);
  if (!working || late.current) shown.current = label;
  return shown.current;
}
