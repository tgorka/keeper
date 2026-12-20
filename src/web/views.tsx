/**
 * Web view component id → the view the keeper web extension's page renders (KD/AD-6, MA/AD-9).
 *
 * The page's composition root, as `src/lib/contributions/views.tsx` is the desktop shell's. A view
 * joins it when its contribution declares `web: true` and it reads keeper only through
 * `coreClient()` — never a shell command, a platform port or an agent surface. The graph module's
 * River view (`journey`, J2.2) is the first: the same lazy binding the desktop uses, so its code
 * and art load as their own chunk when the view is opened.
 *
 * A web view that follows a stream must handle `watch.started`'s rejection
 * (`coreClient().watch(…).started.catch(…)`): over the native port a refusal the page decides
 * itself arrives there, not at `onEnd` — the 65th open watch (`RESOURCE_EXHAUSTED`
 * `too_many_watches`) and any `a2ui.*` operation (`REFUSED` `surfaces_refused`). A refusal keeper
 * sends (an unknown operation, a shut door) arrives as the stream's `end`, at `onEnd`.
 *
 * `src/web/views.test.ts` fails on a `web: true` view of the committed registry that this table
 * does not bind, and on a binding no `web: true` view names.
 */
import type { ComponentType } from "react";
import { JourneyView } from "@/lib/contributions/journey-view";

/** Web view component id → its view. */
export const WEB_VIEWS: Readonly<Record<string, ComponentType>> = {
  journey: JourneyView,
};
