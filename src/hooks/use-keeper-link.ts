import { useEffect } from "react";
import { logFailure } from "@/lib/failure";
import { linkListen, listenLinkOpened } from "@/lib/ipc/client";
import { openLinkTarget } from "@/lib/links/open-link";

/**
 * A `keeper://d/…` or `keeper://view/…` link opened keeper (KD/AD-8): the shell resolved it through
 * `link.resolve` and hands the target here, and this navigates to it. It listens first, then says
 * so (`link_listen`), so a link that launched keeper before the webview listened is answered by
 * that call rather than lost.
 */
export function useKeeperLink(): void {
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listenLinkOpened((target) => {
      openLinkTarget(target);
    })
      .then(async (fn) => {
        if (cancelled) {
          fn();
          return;
        }
        unlisten = fn;
        const pending = await linkListen();
        if (pending !== null && !cancelled) {
          openLinkTarget(pending);
        }
      })
      .catch(logFailure("link.listen"));
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}
