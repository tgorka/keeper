/**
 * Has the recordings that are new to this device tied to the meeting each fits by time (D-69,
 * E10-REQ-14): shortly after keeper opens (or right away when Recordings is on screen) and every few
 * minutes, since a recording or its meeting may come from elsewhere. Mounted once, app-wide, and beside
 * the views on purpose: a tie is a change of the graph, and showing a recording changes nothing
 * (E03-REQ-07). It does not wait for the recordings to be read anew either, since the map may ask for
 * that.
 */
import { useEffect, useRef } from "react";
import { logFailure } from "@/lib/failure";
import { tieByTime } from "@/lib/meetings";
import { primaryViewStore } from "@/lib/stores/primary-view";

/** Rust asks its rule once for each recording, so to ask again costs next to nothing. */
export const ASKED_AGAIN_MS = 5 * 60_000;
/** Defer the initial tie-by-time query off the critical boot window unless viewing Recordings. */
export const INITIAL_ASK_DELAY_MS = 3_500;

export function useMeetingsByTime(): void {
  const askNowRef = useRef<(() => void) | null>(null);
  useEffect(() => {
    let asking = false;
    let initialAsked = false;
    let initialTimer: ReturnType<typeof setTimeout> | null = null;
    const ask = async () => {
      initialAsked = true;
      if (initialTimer !== null) {
        clearTimeout(initialTimer);
        initialTimer = null;
      }
      // One that brings many documents over a slow line may still be at it.
      if (asking) return;
      asking = true;
      await tieByTime().catch(logFailure("recordings.byTime"));
      asking = false;
    };
    askNowRef.current = () => {
      if (!initialAsked) {
        void ask();
      }
    };
    if (primaryViewStore.getState().view === "recordings") {
      void ask();
    } else {
      initialTimer = setTimeout(() => {
        initialTimer = null;
        void ask();
      }, INITIAL_ASK_DELAY_MS);
    }
    const unsubscribeView = primaryViewStore.subscribe((state) => {
      if (!initialAsked && state.view === "recordings") {
        void ask();
      }
    });
    const timer = setInterval(ask, ASKED_AGAIN_MS);
    return () => {
      askNowRef.current = null;
      unsubscribeView();
      if (initialTimer !== null) {
        clearTimeout(initialTimer);
      }
      clearInterval(timer);
    };
  }, []);
}
