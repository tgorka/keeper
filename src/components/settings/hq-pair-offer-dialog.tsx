/**
 * Standalone confirmation dialog for a scanned pairing QR (`keeper://agents/pair`, E01-REQ-12).
 *
 * Mounted lazily at the app root beside `AccountSetupSheet` so pairing arrives over anything — the
 * River map, a failed River map, a standing room, Settings, the login screen, or first-run setup —
 * without navigating away or depending on the River map.
 *
 * Subscribes to `hqStatusSubscribe` while open so the live server address comes from Rust. While an
 * accept/dismiss call is in flight, Rust's `accept_offer()` takes the offer and publishes
 * `offer: null` before `redeem()` settles; the dialog stays open through that call so a failed
 * redeem surfaces its error in place instead of vanishing silently.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { logFailure } from "@/lib/failure";
import {
  type HqStatusVm,
  hqPairOfferAccept,
  hqPairOfferDismiss,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import { hqPairOfferStore, useHqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { syncErrorMessage } from "@/lib/stores/sync";

export const PAIR_OFFER_TITLE = "Pair this device";
export const PAIR_OFFER_ACCEPT = "Pair this device";
export const PAIR_OFFER_DISMISS = "Not now";
export const PAIR_OFFER_CLOSE = "Close";
export const PAIR_OFFER_UNAVAILABLE = "The pairing request could not be read.";
const PAIR_OFFER_LOADING = "Checking the pairing request…";
const READ_FAILED = "Could not read the agents server's status.";

function failed(scope: string, fallback: string) {
  return (raw: unknown) => {
    logFailure(scope)(raw);
    return syncErrorMessage(raw, fallback);
  };
}

export function HqPairOfferDialog() {
  const open = useHqPairOfferStore((s) => s.open);
  const storeOffer = useHqPairOfferStore((s) => s.offer);
  const [status, setStatus] = useState<HqStatusVm | undefined>(undefined);
  const [lastOffer, setLastOffer] = useState<string | null>(storeOffer);
  const [busy, setBusy] = useState(false);
  const [alert, setAlert] = useState<string | null>(null);
  const [subscribeFailed, setSubscribeFailed] = useState(false);

  const mountedRef = useRef(true);
  const busyRef = useRef(false);
  const alertRef = useRef<string | null>(null);
  busyRef.current = busy;
  alertRef.current = alert;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (storeOffer !== null) {
      setLastOffer(storeOffer);
    }
  }, [storeOffer]);

  useEffect(() => {
    if (!open) {
      setStatus(undefined);
      setLastOffer(null);
      busyRef.current = false;
      setBusy(false);
      alertRef.current = null;
      setAlert(null);
      setSubscribeFailed(false);
      return;
    }
    let cancelled = false;
    let subscription: string | null = null;
    setSubscribeFailed(false);
    void hqStatusSubscribe((next) => {
      if (cancelled) return;
      setSubscribeFailed(false);
      setStatus(next);
      if (next.offer !== null) {
        setLastOffer(next.offer);
        if (alertRef.current !== null) {
          alertRef.current = null;
          setAlert(null);
        }
        return;
      }
      if (!busyRef.current && alertRef.current === null) {
        hqPairOfferStore.getState().close();
      }
    })
      .then((sid) => {
        if (cancelled) void hqStatusUnsubscribe(sid);
        else subscription = sid;
      })
      .catch((raw: unknown) => {
        if (cancelled) return;
        const message = failed("hq.statusSubscribe", READ_FAILED)(raw);
        alertRef.current = message;
        setAlert(message);
        setSubscribeFailed(true);
      });
    return () => {
      cancelled = true;
      if (subscription !== null) void hqStatusUnsubscribe(subscription);
    };
  }, [open]);

  const run = useCallback((scope: string, call: () => Promise<unknown>) => {
    busyRef.current = true;
    setBusy(true);
    alertRef.current = null;
    setAlert(null);
    void call()
      .then(() => {
        busyRef.current = false;
        if (mountedRef.current) setBusy(false);
        hqPairOfferStore.getState().close();
      })
      .catch((raw: unknown) => {
        const message = failed(scope, "That did not work.")(raw);
        busyRef.current = false;
        alertRef.current = message;
        if (mountedRef.current) {
          setAlert(message);
          setBusy(false);
        }
      });
  }, []);

  // Live offer from Rust when subscribed, falling back to the initial offer passed at open.
  const activeOffer = status !== undefined ? status.offer : storeOffer;
  const displayOffer = activeOffer ?? lastOffer;
  // Once Rust has consumed a one-shot offer on a failed accept (`status.offer === null` while not
  // busy), or when subscribing failed with no offer known, only Close applies until a fresh QR arrives.
  const offerConsumed = !busy && status !== undefined && status.offer === null;
  const showCloseOnly = offerConsumed || (subscribeFailed && activeOffer === null);

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (next || busyRef.current) {
          return;
        }
        if (!offerConsumed && activeOffer !== null && !subscribeFailed) {
          run("hq.pairOfferDismiss", hqPairOfferDismiss);
          return;
        }
        hqPairOfferStore.getState().close();
      }}
    >
      <DialogContent showCloseButton={false}>
        <DialogHeader>
          <DialogTitle>{PAIR_OFFER_TITLE}</DialogTitle>
          <DialogDescription className="[overflow-wrap:anywhere]">
            {displayOffer !== null ? (
              <>
                Pair this device with <span className="break-all font-mono">{displayOffer}</span>?
                It will sync your agents&apos; conversations with that server.
              </>
            ) : subscribeFailed ? (
              PAIR_OFFER_UNAVAILABLE
            ) : (
              PAIR_OFFER_LOADING
            )}
          </DialogDescription>
        </DialogHeader>

        {alert !== null && (
          <p role="alert" className="text-destructive text-sm [overflow-wrap:anywhere]">
            {alert}
          </p>
        )}

        <DialogFooter>
          {showCloseOnly ? (
            <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() => hqPairOfferStore.getState().close()}
            >
              {PAIR_OFFER_CLOSE}
            </Button>
          ) : (
            <>
              <Button
                type="button"
                variant="outline"
                disabled={busy}
                onClick={() => run("hq.pairOfferDismiss", hqPairOfferDismiss)}
              >
                {PAIR_OFFER_DISMISS}
              </Button>
              <Button
                type="button"
                disabled={busy || activeOffer === null}
                onClick={() => run("hq.pairOfferAccept", hqPairOfferAccept)}
              >
                {PAIR_OFFER_ACCEPT}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
