import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { linkListen, windowShowListen } from "@/lib/ipc/client";
import { agentShowStore } from "@/lib/links/agent-show";
import { openLinkTarget } from "@/lib/links/open-link";

/**
 * A `keeper://d/…` or `keeper://view/…` link opened keeper (KD/AD-8): the shell resolved it through
 * `link.resolve` and sends the target on the channel `link_listen` registers, and this navigates to
 * it. `link_listen` also answers a link that launched keeper before anything listened: that answer
 * is handed to {@link openLinkTarget} even when this mount was cleaned up meanwhile (React's
 * StrictMode mounts twice, and the shell hands a pending target once), and so is a target sent on
 * this mount's channel after its cleanup (the shell sends on it until a later mount's
 * `link_listen` replaces it): the store both land in is the module's, not the mount's.
 *
 * Also listens for `window.show` events (CV/AD-7) on `window_show_listen` into
 * {@link agentShowStore}.
 */
export function useKeeperLink(): void {
  useEffect(() => {
    void linkListen(openLinkTarget)
      .then((pending) => {
        if (pending !== null) {
          openLinkTarget(pending);
        }
      })
      .catch(logFailure("link.listen"));
    void windowShowListen((event) => agentShowStore.getState().receive(event))
      .then((pending) => {
        if (pending !== null) {
          agentShowStore.getState().receive(pending);
        }
      })
      .catch(logFailure("window.show.listen"));
  }, []);
}
