/**
 * Whether the person can be looking at this window now: it is on screen, and it is the one they use.
 *
 * A message that arrives in a window which is minimised, hidden or behind another has not been read by
 * anybody. A phone shows one app at a time, so there what is on screen is in front; and its page often
 * has no focus until the first touch.
 */
import { useSyncExternalStore } from "react";
import { useIsReducedCapabilityPlatform } from "@/lib/stores/capabilities";

function onChange(changed: () => void): () => void {
  window.addEventListener("focus", changed);
  window.addEventListener("blur", changed);
  document.addEventListener("visibilitychange", changed);
  return () => {
    window.removeEventListener("focus", changed);
    window.removeEventListener("blur", changed);
    document.removeEventListener("visibilitychange", changed);
  };
}

export function useInFront(): boolean {
  const phone = useIsReducedCapabilityPlatform();
  return useSyncExternalStore(
    onChange,
    () => document.visibilityState === "visible" && (phone || document.hasFocus()),
  );
}
