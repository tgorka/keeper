/** The session of a page while it is on the screen: opened, followed and closed with it. */
import { useEffect, useState, useSyncExternalStore } from "react";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { type OpenedPage, openPageSession, PageOpenFailure } from "@/lib/keeperbook/session";
import {
  onPrincipal,
  onPrincipalMirror,
  principalNow,
  principalSettled,
} from "@/lib/keeperbook/session/principal";
import { OPEN_SENTENCE } from "@/lib/keeperbook/session/sentences";
import type { PageDoc, PageSession, PageSessionState } from "@/lib/keeperbook/types";
import type { PagePlace } from "@/lib/stores/keeperbook";
import { keepSending } from "./keep-sending";

export type PageOpening =
  | { readonly kind: "opening" }
  | { readonly kind: "failed"; readonly sentence: string }
  | { readonly kind: "open"; readonly session: PageSession };

/** Opens the page at `location`; `null` for none. Asked again with `retry`, and when another account is at work. */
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
  const settled = useSyncExternalStore(onPrincipalMirror, principalSettled);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` opens the same page again, and another `principal` what is theirs; a new title does not.
  useEffect(() => {
    if (server === undefined || domain === undefined || entryId === undefined) return;
    if (!settled && principal === null) {
      setOpening({ kind: "opening" });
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
  }, [server, domain, entryId, readOnly, principal, settled, attempt]);

  return { opening, retry: () => setAttempt((n) => n + 1) };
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
