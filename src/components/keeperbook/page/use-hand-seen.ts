import { useEffect, useState } from "react";

const isHand = ({ pointerType }: PointerEvent) => pointerType === "pen" || pointerType === "touch";

/** Whether this device has a pen or takes fingers: its screen says so, or one was there. A plain laptop has neither. */
export function useHandSeen(): boolean {
  const [seen, setSeen] = useState(() => navigator.maxTouchPoints > 0);
  useEffect(() => {
    if (seen) return;
    const look = (event: PointerEvent) => {
      if (isHand(event)) setSeen(true);
    };
    const names = ["pointerdown", "pointermove"] as const;
    for (const name of names) window.addEventListener(name, look, { capture: true, passive: true });
    return () => {
      for (const name of names) window.removeEventListener(name, look, { capture: true });
    };
  }, [seen]);
  return seen;
}
