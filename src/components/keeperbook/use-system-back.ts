/**
 * Android's Back in Keeperbook (DESIGN-keeperbook.md §8): inside the page first, then to the shelf,
 * then out. The webview turns Back into a step in its history, so Keeperbook keeps one entry of its own
 * there while it is on the screen, and puts it back after each step it took.
 */
import { useEffect } from "react";
import { goToRootView } from "@/lib/go-to-view";
import { keeperbookStore } from "@/lib/stores/keeperbook";

const MARK = "keeperbook";
const marked = (): boolean =>
  (window.history.state as Record<string, unknown> | null)?.[MARK] === true;
const mark = (): void => {
  if (!marked()) window.history.pushState({ [MARK]: true }, "");
};

let shown = 0;

export function useSystemBack(active: boolean): void {
  useEffect(() => {
    if (!active) return;
    shown += 1;
    mark();
    const onBack = () => {
      if (marked()) return;
      if (keeperbookStore.getState().back()) mark();
      else goToRootView();
    };
    window.addEventListener("popstate", onBack);
    return () => {
      shown -= 1;
      window.removeEventListener("popstate", onBack);
      // Left another way: the entry goes too, unless the view is drawn again right away.
      setTimeout(() => {
        if (shown === 0 && marked()) window.history.back();
      }, 0);
    };
  }, [active]);
}
