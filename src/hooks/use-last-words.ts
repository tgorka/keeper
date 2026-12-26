import { useEffect } from "react";
import { followEnd } from "@/lib/last-words";

/** Mounted once at the root of each window a person writes in. Outside keeper there is nobody to hear. */
export function useLastWords(): void {
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    return followEnd();
  }, []);
}
