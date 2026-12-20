import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { linkListen } from "@/lib/ipc/client";
import { openLinkTarget } from "@/lib/links/open-link";

/**
 * A `keeper://d/…` or `keeper://view/…` link opened keeper (KD/AD-8): the shell resolved it through
 * `link.resolve` and sends the target on the channel `link_listen` registers, and this navigates to
 * it. `link_listen` also answers a link that launched keeper before anything listened: that answer
 * is handed to {@link openLinkTarget} even when this mount was cleaned up meanwhile (React's
 * StrictMode mounts twice, and the shell hands a pending target once), since the store it lands in
 * is the module's, not the mount's. A later mount's channel replaces this one in the shell.
 */
export function useKeeperLink(): void {
  useEffect(() => {
    let cancelled = false;
    void linkListen((target) => {
      if (!cancelled) {
        openLinkTarget(target);
      }
    })
      .then((pending) => {
        if (pending !== null) {
          openLinkTarget(pending);
        }
      })
      .catch(logFailure("link.listen"));
    return () => {
      cancelled = true;
    };
  }, []);
}
