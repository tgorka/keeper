/**
 * The one subscription to this device's home, mounted by the shell.
 *
 * Every streamed `HomeVm` is mirrored into {@link homeStore}; the Home view and
 * the hidden views are projections of it. On cleanup the stream is torn down
 * and the store cleared, and a late snapshot after it changes nothing. A
 * stream that cannot be opened is logged once and leaves keeper without a Home.
 */
import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { homeSubscribe, homeUnsubscribe } from "@/lib/ipc/client";
import { homeStore } from "@/lib/stores/home";

export function useHomeSubscription(): void {
  useEffect(() => {
    let cancelled = false;
    let subscriptionId: string | null = null;
    const stop = (id: string) => {
      homeUnsubscribe(id).catch(logFailure("home.unsubscribe"));
    };

    homeSubscribe((vm) => {
      if (!cancelled) {
        homeStore.getState().applyHome(vm);
      }
    }).then(
      (id) => {
        if (cancelled) {
          stop(id);
          return;
        }
        subscriptionId = id;
      },
      (raw: unknown) => {
        if (cancelled) {
          return;
        }
        logFailure("home.subscribe")(raw);
      },
    );

    return () => {
      cancelled = true;
      if (subscriptionId !== null) {
        stop(subscriptionId);
      }
      homeStore.getState().reset();
    };
  }, []);
}
