/** The session of a page while it is on the screen: opened, followed and closed with it. */
import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { type OpenedPage, openPageSession, PageOpenFailure } from "@/lib/keeperbook/session";
import {
  onOwnerChange,
  onPrincipal,
  onPrincipalMirror,
  principalEpoch,
  principalMirrorStatus,
  principalNow,
  retryPrincipalMirrors,
} from "@/lib/keeperbook/session/principal";
import { OPEN_SENTENCE } from "@/lib/keeperbook/session/sentences";
import type { PageDoc, PageSession, PageSessionState } from "@/lib/keeperbook/types";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { keepSending } from "./keep-sending";

export type PageOpening =
  | { readonly kind: "opening" }
  | { readonly kind: "failed"; readonly sentence: string }
  | { readonly kind: "open"; readonly session: PageSession };

/** Opens the page at `location`; `null` for none. Asked again with `retry`, on credential rotation, and when another account is at work. */
export function usePageSession(
  location: PagePlace | null,
  readOnly = false,
): {
  opening: PageOpening;
  retry: () => void;
} {
  const [opening, setOpening] = useState<PageOpening>({ kind: "opening" });
  const [attempt, setAttempt] = useState(0);
  const { server, domain, entryId, title } = location ?? {};
  const principal = useSyncExternalStore(onPrincipal, principalNow);
  const epoch = useSyncExternalStore(onOwnerChange, principalEpoch);
  const mirrorStatus = useSyncExternalStore(onPrincipalMirror, principalMirrorStatus);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` retries, `epoch` reopens cleanly across credential rotation, and `principal`/`mirrorStatus` track Rust identity mirrors; a new title does not.
  useEffect(() => {
    if (server === undefined || domain === undefined || entryId === undefined) return;
    if (principal === null && mirrorStatus === "pending") {
      setOpening({ kind: "opening" });
      return;
    }
    if (principal === null && mirrorStatus === "failed") {
      setOpening({ kind: "failed", sentence: OPEN_SENTENCE.failed });
      return;
    }
    let live = true;
    let mine: OpenedPage | null = null;
    const close = (session: OpenedPage) =>
      void session.close().catch(logFailure("keeperbook.close"));
    setOpening({ kind: "opening" });
    // A page in a window of its own has no shelf beside it.
    keepSending();
    openPageSession({
      client: coreClient(),
      target: { server, domain },
      entryId,
      title,
      readOnly,
    }).then(
      (session) => {
        if (!live) return close(session);
        mine = session;
        setOpening({ kind: "open", session });
      },
      (error: unknown) => {
        logFailure("keeperbook.open")(error);
        if (!live) return;
        const sentence = error instanceof PageOpenFailure ? error.message : OPEN_SENTENCE.failed;
        setOpening({ kind: "failed", sentence });
      },
    );
    return () => {
      live = false;
      if (mine !== null) close(mine);
    };
  }, [server, domain, entryId, readOnly, principal, epoch, mirrorStatus, attempt]);

  const retry = useCallback(() => {
    retryPrincipalMirrors();
    setAttempt((n) => n + 1);
  }, []);

  return { opening, retry };
}

/** What the session tells, as it changes. */
export const useSessionState = (session: PageSession): PageSessionState =>
  useSyncExternalStore(
    (changed) => session.subscribe(changed),
    () => session.state,
  );

/** What the page shows, as it changes. */
export const usePageDoc = (session: PageSession): PageDoc =>
  useSyncExternalStore(
    (changed) => session.model.subscribe(changed),
    () => session.model.doc,
  );
