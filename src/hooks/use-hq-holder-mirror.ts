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

let activeHolderGen = 0;
let activeSecondaryAccountGen = 0;

export function useHqHolderMirror(): void {
  const retryNonce = useStore(hqHolderStore, (state) => state.retryNonce);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `retryNonce` restarts a failed subscription on explicit retry.
  useEffect(() => {
    const gen = ++activeHolderGen;
    let cancelled = false;
    let subscriptionId: string | null = null;
    const { setHolder, markFailed } = hqHolderStore.getState();

    void (async () => {
      try {
        const id = await hqStatusSubscribe((status) => {
          if (cancelled || gen !== activeHolderGen) return;
          setHolder(status.holder);
        });
        if (cancelled || gen !== activeHolderGen) {
          void hqStatusUnsubscribe(id).catch(logFailure("hq.holderUnsubscribe"));
        } else {
          subscriptionId = id;
        }
      } catch (error) {
        logFailure("hq.holderSubscribe")(error);
        if (!cancelled && gen === activeHolderGen) {
          markFailed();
        }
      }
    })();

    return () => {
      cancelled = true;
      if (gen === activeHolderGen) {
        activeHolderGen += 1;
        hqHolderStore.getState().setHolder(undefined);
      }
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
    const gen = ++activeSecondaryAccountGen;
    let cancelled = false;
    let subscriptionId: string | null = null;
    const { setSubscribedVm, markMirrorFailed } = accountStore.getState();

    void (async () => {
      try {
        const id = await accountSubscribe((vm) => {
          if (cancelled || gen !== activeSecondaryAccountGen) return;
          setSubscribedVm(vm);
        });
        if (cancelled || gen !== activeSecondaryAccountGen) {
          void accountUnsubscribe(id).catch(logFailure("account.unsubscribe"));
        } else {
          subscriptionId = id;
        }
      } catch (error) {
        logFailure("account.subscribe")(error);
        if (!cancelled && gen === activeSecondaryAccountGen) {
          markMirrorFailed();
        }
      }
    })();

    return () => {
      cancelled = true;
      if (gen === activeSecondaryAccountGen) {
        activeSecondaryAccountGen += 1;
        accountStore.getState().invalidateMirror();
      }
      if (subscriptionId !== null) {
        void accountUnsubscribe(subscriptionId).catch(logFailure("account.unsubscribe"));
      }
    };
  }, [retryNonce]);
}
