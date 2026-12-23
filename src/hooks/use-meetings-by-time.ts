/**
 * Has the recordings that are new to this device tied to the meeting each fits by time (D-69,
 * E10-REQ-14): when keeper opens and every few minutes, since a recording or its meeting may come from
 * elsewhere. Mounted once, app-wide, and beside the views on purpose: a tie is a change of the graph,
 * and showing a recording changes nothing (E03-REQ-07). It does not wait for the recordings to be read
 * anew either, since the map may ask for that.
 */
import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { tieByTime } from "@/lib/meetings";

/** Rust asks its rule once for each recording, so to ask again costs next to nothing. */
export const ASKED_AGAIN_MS = 5 * 60_000;

export function useMeetingsByTime(): void {
  useEffect(() => {
    let asking = false;
    const ask = async () => {
      // One that brings many documents over a slow line may still be at it.
      if (asking) return;
      asking = true;
      await tieByTime().catch(logFailure("recordings.byTime"));
      asking = false;
    };
    void ask();
    const timer = setInterval(ask, ASKED_AGAIN_MS);
    return () => clearInterval(timer);
  }, []);
}
