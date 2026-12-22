/**
 * The one subscription to this device's home, mounted by `App`, which holds the
 * splash until the home is settled.
 *
 * Every streamed `HomeVm` is mirrored into {@link homeStore}; the Home view and
 * the hidden views are projections of it. On cleanup the stream is torn down
 * and the store cleared, and a late snapshot after it changes nothing. A
 * stream that cannot be opened is logged once and leaves keeper without a Home.
 *
 * Rust sends nothing until it knows what is hidden, so the wait has a bound, as
 * the setup answer's has (`App.tsx`): past it keeper opens without the home,
 * and one that comes later still applies.
 */
import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { homeSubscribe, homeUnsubscribe } from "@/lib/ipc/client";
import { homeStore } from "@/lib/stores/home";

/** How long keeper waits for the first home before it opens without one. */
export const HOME_ANSWER_DEADLINE_MS = 3_000;

export function useHomeSubscription(): void {
  useEffect(() => {
    let cancelled = false;
    let subscriptionId: string | null = null;
    const stop = (id: string) => {
      homeUnsubscribe(id).catch(logFailure("home.unsubscribe"));
    };

    const deadline = window.setTimeout(
      () => homeStore.getState().settle(),
      HOME_ANSWER_DEADLINE_MS,
    );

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
        homeStore.getState().settle();
      },
    );

    return () => {
      cancelled = true;
      window.clearTimeout(deadline);
      if (subscriptionId !== null) {
        stop(subscriptionId);
      }
      homeStore.getState().reset();
    };
  }, []);
}
