/**
 * The `a2ui` panel kind (A2UI/AD-13, E03.1b): one agent-drawn surface in the panel strip.
 *
 * The a2ui module's contribution, bound through `src/lib/contributions/panels.tsx`. The chrome is
 * keeper's and sits outside the surface (REQ-06): the panel's own row names it (the surface's title,
 * else its id), marks it "Agent surface", and carries Dismiss, then the strip's fold and close. The
 * content below is the renderer, reached only through `A2uiLazySurface`'s `React.lazy`, so nothing
 * here pulls `@a2ui/*` or `lit` into keeper's first chunks (REQ-09, `check:a2ui-chunks`).
 *
 * A `keeper:graph/v1` surface here (no slot, or one no view of keeper's hosts) draws its references
 * under keeper's resolver without a focus: text with the node's own title, kind and path, read under
 * the wire's reach (E03-REQ-03); nothing here moves a journey.
 *
 * Close (×) only closes the panel; the mirror keeps the surface. Dismiss is the person's dismissal
 * through `a2ui.surface_delete`, and only it deletes the surface (REQ-07, REQ-08).
 */
import { type ReactNode, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { A2uiLazySurface, A2uiOriginLine } from "@/components/a2ui/lazy-surface";
import { NodeRefContext } from "@/components/a2ui/node-ref-context";
import { nodeRefResolver } from "@/components/a2ui/node-ref-resolver";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { PaneHeader } from "@/components/layout/pane-header";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { type CoreClient, coreClient } from "@/lib/core";
import type { PanelTargetVm } from "@/lib/ipc/client";
import { PANEL_RESOLVING_SENTENCE, type PanelKindBinding, PanelReason } from "@/lib/panel-kinds";
import { a2uiApp, dismissA2uiSurface } from "@/lib/stores/a2ui-app";
import { readWireReach, wireReachStore } from "@/lib/stores/wire-reach";
import { cn } from "@/lib/utils";

/** The source badge every agent surface's row carries. */
export const A2UI_SOURCE_BADGE = "Agent surface";

/** Dismiss's visible word and its accessible name, which starts with it (WCAG 2.5.3). */
export const A2UI_DISMISS_LABEL = "Dismiss";
export const A2UI_DISMISS_NAME = "Dismiss surface";

/** What a restored panel says when the surfaces subscription failed: no opening will come. */
export const A2UI_UNAVAILABLE_SENTENCE = "Agent surfaces are not available right now.";

/** An `a2ui` panel's answers: which surface, and its title once the mirror holds one. */
export interface A2uiResolution {
  readonly surfaceId: string;
  readonly title: string | null;
}

function surfaceOf(target: PanelTargetVm | null): string | null {
  return target?.kind === "a2ui" ? target.surfaceId : null;
}

/** The panel's name: the surface's title, else (none, or empty) its id. */
function nameOf(title: string | null | undefined, surfaceId: string): string {
  return title === null || title === undefined || title === "" ? surfaceId : title;
}

function A2uiPanelBody({
  surfaceId,
  name,
  frame,
}: {
  surfaceId: string;
  name: string;
  frame: ReactNode;
}) {
  const mirror = a2uiApp();
  // A restored panel before the mirror's opening has arrived: the surface may still be there, so
  // say "Reading…" rather than that it is gone; if the subscription failed, no opening will come,
  // so say that instead.
  const waiting = useStore(mirror.store, (state) =>
    state.opened || state.surfaces[surfaceId] !== undefined
      ? null
      : state.subscribeFailed
        ? A2UI_UNAVAILABLE_SENTENCE
        : PANEL_RESOLVING_SENTENCE,
  );
  // References resolve under the wire's reach as it stands, on any server; a change of the wire's
  // settings rebuilds the resolver, dropping what it read. The core client is made on first use.
  const reachGeneration = useStore(wireReachStore, (state) => state.generation);
  // biome-ignore lint/correctness/useExhaustiveDependencies: the generation keys the resolver's reads
  const resolver = useMemo(
    () =>
      nodeRefResolver({
        client: { call: ((...args) => coreClient().call(...args)) as CoreClient["call"] },
        reach: readWireReach,
      }),
    [reachGeneration],
  );
  const [dismissing, setDismissing] = useState(false);
  // A second press before the first re-render must not send a second delete.
  const pending = useRef(false);
  const onDismiss = () => {
    if (pending.current) {
      return;
    }
    pending.current = true;
    setDismissing(true);
    void dismissA2uiSurface(surfaceId).finally(() => {
      pending.current = false;
      setDismissing(false);
    });
  };
  return (
    <div className="flex h-full min-h-0 flex-col">
      <PaneHeader
        className="px-3"
        identity={
          <span className="flex min-w-0 items-center gap-2">
            <h2 className={cn(FOLD_STRIP.titleClass, "min-w-0 flex-initial")} title={name}>
              {name}
            </h2>
            <Badge variant="outline" className="shrink-0">
              {A2UI_SOURCE_BADGE}
            </Badge>
          </span>
        }
        actions={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            className="shrink-0"
            aria-label={A2UI_DISMISS_NAME}
            aria-busy={dismissing}
            disabled={dismissing}
            onClick={onDismiss}
          >
            {A2UI_DISMISS_LABEL}
          </Button>
        }
        frame={frame}
      />
      <A2uiOriginLine surfaceId={surfaceId} />
      <div className="min-h-0 flex-1 overflow-auto p-3">
        {waiting !== null ? (
          <PanelReason reason={waiting} />
        ) : (
          <NodeRefContext.Provider value={resolver}>
            <A2uiLazySurface mirror={mirror} surfaceId={surfaceId} />
          </NodeRefContext.Provider>
        )}
      </div>
    </div>
  );
}

/** The `a2ui` kind, as `src/lib/contributions/panels.tsx` binds it. */
export const A2UI_PANEL: PanelKindBinding<A2uiResolution> = {
  useResolution(target) {
    const surfaceId = surfaceOf(target);
    const title = useStore(a2uiApp().store, (state) =>
      surfaceId === null ? null : (state.surfaces[surfaceId]?.title ?? null),
    );
    return surfaceId === null ? null : { surfaceId, title };
  },
  // The surface's title, else its id; never the kind's fallback, which names no surface.
  name: (target, resolution) => {
    const surfaceId = surfaceOf(target);
    return surfaceId === null ? null : nameOf(resolution?.title, surfaceId);
  },
  // The row is always the panel's own: the surface below draws no chrome of keeper's.
  ownsRow: () => true,
  heading: false,
  body({ target, resolution, frame }) {
    const surfaceId = surfaceOf(target);
    return surfaceId === null ? null : (
      <A2uiPanelBody
        // A retarget to another surface is a new body: no Dismiss state carries over.
        key={surfaceId}
        surfaceId={surfaceId}
        name={nameOf(resolution?.title, surfaceId)}
        frame={frame}
      />
    );
  },
};
