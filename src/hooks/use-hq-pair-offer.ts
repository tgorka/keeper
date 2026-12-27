import { type RefObject, useEffect, useRef } from "react";
import { logFailure } from "@/lib/failure";
import { hqStatusSubscribe, hqStatusUnsubscribe, listenHqPairOffer } from "@/lib/ipc/client";
import { hqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { wizardStore } from "@/lib/stores/wizard";

/** The waiting pairing offer's server address, if one arrived before anything listened. */
async function waitingOffer(): Promise<string | null> {
  let answer: (offer: string | null) => void = () => {};
  const first = new Promise<string | null>((resolve) => {
    answer = resolve;
  });
  const id = await hqStatusSubscribe((status) => answer(status.offer));
  const offer = await first;
  await hqStatusUnsubscribe(id);
  return offer;
}

/**
 * A scanned pairing QR opened keeper (`keeper://agents/pair`, E01-REQ-12): Rust checked and kept
 * the link, and the root `HqPairOfferDialog` asks the person to confirm it over whatever screen is
 * open, without switching `primaryView` to Settings.
 *
 * The first-run setup would lie in front of it, so it steps aside for this session and is
 * back at the next start if nothing was paired. Not while bridges are being connected.
 *
 * Answers whether it asked, for a setup that has not begun yet.
 */
export function useHqPairOffer(): RefObject<boolean> {
  const asked = useRef(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const ask = (offer?: string | null) => {
      asked.current = true;
      hqPairOfferStore.getState().openOffer(offer);
      const { active, step, finish } = wizardStore.getState();
      if (active && step !== "discovery") finish();
    };
    void listenHqPairOffer(() => ask())
      .then(async (fn) => {
        if (cancelled) {
          fn();
          return;
        }
        unlisten = fn;
        const offer = await waitingOffer();
        if (offer !== null && !cancelled) ask(offer);
      })
      .catch(logFailure("hq.listenPairOffer"));
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
  return asked;
}
