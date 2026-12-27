import { type RefObject, useEffect, useRef } from "react";
import { logFailure } from "@/lib/failure";
import { hqStatusSubscribe, hqStatusUnsubscribe, listenHqPairOffer } from "@/lib/ipc/client";
import { hqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { wizardStore } from "@/lib/stores/wizard";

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
    let statusSub: string | null = null;
    let settled = false;
    let settleFirst: ((offer: string | null) => void) | null = null;
    let cancelled = false;

    const unsubscribeStatus = (sid: string | null) => {
      if (sid === null) return;
      if (statusSub === sid) statusSub = null;
      void hqStatusUnsubscribe(sid).catch(logFailure("hq.statusUnsubscribe"));
    };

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
        const first = new Promise<string | null>((resolve) => {
          settleFirst = (offer) => {
            if (settled) return;
            settled = true;
            settleFirst = null;
            resolve(offer);
          };
        });
        const sid = await hqStatusSubscribe((status) => {
          settleFirst?.(status.offer);
        });
        if (cancelled || settled) {
          unsubscribeStatus(sid);
          settleFirst?.(null);
          if (!cancelled) {
            const offer = await first;
            if (offer !== null) ask(offer);
          }
          return;
        }
        statusSub = sid;
        const offer = await first;
        unsubscribeStatus(statusSub);
        if (offer !== null && !cancelled) ask(offer);
      })
      .catch(logFailure("hq.listenPairOffer"));

    return () => {
      cancelled = true;
      unlisten?.();
      settleFirst?.(null);
      unsubscribeStatus(statusSub);
    };
  }, []);
  return asked;
}
