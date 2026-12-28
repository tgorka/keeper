/**
 * The one door from the shell to the A2UI renderer (A2UI/AD-13, E03-REQ-09).
 *
 * The `a2ui` panel kind's binding (story 3.1b) renders this. It reaches the renderer only through
 * `React.lazy`, so `@a2ui/*`, `lit` and the catalog load with the first surface a person opens and
 * never with keeper's initial chunks (`bun run check:a2ui-chunks`). Its static imports are React,
 * `@/lib/panel-kinds`, the surface's error boundary and the `@a2ui`-free mirror; nothing that
 * reaches `@a2ui/*`.
 *
 * The shell's `Slot` has no boundary (A-15), so the boundary sits here too: a renderer chunk that
 * fails to load, or a session that throws, blanks this surface alone (INV-6).
 *
 * A surface drawn from a catalog this keeper does not know (the mirror's `catalogKnown: false`: a
 * newer catalog id, or a digest Rust does not know) gets the update sentence here, before the
 * `React.lazy`: the renderer chunk is not loaded for a surface it could not draw (E03-REQ-35).
 */
import { lazy, Suspense } from "react";
import { SurfaceErrorBoundary } from "@/components/a2ui/surface-error-boundary";
import { PANEL_RESOLVING_SENTENCE, PanelReason } from "@/lib/panel-kinds";
import { type A2uiMirror, useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";

/** What a surface drawn from a catalog this keeper does not know says instead (E03-REQ-21). */
export const A2UI_CATALOG_UNKNOWN_SENTENCE = "keeper needs an update to show this surface.";

const A2uiSurfaceView = lazy(() => import("./surface-view"));
// A line that does not load says nothing, and takes no panel with it.
const PanelOrigin = lazy(() => import("./panel-origin").catch(() => ({ default: () => null })));

/** Who drew the surface, as it was told: keeper's line for a panel's chrome (A2UI/AD-19). */
export function A2uiOriginLine({ surfaceId }: { surfaceId: string }) {
  return (
    <Suspense fallback={null}>
      <PanelOrigin surfaceId={surfaceId} />
    </Suspense>
  );
}

export function A2uiLazySurface({ mirror, surfaceId }: { mirror: A2uiMirror; surfaceId: string }) {
  const entry = useA2uiSurfaceEntry(mirror, surfaceId);
  if (entry !== null && !entry.catalogKnown) {
    return <PanelReason reason={A2UI_CATALOG_UNKNOWN_SENTENCE} />;
  }
  // A newer revision clears a failure here too, as the view's own boundary does.
  const revision = entry?.revision ?? 0;
  return (
    <SurfaceErrorBoundary
      key={surfaceId}
      surfaceId={surfaceId}
      revision={revision}
      onRenderError={(error) => {
        mirror.recordError(surfaceId, "RENDER_FAILED", error.message);
      }}
    >
      <Suspense fallback={<PanelReason reason={PANEL_RESOLVING_SENTENCE} />}>
        <A2uiSurfaceView mirror={mirror} surfaceId={surfaceId} />
      </Suspense>
    </SurfaceErrorBoundary>
  );
}
