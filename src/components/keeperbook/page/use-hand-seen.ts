import { useEffect, useState } from "react";
import { isPhone } from "@/lib/stores/platform";

/**
 * Whether "Pen only" has a use here: this device has a pen or takes fingers, as its screen says or as one
 * that was there. A plain laptop has neither. A phone's screen takes fingers and mostly nothing else, so
 * there only a pen counts.
 */
export function useHandSeen(): boolean {
  const [phone] = useState(isPhone);
  const [seen, setSeen] = useState(() => !phone && navigator.maxTouchPoints > 0);
  useEffect(() => {
    if (seen) return;
    const look = ({ pointerType }: PointerEvent) => {
      if (pointerType === "pen" || (pointerType === "touch" && !phone)) setSeen(true);
    };
    const names = ["pointerdown", "pointermove"] as const;
    for (const name of names) window.addEventListener(name, look, { capture: true, passive: true });
    return () => {
      for (const name of names) window.removeEventListener(name, look, { capture: true });
    };
  }, [seen, phone]);
  return seen;
}
