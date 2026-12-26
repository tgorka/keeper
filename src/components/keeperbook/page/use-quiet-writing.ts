import { useEffect } from "react";
import { onPenNear, penNear } from "@/lib/pen-near";
import { keepQuiet } from "@/lib/quiet";

/** Between two words the pen goes away for a moment: only after this long without it somebody has stopped. */
export const WRITTEN_MS = 1_500;

/** Asks for quiet from the moment a pen comes near the page until the one who writes has stopped. */
export function useQuietWriting(page: HTMLElement | null, writable: boolean): void {
  useEffect(() => {
    if (page === null || !writable) return;
    let letGo: (() => void) | null = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const end = () => {
      letGo?.();
      letGo = null;
    };
    const comes = ({ pointerType }: PointerEvent) => {
      if (pointerType === "pen") letGo ??= keepQuiet();
    };
    const leave = onPenNear(() => {
      clearTimeout(timer);
      if (!penNear()) timer = setTimeout(end, WRITTEN_MS);
    });
    const words = ["pointermove", "pointerdown"] as const;
    for (const word of words) page.addEventListener(word, comes, { passive: true, capture: true });
    return () => {
      for (const word of words) page.removeEventListener(word, comes, { capture: true });
      leave();
      clearTimeout(timer);
      end();
    };
  }, [page, writable]);
}
