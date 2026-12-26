import { useSyncExternalStore } from "react";
import type { PaperTheme } from "@/lib/keeperbook/page-style";

function subscribe(changed: () => void): () => void {
  const observer = new MutationObserver(changed);
  observer.observe(document.documentElement, { attributeFilter: ["class"] });
  return () => observer.disconnect();
}

const read = (): PaperTheme =>
  document.documentElement.classList.contains("dark") ? "dark" : "light";

/** The paper follows keeper's own day and night, never the light on the map. */
export const usePaper = (): PaperTheme => useSyncExternalStore(subscribe, read);
