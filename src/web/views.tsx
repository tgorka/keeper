/**
 * Web view component id → the view the keeper web extension's page renders (KD/AD-6, MA/AD-9).
 *
 * The page's composition root, as `src/lib/contributions/views.tsx` is the desktop shell's. A view
 * joins it when its contribution declares `web: true` and it reads keeper only through
 * `coreClient()` — never a shell command, a platform port or an agent surface. None does on this
 * base; the river view (J2.2) is the first, and binds itself here when it lands.
 *
 * `src/web/views.test.ts` fails on a `web: true` view of the committed registry that this table
 * does not bind, and on a binding no `web: true` view names.
 */
import type { ComponentType } from "react";

/** Web view component id → its view. */
export const WEB_VIEWS: Readonly<Record<string, ComponentType>> = {};
