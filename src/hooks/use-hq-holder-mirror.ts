/**
 * Keep the HQ holder mirror (`hqHolderStore`) live from Rust's `hq_status_subscribe`
 * so Keeperbook journal ownership follows the paired HQ actor rather than a fixed
 * device constant. Standalone windows (`JourneyWindow`) use `usePrincipalMirrors`
 * to mirror both `accountStore` and `hqHolderStore` read-only without duplicating
 * sync or deep-link listeners.
 */
import { useEffect } from "react";
import { useStore } from "zustand";
import { logFailure } from "@/lib/failure";
import {
  accountSubscribe,
  accountUnsubscribe,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
} from "@/lib/ipc/client";
import { accountStore } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";

export function useHqHolderMirror(): void {
  const retryNonce = useStore(hqHolderStore, (state) => state.retryNonce);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `retryNonce` restarts a failed subscription on explicit retry.
  useEffect(() => {
    let cancelled = false;
    let subscriptionId: string | null = null;
    const { setHolder, markFailed } = hqHolderStore.getState();

    void (async () => {
      try {
        const id = await hqStatusSubscribe((status) => {
          setHolder(status.holder);
        });
        if (cancelled) {
          void hqStatusUnsubscribe(id).catch(logFailure("hq.holderUnsubscribe"));
        } else {
          subscriptionId = id;
        }
      } catch (error) {
        logFailure("hq.holderSubscribe")(error);
        if (!cancelled) {
          markFailed();
        }
      }
    })();

    return () => {
      cancelled = true;
      if (subscriptionId !== null) {
        void hqStatusUnsubscribe(subscriptionId).catch(logFailure("hq.holderUnsubscribe"));
      }
    };
  }, [retryNonce]);
}

/** Read-only account + HQ holder mirrors for secondary windows without App root. */
export function usePrincipalMirrors(): void {
  useHqHolderMirror();
  const retryNonce = useStore(accountStore, (state) => state.mirrorRetryNonce);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `retryNonce` restarts a failed subscription on explicit retry.
  useEffect(() => {
    let cancelled = false;
    let subscriptionId: string | null = null;
    const { setVm, markMirrorFailed } = accountStore.getState();

    void (async () => {
      try {
        const id = await accountSubscribe(setVm);
        if (cancelled) {
          void accountUnsubscribe(id).catch(logFailure("account.unsubscribe"));
        } else {
          subscriptionId = id;
        }
      } catch (error) {
        logFailure("account.subscribe")(error);
        if (!cancelled) {
          markMirrorFailed();
        }
      }
    })();

    return () => {
      cancelled = true;
      if (subscriptionId !== null) {
        void accountUnsubscribe(subscriptionId).catch(logFailure("account.unsubscribe"));
      }
    };
  }, [retryNonce]);
}
