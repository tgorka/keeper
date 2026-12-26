import { useEffect, useState } from "react";
import type { Shelf, ShelfPlace } from "@/lib/keeperbook/shelf";

/** A start and a change of network pass by without a word. */
export const OFFLINE_AFTER_MS = 3_000;

/** Whether the drive's server has been out of reach for a moment: the shelf shows what this device holds. */
export function useOffline(shelf: Shelf, place: ShelfPlace | null): boolean {
  const [offline, setOffline] = useState(false);
  const domain = place?.domain ?? null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the link is the domain's, whichever drive of it is shown
  useEffect(() => {
    setOffline(false);
    if (place === null) return;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const stop = shelf.watchLink?.(place, (connected) => {
      if (connected) {
        if (timer !== null) clearTimeout(timer);
        timer = null;
        setOffline(false);
      } else {
        // Told again and again while it lasts: the first word counts.
        timer ??= setTimeout(() => setOffline(true), OFFLINE_AFTER_MS);
      }
    });
    return () => {
      if (timer !== null) clearTimeout(timer);
      stop?.();
    };
  }, [shelf, domain]);
  return offline;
}
